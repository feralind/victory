use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};

/// 3-level lock-free page-write epoch table mirroring [`Journal::written`] for 128 TiB of 64 KiB pages.
/// Level 0: 32,768 × 4 GiB; Level 1: 64 × 64 MiB; Level 2: 1,024 × 64 KiB.
pub(super) struct PageEpochs([AtomicPtr<EpochMid>; PageEpochs::L0_LEN]);

type EpochLeaf = [AtomicU64; PageEpochs::L2_LEN];
type EpochMid = [AtomicPtr<EpochLeaf>; PageEpochs::L1_LEN];

impl PageEpochs {
    const L0_LEN: usize = 1 << 15;
    const L1_LEN: usize = 1 << 6;
    const L2_LEN: usize = 1 << 10;
    const L1_SHIFT: usize = 10;
    const L0_SHIFT: usize = 16;
    const MAX_PAGES: usize = Self::L0_LEN * Self::L1_LEN * Self::L2_LEN;

    pub(super) const fn new() -> Self {
        Self([const { AtomicPtr::new(std::ptr::null_mut()) }; Self::L0_LEN])
    }

    pub(super) fn set(&self, page: usize, now: u64) {
        use Ordering::{AcqRel, Acquire, Release};
        let l0 = page >> Self::L0_SHIFT;
        let Some(slot0) = self.0.get(l0) else {
            return;
        };
        let mut mid_ptr = slot0.load(Acquire);
        if mid_ptr.is_null() {
            let fresh = Box::into_raw(Box::new([const { AtomicPtr::new(std::ptr::null_mut()) }; Self::L1_LEN]));
            match slot0.compare_exchange(std::ptr::null_mut(), fresh, AcqRel, Acquire) {
                Ok(_) => mid_ptr = fresh,
                Err(existing) => {
                    // SAFETY: allocated just above, lost race and not shared.
                    drop(unsafe { Box::from_raw(fresh) });
                    mid_ptr = existing;
                }
            }
        }
        // SAFETY: `mid_ptr` is non-null and permanently allocated.
        let mid = unsafe { &*mid_ptr };
        let l1 = (page >> Self::L1_SHIFT) & (Self::L1_LEN - 1);
        let slot1 = &mid[l1];
        let mut leaf_ptr = slot1.load(Acquire);
        if leaf_ptr.is_null() {
            let fresh = Box::into_raw(Box::new([const { AtomicU64::new(0) }; Self::L2_LEN]));
            match slot1.compare_exchange(std::ptr::null_mut(), fresh, AcqRel, Acquire) {
                Ok(_) => leaf_ptr = fresh,
                Err(existing) => {
                    // SAFETY: allocated just above, lost race and not shared.
                    drop(unsafe { Box::from_raw(fresh) });
                    leaf_ptr = existing;
                }
            }
        }
        // SAFETY: `leaf_ptr` is non-null and permanently allocated.
        // The journal or its shard serializes writes to this page.
        let leaf = unsafe { &*leaf_ptr };
        leaf[page & (Self::L2_LEN - 1)].store(now, Release);
    }

    pub(super) fn all_within(&self, first: usize, last: usize, taken: &[AtomicU64], ranged: u64) -> bool {
        use Ordering::Acquire;
        if last > Self::MAX_PAGES {
            return false;
        }
        // Most small buffers lie within a single 64 KiB page.
        if last == first + 1 {
            let t = taken[0].load(Acquire).max(ranged);
            if t == 0 {
                return false;
            }
            let l0 = first >> Self::L0_SHIFT;
            let mid_ptr = self.0[l0].load(Acquire);
            if mid_ptr.is_null() {
                return true;
            }
            // SAFETY: non-null and permanently allocated.
            let mid = unsafe { &*mid_ptr };
            let leaf_ptr = mid[(first >> Self::L1_SHIFT) & (Self::L1_LEN - 1)].load(Acquire);
            if leaf_ptr.is_null() {
                return true;
            }
            // SAFETY: non-null and permanently allocated.
            let leaf = unsafe { &*leaf_ptr };
            let w = leaf[first & (Self::L2_LEN - 1)].load(Acquire);
            return w <= t;
        }
        if ranged == 0 && taken.iter().any(|at| at.load(Acquire) == 0) {
            return false;
        }
        let mut page = first;
        while page < last {
            let l0 = page >> Self::L0_SHIFT;
            let mid_ptr = self.0[l0].load(Acquire);
            if mid_ptr.is_null() {
                page = ((l0 + 1) << Self::L0_SHIFT).min(last);
                continue;
            }
            // SAFETY: non-null and permanently allocated.
            let mid = unsafe { &*mid_ptr };
            let l0_end = ((l0 + 1) << Self::L0_SHIFT).min(last);
            while page < l0_end {
                let l1 = (page >> Self::L1_SHIFT) & (Self::L1_LEN - 1);
                let l1_end = (((page >> Self::L1_SHIFT) + 1) << Self::L1_SHIFT).min(l0_end);
                let leaf_ptr = mid[l1].load(Acquire);
                if leaf_ptr.is_null() {
                    page = l1_end;
                    continue;
                }
                // SAFETY: non-null and permanently allocated.
                let leaf = unsafe { &*leaf_ptr };
                while page < l1_end {
                    let w = leaf[page & (Self::L2_LEN - 1)].load(Acquire);
                    if w != 0 {
                        let t = taken[page - first].load(Acquire).max(ranged);
                        if w > t {
                            return false;
                        }
                    }
                    page += 1;
                }
            }
        }
        true
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::watch::{Shard, WHOLE};

    #[test]
    fn page_epochs_matches_the_journal_on_randomized_ranges() {
        static TABLE: PageEpochs = PageEpochs::new();
        let mut journal = Shard::new(false);
        let mut seed = 0x4d59_5df4_d0f3_3173u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut outcomes = [0usize; 2];
        for base in [0, 1017, 65529, PageEpochs::MAX_PAGES - 41] {
            for round in 1..6000 {
                let page = base + next() as usize % 41;
                let stamp = 1 + next() % (round + 7);
                let parts = if next() & 3 == 0 { WHOLE } else { 1 << (next() % 16) };
                journal.note_in(page, parts, stamp, Some(&TABLE));
                let first = base + next() as usize % 41;
                let len = (1 + next() as usize % 12).min(base + 41 - first);
                let last = first + len;
                let ranged = if next() & 1 != 0 { 0 } else { next() % (round + 7) };
                let taken: Vec<_> = (0..len).map(|_| next() % (round + 7)).collect();
                let copied: Vec<_> = taken.iter().copied().map(AtomicU64::new).collect();
                let old = (ranged != 0 || taken.iter().all(|&t| t != 0))
                    && journal.written.range(first..last).all(|(&p, &w)| w <= taken[p - first].max(ranged));
                let new = TABLE.all_within(first, last, &copied, ranged);
                assert_eq!(new, old, "{first}..{last} round {round}");
                outcomes[usize::from(new)] += 1;
            }
        }
        assert!(outcomes.iter().all(|&count| count > 500));
        assert!(!TABLE.all_within(PageEpochs::MAX_PAGES, PageEpochs::MAX_PAGES + 1, &[AtomicU64::new(9)], 0));
    }
}
