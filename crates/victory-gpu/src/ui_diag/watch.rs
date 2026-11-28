//! A short-lived PAGE_GUARD watch for the CPU address printed by UI_DUMP.

use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{
    AtomicU8, AtomicUsize,
    Ordering::Relaxed,
    Ordering::{Acquire, Release},
};
use windows_sys::Win32::Foundation::{EXCEPTION_SINGLE_STEP, STATUS_GUARD_PAGE_VIOLATION};
use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, EXCEPTION_RECORD};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_MAPPED, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_READWRITE, PAGE_WRITECOPY,
    VirtualProtect, VirtualQuery,
};

const PAGE: usize = 4096;
const TF: u32 = 0x100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Range {
    start: usize,
    end: usize,
}

impl Range {
    fn parse(text: &str) -> Option<Self> {
        fn hex(text: &str) -> Option<&str> {
            text.strip_prefix("0x").or_else(|| text.strip_prefix("0X"))
        }
        let (address, length) = text.split_once(',')?;
        let address = address.trim();
        let start = usize::from_str_radix(hex(address).unwrap_or(address), 16).ok()?;
        let length = length.trim();
        let length = match hex(length) {
            Some(value) => usize::from_str_radix(value, 16).ok()?,
            None => length.parse::<usize>().ok()?,
        };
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

pub(super) fn asked() -> Option<Range> {
    let value = std::env::var_os("VICTORY_UI_WATCH")?;
    let range = value.to_str().and_then(Range::parse);
    if range.is_none() {
        tracing::warn!(
            "VICTORY_UI_WATCH expects hex-CPU-address,length (1–4096 bytes, decimal or 0x hex)"
        );
    }
    range
}

struct Hit {
    rip: AtomicUsize,
    address: AtomicUsize,
}

impl Hit {
    const fn new() -> Self {
        Self {
            rip: AtomicUsize::new(0),
            address: AtomicUsize::new(0),
        }
    }

    fn record(&self, rip: usize, address: usize) {
        if self.rip.compare_exchange(0, rip, Relaxed, Relaxed).is_ok() {
            self.address.store(address, Release);
        }
    }

    fn take(&self) -> Option<(usize, usize)> {
        let address = self.address.swap(0, Acquire);
        (address != 0).then(|| (self.rip.load(Relaxed), address))
    }
}

struct Watch {
    range: Range,
    base: usize,
    image_size: usize,
    armed: AtomicU8,
    views: AtomicU8,
    pending: AtomicU8,
    ever_armed: AtomicU8,
    title: Hit,
    outside: Hit,
}

static WATCH: OnceLock<Watch> = OnceLock::new();

thread_local! {
    // Pages to re-arm after this instruction. An instruction can touch both.
    static STEPPING: Cell<u8> = const { Cell::new(0) };
}

pub(super) fn start(base: usize, image_size: usize, range: Range, second: u64) {
    let watch = WATCH.get_or_init(|| Watch {
        range,
        base,
        image_size,
        armed: AtomicU8::new(0),
        views: AtomicU8::new(0),
        pending: AtomicU8::new(0),
        ever_armed: AtomicU8::new(0),
        title: Hit::new(),
        outside: Hit::new(),
    });
    crate::watch::install();
    tracing::info!(
        cpu = format_args!("{:#x}", range.start),
        len = range.end - range.start,
        second,
        image_base = format_args!("{base:#x}"),
        "UI_WATCH_WAIT"
    );
    watch.arm_range(range.start, range.end);
}

/// Some GPU memory only becomes committed after the title starts.
pub(crate) fn mapped(at: usize, len: usize) {
    if len != 0
        && let Some(watch) = WATCH.get()
        && at < watch.range.end
        && at.saturating_add(len) > watch.range.start
    {
        watch.arm_range(at, at.saturating_add(len));
    }
}

pub(super) fn presented() {
    let Some(watch) = WATCH.get() else { return };
    if let Some((rip, at)) = watch.outside.take() {
        tracing::info!(
            rip = format_args!("{rip:#x}"),
            at = format_args!("{at:#x}"),
            "UI_WATCH_OUTSIDE_IMAGE"
        );
    }
    if let Some((rip, at)) = watch.title.take() {
        let rva = rip - watch.base;
        tracing::info!(
            rip = format_args!("{rip:#x}"),
            rva = format_args!("{rva:#x}"),
            at = format_args!("{at:#x}"),
            "UI_WATCH_HIT"
        );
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
        if !super::due() || self.title.rip.load(Relaxed) != 0 {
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
        let rip = context.Rip as usize;
        let hit = if rip
            .checked_sub(self.base)
            .is_some_and(|rva| rva < self.image_size)
        {
            &self.title
        } else {
            &self.outside
        };
        hit.record(rip, address);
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
    use super::Range;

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
