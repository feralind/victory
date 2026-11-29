//! Relay copy-back census. Read overlap is spatial, within a log window.
//! Read observations come from successful host::read calls. The title's
//! native loads and the GPU version seen by a caller are outside this census.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};

use super::torn::Landed;

type Key = (u64, u64, u64); // shadow ID, title base, shadow length
type Range = (usize, usize); // absolute VA, exclusive end

#[derive(Default)]
struct Fetch {
    bytes: usize,
    ranges: Vec<Range>,
}

impl Fetch {
    fn add(&mut self, range: Range) {
        self.bytes += range.1 - range.0;
        self.ranges.push(range);
    }
}

#[derive(Default)]
struct Census {
    fetches: HashMap<Key, Fetch>,
    reads: Vec<Range>,
    writers: BTreeMap<(Range, String), u64>,
}

static CENSUS: Mutex<Option<Census>> = Mutex::new(None);

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_COPYBACK_CENSUS").is_some_and(|v| v == "1"))
}

pub(super) fn fetched(pieces: &[Landed]) {
    if !on() {
        return;
    }
    let mut state = CENSUS.lock().unwrap_or_else(|e| e.into_inner());
    let all = &mut state.get_or_insert_with(Census::default).fetches;
    for (shadow, lo, hi, _) in pieces {
        let (start, len) = shadow.span();
        let base = start as usize;
        all.entry((shadow.id(), start, len)).or_default().add((base + lo, base + hi));
    }
}

pub(super) fn read(start: usize, len: usize) {
    if on() && len != 0 && let Some(end) = start.checked_add(len) {
        CENSUS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Census::default).reads.push((start, end));
    }
}

/// Declarations are possible writes and can cover more than the shader touched.
pub(super) fn writers<'a>(declarations: impl Iterator<Item = (Range, &'a str, u64)>) {
    if !on() {
        return;
    }
    let mut state = CENSUS.lock().unwrap_or_else(|e| e.into_inner());
    let all = &mut state.get_or_insert_with(Census::default).writers;
    for (range, name, count) in declarations {
        *all.entry((range, name.to_owned())).or_default() += count;
    }
}

fn by_fetch(all: HashMap<Key, Fetch>) -> Vec<(Key, Fetch)> {
    let mut ranked: Vec<_> = all.into_iter().collect();
    ranked.sort_unstable_by_key(|(key, fetch)| (Reverse(fetch.bytes), *key));
    ranked
}

/// Count a byte only once, even if it appears in many transfers or reads.
fn join(mut ranges: Vec<Range>) -> Vec<Range> {
    super::join_ranges(&mut ranges, std::iter::empty());
    ranges
}

fn overlap(left: &[Range], right: &[Range]) -> usize {
    let mut i = 0;
    let mut bytes = 0;
    for &(from, to) in left {
        while let Some(&(lo, hi)) = right.get(i) {
            if lo >= to {
                break;
            }
            bytes += to.min(hi).saturating_sub(from.max(lo));
            if hi > to {
                break;
            }
            i += 1;
        }
    }
    bytes
}

pub(super) fn log(frames: f64) {
    if !on() {
        return;
    }
    let Some(Census { fetches, reads, writers }) = CENSUS.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return;
    };
    let ranked = by_fetch(fetches);
    let bytes: usize = ranked.iter().map(|(_, fetch)| fetch.bytes).sum();
    let mb = |bytes: usize| bytes as f64 / 1e6 / frames.max(1.0);
    tracing::info!(
        "relay copyback census (VICTORY_COPYBACK_CENSUS=1): {:.2} MB fetched/frame in {} shadows, {} successful host read calls in the window",
        mb(bytes),
        ranked.len(),
        reads.len(),
    );
    let reads = join(reads);
    for ((id, start, len), fetch) in ranked.into_iter().take(10) {
        let count = fetch.ranges.len();
        let ranges = join(fetch.ranges);
        let read_overlap = overlap(&ranges, &reads);
        let unique: usize = ranges.iter().map(|&(lo, hi)| hi - lo).sum();
        tracing::info!(
            "relay copyback shadow {id} {start:#x}+{len:#x}: {:.2} MB fetched/frame in {:.1} copies/frame, \
             {unique} unique VA bytes fetched and {read_overlap} of them in host read calls in the window",
            mb(fetch.bytes),
            count as f64 / frames.max(1.0),
        );
        if let Some((((from, to), name), count)) = writers
            .iter()
            .filter(|(key, _)| {
                let (from, to) = key.0;
                super::touches(&ranges, from, to)
            })
            .max_by_key(|(_, count)| *count)
        {
            tracing::info!(
                "relay copyback shadow {id}: most frequent overlapping wide declaration {from:#x}+{:#x}, {name}, {count} times in the window",
                to - from,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_ten_by_repeated_dma_bytes_and_keeps_shadow_ids_distinct() {
        let mut all = HashMap::new();
        for id in 1..=11 {
            let mut fetch = Fetch::default();
            for _ in 0..id {
                fetch.add((100, 108));
            }
            all.insert((id, 100, 8), fetch);
        }
        let ranked = by_fetch(all);
        assert_eq!(ranked[0].0, (11, 100, 8));
        assert_eq!(ranked[0].1.bytes, 88);
        assert_eq!(ranked[9].0, (2, 100, 8));
        assert_eq!(ranked[10].0, (1, 100, 8));
    }

    #[test]
    fn read_overlap_counts_unique_bytes_across_repeats_and_holes() {
        let fetched = join(vec![(110, 120), (100, 104), (100, 104), (108, 110), (122, 129)]);
        let reads = join(vec![(100, 102), (103, 118), (101, 102), (119, 123), (125, 127), (129, 130)]);
        assert_eq!(fetched, [(100, 104), (108, 120), (122, 129)]);
        assert_eq!(overlap(&fetched, &reads), 17);
        assert_eq!(overlap(&fetched, &[]), 0);
        assert_eq!(overlap(&[], &reads), 0);
    }
}
