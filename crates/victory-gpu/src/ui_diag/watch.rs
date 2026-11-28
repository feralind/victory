//! A one-shot CPU write watch for UI constants.

use std::cell::Cell;
use std::ptr::null_mut;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering::Relaxed};
use windows_sys::Win32::Foundation::{EXCEPTION_SINGLE_STEP, STATUS_GUARD_PAGE_VIOLATION};
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT, CONTEXT_FLOATING_POINT_AMD64, EXCEPTION_RECORD, RtlCaptureStackBackTrace,
};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_MAPPED, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_READWRITE, PAGE_WRITECOPY,
    VirtualProtect, VirtualQuery,
};

const PAGE: usize = 4096;
const TF: u32 = 0x100;
const DEFAULT_PREFIX: &str = "d166c341";
const DEFAULT_DWORD: usize = 40;
const STACK_FRAMES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Range {
    start: usize,
    end: usize,
}

impl Range {
    fn parse(text: &str) -> Option<Self> {
        let (address, length) = text.split_once(',')?;
        let length = length.trim();
        let length = match strip_hex_prefix(length) {
            Some(value) => usize::from_str_radix(value, 16).ok()?,
            None => length.parse::<usize>().ok()?,
        };
        Self::at(address, length)
    }

    fn at(address: &str, length: usize) -> Option<Self> {
        let address = address.trim();
        let start = usize::from_str_radix(strip_hex_prefix(address).unwrap_or(address), 16).ok()?;
        if start < 0x10000 || !(1..=PAGE).contains(&length) {
            return None;
        }
        Some(Self {
            start,
            end: start.checked_add(length)?,
        })
    }

    fn pages(self) -> impl Iterator<Item = (usize, u8)> {
        let first = self.start / PAGE;
        (first..=(self.end - 1) / PAGE).map(move |p| (p * PAGE, 1 << (p - first)))
    }
}

fn strip_hex_prefix(text: &str) -> Option<&str> {
    text.strip_prefix("0x").or_else(|| text.strip_prefix("0X"))
}

pub(super) enum Request {
    Fixed(Range),
    Address(Range),
    Auto(Auto),
}

pub(crate) struct Auto {
    pub prefix: String,
    pub dword: usize,
}

impl Auto {
    fn parse(text: &str) -> Option<Self> {
        let mut fields = text.split(':');
        if fields.next()? != "auto" {
            return None;
        }
        let prefix = fields.next().unwrap_or(DEFAULT_PREFIX);
        let dword = fields
            .next()
            .map_or(Some(DEFAULT_DWORD), |word| word.parse().ok())?;
        // The pipeline logs 8 bytes of its hash as 16 hex digits.
        if fields.next().is_some()
            || !(1..=16).contains(&prefix.len())
            || !prefix.bytes().all(|byte| byte.is_ascii_hexdigit())
            || dword >= super::BUFFER_BYTES / 4
        {
            return None;
        }
        Some(Self {
            prefix: prefix.to_ascii_lowercase(),
            dword,
        })
    }
}

impl Request {
    fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if let Some(address) = text.strip_prefix("addr:") {
            let hex = address.trim();
            if !strip_hex_prefix(hex).unwrap_or(hex).bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            return Range::at(hex, 8).map(Self::Address);
        }
        Auto::parse(text)
            .map(Self::Auto)
            .or_else(|| Range::parse(text).map(Self::Fixed))
    }
}

pub(super) fn asked() -> Option<Request> {
    let value = std::env::var_os("VICTORY_UI_WATCH")?;
    let request = value.to_str().and_then(Request::parse);
    if request.is_none() {
        tracing::warn!(
            "VICTORY_UI_WATCH expects addr:hex-CPU-address, auto[:vertex-hash-prefix[:dword]] or hex-CPU-address,length"
        );
    }
    request
}

struct Automatic {
    spec: Auto,
    base: usize,
    image_size: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct Target {
    range: Range,
    cbv: u64,
    bits: u32,
}

impl Target {
    pub(crate) fn new(cbv: u64, dword: usize, bits: u32) -> Option<Self> {
        let start = usize::try_from(cbv).ok()?.checked_add(dword * 4)?;
        let end = start.checked_add(4)?;
        Some(Self {
            range: Range { start, end },
            cbv,
            bits,
        })
    }
}

struct Hit {
    rip: AtomicUsize,
    data: OnceLock<HitData>,
    reported: AtomicBool,
}

struct HitData {
    rip: usize,
    address: usize,
    title_rvas: [usize; STACK_FRAMES],
    frames: usize,
    gpr: [u64; 16],
    eflags: u32,
    xmm: Option<[u128; 16]>,
}

impl Hit {
    const fn new() -> Self {
        Self {
            rip: AtomicUsize::new(0),
            data: OnceLock::new(),
            reported: AtomicBool::new(false),
        }
    }

    fn record(&self, watch: &Watch, context: &CONTEXT, address: usize) {
        let rip = context.Rip as usize;
        if self.rip.compare_exchange(0, rip, Relaxed, Relaxed).is_err() {
            return;
        }
        let mut stack = [null_mut(); 32];
        // SAFETY: the system writes at most the supplied number of entries.
        let captured = unsafe {
            RtlCaptureStackBackTrace(0, stack.len() as u32, stack.as_mut_ptr(), null_mut())
        };
        let mut title_rvas = [0; STACK_FRAMES];
        let mut frames = 0;
        // The fault PC comes from the CONTEXT even if the system walk stops in
        // the exception dispatcher. Subsequent PCs are best-effort return sites.
        for rva in std::iter::once(rip)
            .chain(
                stack[..usize::from(captured)]
                    .iter()
                    .map(|&pc| pc as usize)
                    .filter(|&pc| pc != rip),
            )
            .filter_map(|pc| watch.rva(pc))
            .take(STACK_FRAMES)
        {
            title_rvas[frames] = rva;
            frames += 1;
        }
        let xmm = (context.ContextFlags & CONTEXT_FLOATING_POINT_AMD64
            == CONTEXT_FLOATING_POINT_AMD64)
            .then(|| {
                // SAFETY: the x64 exception context includes its floating-point save area.
                unsafe { context.Anonymous.FltSave.XmmRegisters }
                    .map(|x| (u128::from(x.High as u64) << 64) | u128::from(x.Low))
            });
        let _ = self.data.set(HitData {
            rip,
            address,
            title_rvas,
            frames,
            gpr: [
                context.Rax,
                context.Rbx,
                context.Rcx,
                context.Rdx,
                context.Rsi,
                context.Rdi,
                context.Rbp,
                context.Rsp,
                context.R8,
                context.R9,
                context.R10,
                context.R11,
                context.R12,
                context.R13,
                context.R14,
                context.R15,
            ],
            eflags: context.EFlags,
            xmm,
        });
    }

    fn take(&self) -> Option<&HitData> {
        let hit = self.data.get()?;
        (!self.reported.swap(true, Relaxed)).then_some(hit)
    }
}

impl HitData {
    fn log_details(&self, present: u64) {
        let rip = self.rip;
        tracing::info!(
            present,
            rip = format_args!("{rip:#x}"),
            title_rvas = format_args!("{:x?}", &self.title_rvas[..self.frames]),
            "UI_WATCH_STACK"
        );
        tracing::info!(
            present,
            rip = format_args!("{rip:#x}"),
            eflags = format_args!("{:#x}", self.eflags),
            gpr_order = "rax,rbx,rcx,rdx,rsi,rdi,rbp,rsp,r8,r9,r10,r11,r12,r13,r14,r15",
            gpr = format_args!("{:016x?}", self.gpr),
            xmm0_15 = format_args!("{:032x?}", self.xmm),
            "UI_WATCH_REGS"
        );
    }
}

struct Watch {
    range: Range,
    base: usize,
    image_size: usize,
    immediate: bool,
    armed: AtomicU8,
    views: AtomicU8,
    pending: AtomicU8,
    ever_armed: AtomicU8,
    title: Hit,
    outside: Hit,
}

static WATCH: OnceLock<Watch> = OnceLock::new();
static AUTO: OnceLock<Automatic> = OnceLock::new();

thread_local! {
    // Pages to re-arm after this instruction. An instruction can touch both.
    static STEPPING: Cell<u8> = const { Cell::new(0) };
}

pub(super) fn start(base: usize, image_size: usize, request: Request, second: u64) {
    crate::watch::install();
    match request {
        Request::Fixed(range) | Request::Address(range) => {
            let immediate = matches!(request, Request::Address(_));
            let mode = if immediate { "addr" } else { "fixed" };
            tracing::info!(
                mode,
                cpu = format_args!("{:#x}", range.start),
                len = range.end - range.start,
                second = if immediate { 0 } else { second },
                image_base = format_args!("{base:#x}"),
                "UI_WATCH_WAIT"
            );
            arm(base, image_size, range, immediate);
        }
        Request::Auto(spec) => {
            tracing::info!(
                mode = "auto",
                shader_prefix = %spec.prefix,
                dword = spec.dword,
                second,
                image_base = format_args!("{base:#x}"),
                "UI_WATCH_WAIT"
            );
            let _ = AUTO.set(Automatic {
                spec,
                base,
                image_size,
            });
        }
    }
}

pub(crate) fn auto() -> Option<&'static Auto> {
    let auto = AUTO.get()?;
    WATCH.get().is_none().then_some(&auto.spec)
}

pub(super) fn select(auto: &Auto, present: u64, target: Target) {
    let Some(config) = AUTO.get() else { return };
    tracing::info!(
        present,
        shader_prefix = %auto.prefix,
        dword = auto.dword,
        cbv = format_args!("{:#x}", target.cbv),
        cpu = format_args!("{:#x}", target.range.start),
        bits = format_args!("{:#010x}", target.bits),
        value = f32::from_bits(target.bits),
        "UI_WATCH_SELECT"
    );
    arm(config.base, config.image_size, target.range, false);
}

fn arm(base: usize, image_size: usize, range: Range, immediate: bool) {
    let watch = WATCH.get_or_init(|| Watch {
        range,
        base,
        image_size,
        immediate,
        armed: AtomicU8::new(0),
        views: AtomicU8::new(0),
        pending: AtomicU8::new(0),
        ever_armed: AtomicU8::new(0),
        title: Hit::new(),
        outside: Hit::new(),
    });
    watch.arm_range(range.start, range.end);
}

/// Some GPU memory only becomes committed after the title starts.
pub fn mapped(at: usize, len: usize) {
    if len != 0
        && let Some(watch) = WATCH.get()
        && at < watch.range.end
        && at.saturating_add(len) > watch.range.start
    {
        watch.arm_range(at, at.saturating_add(len));
    }
}

pub(super) fn presented(present: u64) {
    let Some(watch) = WATCH.get() else { return };
    if let Some(hit) = watch.outside.take() {
        tracing::info!(
            present,
            rip = format_args!("{:#x}", hit.rip),
            at = format_args!("{:#x}", hit.address),
            "UI_WATCH_OUTSIDE_IMAGE"
        );
        hit.log_details(present);
    }
    if let Some(hit) = watch.title.take() {
        tracing::info!(
            present,
            rip = format_args!("{:#x}", hit.rip),
            rva = format_args!("{:#x}", hit.rip - watch.base),
            at = format_args!("{:#x}", hit.address),
            "UI_WATCH_HIT"
        );
        hit.log_details(present);
    }
    if watch.title.rip.load(Relaxed) == 0 {
        // A renderer protection change or a kernel copy can remove a guard.
        watch.arm_range(watch.range.start, watch.range.end);
    } else if watch.armed.load(Relaxed) != 0 {
        for (page, bit) in watch.range.pages() {
            if watch.armed.load(Relaxed) & bit != 0
                && let Some(info) = page_info(page)
                && info.Type != MEM_MAPPED
                && info.Protect & PAGE_GUARD != 0
            {
                set_protection(page, info.Protect & !PAGE_GUARD);
            }
            watch.armed.fetch_and(!bit, Relaxed);
        }
    }
}

impl Watch {
    fn arm_range(&self, start: usize, end: usize) {
        if (!self.immediate && !super::due()) || self.title.rip.load(Relaxed) != 0 {
            return;
        }
        for (page, bit) in self.range.pages() {
            if start < page + PAGE
                && end > page
                && self.pending.load(Relaxed) & bit == 0
                && let Some(mode) = self.arm(page, bit)
                && self.ever_armed.fetch_or(bit, Relaxed) & bit == 0
            {
                tracing::info!(page = format_args!("{page:#x}"), mode, "UI_WATCH_ARMED");
            }
        }
    }

    fn arm(&self, page: usize, bit: u8) -> Option<&'static str> {
        let info = page_info(page)?;
        if info.Type == MEM_MAPPED {
            // The renderer already owns the protection of physical-page views.
            // Its guard opens a 64 KiB block and preserves alias/dirty tracking.
            self.armed.fetch_and(!bit, Relaxed);
            self.views.fetch_or(bit, Relaxed);
            return crate::watch::ui_watch_view(page).then_some("view");
        }
        self.views.fetch_and(!bit, Relaxed);
        // Accept data pages only. A pre-existing guard belongs to its owner.
        if !matches!(info.Protect, PAGE_READWRITE | PAGE_WRITECOPY) {
            return None;
        }
        // Publish ownership before VirtualProtect can make a thread fault.
        self.armed.fetch_or(bit, Relaxed);
        if set_protection(page, info.Protect | PAGE_GUARD) {
            Some("page_guard")
        } else {
            self.armed.fetch_and(!bit, Relaxed);
            None
        }
    }

    fn observe(&self, context: &CONTEXT, address: usize) {
        if self.title.rip.load(Relaxed) != 0 {
            return;
        }
        // Windows reports a fault address. A wide store can begin a few
        // bytes before the watched word; use the existing store decoder for
        // those cases, including writes that put the same value back.
        let overlaps = (self.range.start..self.range.end).contains(&address)
            || (self.range.start.abs_diff(address) < 64
                && crate::titlewrite::store_span(context).is_some_and(|(start, end)| {
                    (start..end).contains(&address)
                        && start < self.range.end
                        && end > self.range.start
                }));
        if !overlaps {
            return;
        }
        let hit = if self.rva(context.Rip as usize).is_some() {
            &self.title
        } else {
            &self.outside
        };
        hit.record(self, context, address);
    }

    fn rva(&self, pc: usize) -> Option<usize> {
        pc.checked_sub(self.base)
            .filter(|&rva| rva < self.image_size)
    }
}

/// Observe a store to a physical view through the renderer's read-only guard.
pub(crate) fn read_only_fault(context: &CONTEXT, address: usize) {
    if let Some(watch) = WATCH.get()
        && watch.range.pages().any(|(page, bit)| {
            watch.views.load(Relaxed) & bit != 0
                && page / crate::watch::PAGE == address / crate::watch::PAGE
        })
    {
        watch.observe(context, address);
    }
}

/// The renderer resolved a write fault. Re-arm its view after the retry has
/// retired, including when a neighboring write opened the whole block.
pub(crate) fn retry_view(context: &mut CONTEXT, address: usize) {
    let Some(watch) = WATCH.get() else { return };
    let views = watch.views.load(Relaxed);
    if views == 0 || watch.title.rip.load(Relaxed) != 0 {
        return;
    }
    let bits = watch
        .range
        .pages()
        .filter(|&(page, bit)| {
            views & bit != 0 && page / crate::watch::PAGE == address / crate::watch::PAGE
        })
        .fold(0, |bits, (_, bit)| bits | bit);
    if bits != 0 && request_step(context, bits) {
        watch.pending.fetch_or(bits, Relaxed);
    }
}

fn request_step(context: &mut CONTEXT, bits: u8) -> bool {
    let pending = STEPPING.get();
    if context.EFlags & TF != 0 && pending == 0 {
        return false;
    }
    STEPPING.set(pending | bits);
    context.EFlags |= TF;
    true
}

/// Handle only the guards we installed and the single-step we requested.
/// The trap flag is used to re-arm after a read or an unrelated write on
/// the same page. No debug registers or hardware breakpoints are used.
pub(crate) fn exception(record: &EXCEPTION_RECORD, context: &mut CONTEXT) -> bool {
    let Some(watch) = WATCH.get() else {
        return false;
    };
    if record.ExceptionCode == EXCEPTION_SINGLE_STEP {
        let bits = STEPPING.replace(0);
        if bits == 0 {
            return false;
        }
        context.EFlags &= !TF;
        if watch.title.rip.load(Relaxed) == 0 {
            for (page, bit) in watch.range.pages().filter(|&(_, bit)| bits & bit != 0) {
                let _ = watch.arm(page, bit);
            }
        }
        watch.pending.fetch_and(!bits, Relaxed);
        return true;
    }
    if record.ExceptionCode != STATUS_GUARD_PAGE_VIOLATION || record.NumberParameters < 2 {
        return false;
    }
    let address = record.ExceptionInformation[1];
    let Some((_, bit)) = watch.range.pages().find(|&(page, bit)| {
        (page..page + PAGE).contains(&address) && watch.armed.load(Relaxed) & bit != 0
    }) else {
        return false;
    };
    watch.armed.fetch_and(!bit, Relaxed);
    if record.ExceptionInformation[0] == 1 {
        watch.observe(context, address);
    }
    if watch.title.rip.load(Relaxed) == 0 && request_step(context, bit) {
        watch.pending.fetch_or(bit, Relaxed);
    }
    true
}

fn page_info(page: usize) -> Option<MEMORY_BASIC_INFORMATION> {
    let mut info = MEMORY_BASIC_INFORMATION::default();
    // SAFETY: the query only fills the local record.
    let found = unsafe { VirtualQuery(page as *const _, &mut info, size_of_val(&info)) };
    (found != 0 && info.State == MEM_COMMIT).then_some(info)
}

fn set_protection(page: usize, protect: u32) -> bool {
    let mut old = 0;
    // SAFETY: one named page, with valid storage for the old protection.
    unsafe { VirtualProtect(page as *const _, PAGE, protect, &mut old) != 0 }
}

#[cfg(test)]
mod tests {
    use super::{Auto, Range, Request, Target};

    #[test]
    fn parses_immediate_eight_byte_address_watch() {
        assert!(matches!(
            Request::parse(" addr:0X2575dffc "),
            Some(Request::Address(Range { start: 0x2575dffc, end: 0x2575e004 }))
        ));
        for bad in [
            "addr:",
            "addr:123",
            "addr:+2575dca0",
            "addr:0x2575dca0,8",
            "addr:ffffffffffffffff",
        ] {
            assert!(Request::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn parses_auto_target() {
        let default = Auto::parse("auto").unwrap();
        assert_eq!((default.prefix.as_str(), default.dword), ("d166c341", 40));
        let other = Auto::parse("auto:571FE570:45").unwrap();
        assert_eq!((other.prefix.as_str(), other.dword), ("571fe570", 45));
        assert_eq!(Auto::parse("auto:571fe570").unwrap().dword, 40);
        for bad in [
            "auto:",
            "auto::40",
            "auto:zzz",
            "auto:abc:64",
            "auto:abc:-1",
            "auto:a:40:1",
        ] {
            assert!(Auto::parse(bad).is_none(), "{bad}");
        }
        let target = Target::new(0x2836dc00, default.dword, 0x34f83250).unwrap();
        assert_eq!(target.range.start, 0x2836dca0);
        assert_eq!(target.range.end, 0x2836dca4);
        assert!(Target::new(u64::MAX, default.dword, 0).is_none());
    }

    #[test]
    fn parses_absolute_cpu_address_and_length() {
        assert_eq!(
            Range::parse(" 0Xd4940fbb0 , 4 "),
            Some(Range {
                start: 0xd4940fbb0,
                end: 0xd4940fbb4
            })
        );
        assert_eq!(
            Range::parse("140020fff,0x10")
                .unwrap()
                .pages()
                .collect::<Vec<_>>(),
            vec![(0x140020000, 1), (0x140021000, 2)]
        );
        for bad in [
            "",
            "0x14000",
            "0x14000,",
            "0x14000,0",
            "0x14000,4097",
            "0x14000,4,8",
            "0x14000,-1",
            "0x12,4",
            "0xffffffffffffffff,1",
            "zzz,4",
        ] {
            assert_eq!(Range::parse(bad), None, "{bad}");
        }
    }
}
