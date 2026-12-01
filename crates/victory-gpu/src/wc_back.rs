//! Fetch elision for private GPU output whose console and native backing both deny CPU access.
//! Console write-combining alone is a caching policy. In particular, native title loads are
//! invisible to the copyback census.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_NOACCESS, VirtualQuery,
};

const MIN_BYTES: usize = 1 << 20;
const CONSOLE_CACHE_BITS: u32 = 0x600;
const CONSOLE_CPU_PROTECTION: u32 = 0x1ff;
const WRITE_COMBINED: u32 = 0x400;
type Range = (usize, usize);

#[derive(Default)]
struct Reservations(BTreeMap<usize, usize>);

impl Reservations {
    fn forget(&mut self, at: usize, len: usize) {
        // Release with size zero names the entire allocation. For partial changes,
        // discard the whole intersecting proof, including its untouched sides.
        let end = at.saturating_add(len.max(1));
        if at == end {
            return;
        }
        let covered = self
            .0
            .range(..at)
            .next_back()
            .and_then(|(&base, &end)| (end > at).then_some(base));
        if let Some(base) = covered {
            self.0.remove(&base);
        }
        while let Some((&base, _)) = self.0.range(at..end).next() {
            self.0.remove(&base);
        }
    }

    fn eligible(
        &self,
        shadow: Range,
        declared: Range,
        owned: bool,
        cpu_readable: impl FnOnce(usize, usize) -> bool,
    ) -> bool {
        let (start, end) = shadow;
        let (from, to) = declared;
        if !owned || end.saturating_sub(start) < MIN_BYTES || from < start || to > end || from >= to
        {
            return false;
        }
        self.0
            .range(..=start)
            .next_back()
            .is_some_and(|(&base, &limit)| limit >= end && !cpu_readable(base, end))
    }
}

static RESERVATIONS: Mutex<Reservations> = Mutex::new(Reservations(BTreeMap::new()));
static SKIPPED: Mutex<(u64, u64)> = Mutex::new((0, 0));
// Avoid taking the reservation lock for CPU accesses until this title actually supplies a candidate.
static CANDIDATES: AtomicBool = AtomicBool::new(false);

pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let enabled = std::env::var_os("VICTORY_WC_NO_BACK").is_some_and(|v| v == "1");
        if enabled {
            tracing::info!("VICTORY_WC_NO_BACK=1: eligible private write-combined GPU output with CPU access denied stays on the card (minimum backing 1 MiB)");
        }
        enabled
    })
}

/// A successful XMem allocation or commit. Only fresh private reservations whose
/// whole backing is committed with native write watch can establish eligibility.
pub fn title_memory_protection(at: usize, len: usize, protect: u32, private_watched: bool) {
    if at == 0 || len == 0 || !on() {
        return;
    }
    let mut reservations = RESERVATIONS.lock().unwrap_or_else(|e| e.into_inner());
    reservations.forget(at, len);
    if private_watched
        && len >= MIN_BYTES
        && protect & CONSOLE_CACHE_BITS == WRITE_COMBINED
        // XMem translates a zero CPU protection to PAGE_NOACCESS too.
        && matches!(protect & CONSOLE_CPU_PROTECTION, 0 | PAGE_NOACCESS)
        && let Some(end) = at.checked_add(len)
    {
        reservations.0.insert(at, end);
    }
    CANDIDATES.store(!reservations.0.is_empty(), Ordering::Release);
}

/// A CPU access, readout or mapping change rules out an intersecting reservation.
pub fn forget(at: usize, len: usize) {
    if CANDIDATES.load(Ordering::Acquire) {
        let mut reservations = RESERVATIONS.lock().unwrap_or_else(|e| e.into_inner());
        reservations.forget(at, len);
        CANDIDATES.store(!reservations.0.is_empty(), Ordering::Release);
    }
}

pub(crate) fn skip(shadow: &crate::shadow::Shadow, declared: Range) -> bool {
    if !CANDIDATES.load(Ordering::Acquire) || !shadow.wc_card_owned() {
        return false;
    }
    let (start, len) = shadow.span();
    let (start, len) = (start as usize, len as usize);
    let Some(end) = start.checked_add(len) else {
        return false;
    };
    // Try only: a mapping change in flight keeps the original fetch path.
    let Some(_mapping) = crate::watch::title_memory_reading_now() else {
        return false;
    };
    RESERVATIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .eligible((start, end), declared, true, |base, end| {
            !private_no_access(base, end)
        })
}

fn private_no_access(base: usize, end: usize) -> bool {
    // Require one uniform region of the original private allocation, with no
    // intervening committed pages whose protection may have changed.
    let mut info = MEMORY_BASIC_INFORMATION::default();
    // SAFETY: the address is queried without dereferencing it, and info is writable.
    let queried = unsafe { VirtualQuery(base as *const _, &mut info, size_of_val(&info)) };
    queried != 0
        && info.AllocationBase as usize == base
        && info.BaseAddress as usize == base
        && info.State == MEM_COMMIT
        && info.Type == MEM_PRIVATE
        && info.AllocationProtect == PAGE_NOACCESS
        && info.Protect == PAGE_NOACCESS
        && info.RegionSize >= end - base
}

pub(crate) fn skipped(ranges: u64, bytes: u64) {
    if ranges != 0 {
        let mut counters = SKIPPED.lock().unwrap_or_else(|e| e.into_inner());
        counters.0 += ranges;
        counters.1 += bytes;
    }
}

pub(crate) fn stats_line(frames: f64) -> String {
    if !on() {
        return String::new();
    }
    let (ranges, bytes) = std::mem::take(&mut *SKIPPED.lock().unwrap_or_else(|e| e.into_inner()));
    format!(
        ", WC no-back skipped {:.1} ranges/frame {:.0} bytes/frame",
        ranges as f64 / frames,
        bytes as f64 / frames
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: usize = MIN_BYTES;
    const END: usize = START + 2 * MIN_BYTES;
    const SHADOW: Range = (START, END);

    #[test]
    fn requires_gpu_ownership_and_live_cpu_inaccessible_backing() {
        let reservations = Reservations(BTreeMap::from([(START, END)]));
        assert!(reservations.eligible(SHADOW, SHADOW, true, |_, _| false));
        assert!(!reservations.eligible(SHADOW, SHADOW, false, |_, _| false));
        assert!(!Reservations::default().eligible(SHADOW, SHADOW, true, |_, _| false));
        assert!(
            !reservations.eligible((START, START + 64), (START, START + 64), true, |_, _| false)
        );
    }

    #[test]
    fn a_later_cpu_read_or_readout_rejects_the_reservation() {
        let mut reservations = Reservations(BTreeMap::from([(START, END)]));
        assert!(reservations.eligible(SHADOW, SHADOW, true, |_, _| false));
        assert!(!reservations.eligible(SHADOW, SHADOW, true, |_, _| true));
        reservations.forget(END - 4, 8);
        assert!(!reservations.eligible(SHADOW, SHADOW, true, |_, _| false));
    }

    #[test]
    fn partial_coverage_or_an_interior_remap_cannot_prove_ownership() {
        let mut reservations = Reservations(BTreeMap::from([(START, END - 1), (END - 1, END)]));
        assert!(!reservations.eligible(SHADOW, SHADOW, true, |_, _| false));
        reservations.0 = BTreeMap::from([(START, END)]);
        assert!(!reservations.eligible(SHADOW, (START - 1, END), true, |_, _| false));
        reservations.forget(END, 8);
        assert!(reservations.eligible(SHADOW, SHADOW, true, |_, _| false));
        reservations.forget(START + 4096, 4096);
        assert!(!reservations.eligible(SHADOW, SHADOW, true, |_, _| false));
    }

    #[test]
    fn a_native_readable_page_between_protected_ends_forces_copyback() {
        use windows_sys::Win32::System::Memory::{
            MEM_RELEASE, MEM_RESERVE, PAGE_READONLY, VirtualAlloc, VirtualFree, VirtualProtect,
        };

        let size = 2 * MIN_BYTES;
        // SAFETY: allocate a private test range and query it without accessing its pages.
        const MEM_WRITE_WATCH: u32 = 0x20_0000;
        let at = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                size,
                MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH,
                PAGE_NOACCESS,
            )
        };
        assert!(!at.is_null());
        let base = at as usize;
        let before = private_no_access(base, base + size);
        let mut old = 0;
        // SAFETY: change one interior page of the live allocation, then release it.
        let changed =
            unsafe { VirtualProtect(at.byte_add(MIN_BYTES), 4096, PAGE_READONLY, &mut old) };
        let after = private_no_access(base, base + size);
        assert_ne!(unsafe { VirtualFree(at, 0, MEM_RELEASE) }, 0);
        assert_ne!(changed, 0);
        assert!(before);
        assert!(!after);
    }
}
