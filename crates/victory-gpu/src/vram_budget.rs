//! Local DXGI budget pressure for optional GPU caches and uploads.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

const HEADROOM: u64 = 512 << 20;
const RECOVERY: u64 = 256 << 20;
static PRESSURE: AtomicBool = AtomicBool::new(false);

/// VICTORY_VRAM_BUDGET_GUARD=1 reduces expendable work near the live
/// local budget. Default off.
pub(crate) fn sample(memory: Option<[u64; 4]>) {
    static ON: OnceLock<bool> = OnceLock::new();
    if !*ON.get_or_init(|| crate::switch::on("VICTORY_VRAM_BUDGET_GUARD")) {
        return;
    }
    let Some([budget, used, ..]) = memory else { return };
    let before = pressured();
    let after = pressure(budget, used, before);
    if before != after {
        PRESSURE.store(after, Relaxed);
        tracing::info!(budget_mib = budget >> 20, used_mib = used >> 20, pressured = after, "VRAM budget guard");
    }
}

pub(crate) fn pressured() -> bool {
    PRESSURE.load(Relaxed)
}

fn pressure(budget: u64, used: u64, was_pressured: bool) -> bool {
    if budget == 0 {
        return was_pressured;
    }
    // On small adapters, reserve at most an eighth of the entire budget.
    let headroom = if was_pressured { HEADROOM + RECOVERY } else { HEADROOM };
    used >= budget - headroom.min(budget / 8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reacts_to_budget_drops_and_uses_hysteresis_to_recover() {
        const GIB: u64 = 1 << 30;
        let used = 12 * GIB;
        assert!(!pressure(13 * GIB, used, false));
        assert!(pressure(12 * GIB, used, false));
        assert!(pressure(12 * GIB + HEADROOM + 1, used, true));
        assert!(!pressure(13 * GIB, used, true));
        assert!(!pressure(256 << 20, 0, false));
        assert!(pressure(0, 0, true));
        assert!(!pressure(0, 0, false));
    }
}
