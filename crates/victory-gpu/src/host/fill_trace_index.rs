//! Dynamic overlap summaries for half-open spans in title address space.
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
pub(super) struct Hit {
    pub(super) min_len: usize,
    pub(super) id: u64,
    other: u64,
}

impl Hit {
    pub(super) fn has_other(self, id: u64) -> bool {
        self.id != id || self.other != id
    }

    fn merge(a: Option<Self>, b: Option<Self>) -> Option<Self> {
        match (a, b) {
            (Some(a), Some(b)) => Some(Self {
                min_len: a.min_len.min(b.min_len),
                id: a.id.min(b.id),
                other: a.other.max(b.other),
            }),
            (a, b) => a.or(b),
        }
    }
}

/// Each span is stored in the maximal aligned binary blocks it covers.
/// A query visits at most two partial blocks per address bit. A fully covered
/// block can answer from its summary, even if it contains many aliases.
#[derive(Default)]
pub(super) struct Coverage(Option<Box<Block>>);

#[derive(Default)]
struct Block {
    entries: BTreeSet<(usize, u64)>,
    children: [Option<Box<Block>>; 2],
    own: Option<Hit>,
    summary: Option<Hit>,
}

impl Coverage {
    pub(super) fn change(&mut self, start: usize, end: usize, id: u64, insert: bool) {
        if start < end {
            Block::change(
                &mut self.0,
                (0, usize::MAX),
                (start, end - 1),
                (end - start, id),
                insert,
            );
        }
    }

    pub(super) fn has_other(&self, start: usize, end: usize, id: u64) -> bool {
        start < end
            && self
                .0
                .as_ref()
                .is_some_and(|block| block.has_other((0, usize::MAX), (start, end - 1), id))
    }

    pub(super) fn hit(&self, start: usize, end: usize) -> Option<Hit> {
        if start >= end {
            return None;
        }
        self.0.as_ref()?.hit((0, usize::MAX), (start, end - 1))
    }
}

impl Block {
    fn summarize_entries(&self) -> Option<Hit> {
        let mut entries = self.entries.iter();
        let &(min_len, id) = entries.next()?;
        // Two distinct representatives suffice to exclude any one generation.
        let other = entries.next().map_or(id, |&(_, id)| id);
        Some(Hit {
            min_len,
            id: id.min(other),
            other: id.max(other),
        })
    }

    // Bounds within the binary tree are inclusive, so the root fits in usize.
    fn change(
        block: &mut Option<Box<Self>>,
        (lo, hi): (usize, usize),
        range: (usize, usize),
        entry: (usize, u64),
        insert: bool,
    ) {
        let node = if insert {
            block.get_or_insert_with(Default::default)
        } else {
            block.as_mut().expect("removing an unindexed span")
        };
        if range.0 <= lo && hi <= range.1 {
            if insert {
                node.entries.insert(entry);
            } else {
                node.entries.remove(&entry);
            }
            node.own = node.summarize_entries();
        } else {
            let mid = lo + (hi - lo) / 2;
            if range.0 <= mid {
                Self::change(&mut node.children[0], (lo, mid), range, entry, insert);
            }
            if mid < range.1 {
                Self::change(&mut node.children[1], (mid + 1, hi), range, entry, insert);
            }
        }
        node.summary = node.children.iter().fold(node.own, |hit, child| {
            Hit::merge(hit, child.as_ref().and_then(|child| child.summary))
        });
        if node.summary.is_none() {
            *block = None;
        }
    }

    fn has_other(&self, (lo, hi): (usize, usize), range: (usize, usize), id: u64) -> bool {
        if !self.summary.is_some_and(|hit| hit.has_other(id)) {
            return false;
        }
        if (range.0 <= lo && hi <= range.1) || self.own.is_some_and(|hit| hit.has_other(id)) {
            return true;
        }
        let mid = lo + (hi - lo) / 2;
        (range.0 <= mid
            && self.children[0]
                .as_ref()
                .is_some_and(|child| child.has_other((lo, mid), range, id)))
            || (mid < range.1
                && self.children[1]
                    .as_ref()
                    .is_some_and(|child| child.has_other((mid + 1, hi), range, id)))
    }

    fn hit(&self, (lo, hi): (usize, usize), range: (usize, usize)) -> Option<Hit> {
        if range.0 <= lo && hi <= range.1 {
            return self.summary;
        }
        let mut hit = self.own;
        let mid = lo + (hi - lo) / 2;
        if range.0 <= mid {
            if let Some(child) = &self.children[0] {
                hit = Hit::merge(hit, child.hit((lo, mid), range));
            }
        }
        if mid < range.1 {
            if let Some(child) = &self.children[1] {
                hit = Hit::merge(hit, child.hit((mid + 1, hi), range));
            }
        }
        hit
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn stage_index_removes_the_same_overlapping_allocations_as_retain() {
        let mut spans = BTreeMap::new();
        let mut coverage = Coverage::default();
        let allocations = [
            (1usize, 512),
            (63, 65),
            (128, 1),
            (255, 1000),
            (1024, 1),
            (usize::MAX - 2, 10),
            (usize::MAX, 1),
        ];
        for (start, len) in allocations {
            let end = start.saturating_add(len);
            spans.insert(start, end);
            coverage.change(start, end, start as u64, true);
        }
        for (start, end) in [
            (128, 255),
            (1024, 1025),
            (63, 128),
            (1, 512),
            (usize::MAX - 1, usize::MAX),
        ] {
            let mut expected = BTreeSet::new();
            spans.retain(|&base, &mut limit| {
                let keep = base >= end || limit <= start;
                if !keep {
                    expected.insert(base);
                }
                keep
            });
            let mut found = BTreeSet::new();
            while let Some(hit) = coverage.hit(start, end) {
                let base = hit.id as usize;
                assert!(found.insert(base));
                // Recreate the original extent from a separate lookup, not
                // Hit::min_len, which may refer to another allocation.
                let (_, len) = allocations.iter().find(|&&(at, _)| at == base).unwrap();
                let limit = base.saturating_add(*len);
                coverage.change(base, limit, hit.id, false);
            }
            assert_eq!(found, expected);
        }
    }
}
