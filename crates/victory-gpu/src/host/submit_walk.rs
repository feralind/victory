//! Recorded inputs to the write-watch ask, stale check, and refresh plan.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use super::{
    Batch, ByCopy, FrontRefresh, HostList, Step, Touch, fold_touches, front_spans, join_keys,
    written_spans,
};
use crate::{shadow::Shadow, texture::Staging};

pub(super) fn on() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_SUBMIT_ONE_WALK") {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_SUBMIT_ONE_WALK"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Ask {
    None,
    Now,
    /// Before a learned-fill wait, keep every range and check eligibility
    /// once per copy after the wait, as the early planner does.
    AfterWait,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Refresh {
    None,
    Ahead,
    Front,
    WideFront,
}

type Span = (Arc<Shadow>, usize, usize);

pub(super) struct Walk {
    ask: Ask,
    refresh: Refresh,
    scan_stale: bool,
    // The late check consumes these in the order of the first refresh of
    // each copy. The same index resolves keys in the refresh plan.
    copies: Vec<Span>,
    at: ByCopy<usize>,
    // Match refresh_ask_ranges' insertion and iteration order: ask_rest
    // can skip a range covered by an earlier range in the same call.
    asked: ByCopy<(usize, usize)>,
    touches: Vec<Touch>,
    list_ends: Vec<usize>,
    textures_seen: HashSet<usize>,
    textures: Vec<Arc<Staging>>,
    stopped: bool,
}

impl Walk {
    fn new(ask: Ask, refresh: Refresh, scan_stale: bool) -> Self {
        Self {
            ask,
            refresh,
            scan_stale,
            copies: Vec::new(),
            at: ByCopy::default(),
            asked: ByCopy::default(),
            touches: Vec::new(),
            list_ends: Vec::new(),
            textures_seen: HashSet::new(),
            textures: Vec::new(),
            stopped: false,
        }
    }

    pub(super) fn gather(
        runs: &[&HostList],
        parts: &[usize],
        ask: Ask,
        scan_stale: bool,
        taken: impl Fn(&HostList, usize) -> bool,
    ) -> Self {
        let refresh = if super::refresh_front() {
            if super::wide_front(runs) {
                Refresh::WideFront
            } else {
                Refresh::Front
            }
        } else if super::ahead_of_writes() {
            Refresh::Ahead
        } else {
            Refresh::None
        };
        let mut walk = Self::new(ask, refresh, scan_stale);
        if ask != Ask::None || scan_stale || refresh != Refresh::None {
            let textures =
                matches!(refresh, Refresh::Front | Refresh::WideFront) && super::wide_textures();
            for (n, list) in runs.iter().enumerate() {
                walk.record(
                    &list.deferred().copies,
                    parts.contains(&n),
                    textures,
                    |i| taken(list, i),
                    Shadow::asked_ahead,
                );
            }
        }
        walk
    }

    fn record(
        &mut self,
        steps: &[Step],
        part: bool,
        wide_textures: bool,
        taken: impl Fn(usize) -> bool,
        asked: impl Fn(&Shadow) -> bool,
    ) {
        let front = matches!(self.refresh, Refresh::Front | Refresh::WideFront);
        if self.refresh == Refresh::Front && part {
            self.touches.push(Touch::Part);
        }
        let mut last = (0, 0);
        for (i, step) in steps.iter().enumerate() {
            let planning = self.refresh != Refresh::None && !self.stopped;
            match step {
                Step::Refresh(shadow, from, len) => {
                    let key = Arc::as_ptr(shadow) as usize;
                    let (from, to) = (*from, *from + *len);
                    if self.ask == Ask::Now && asked(shadow) {
                        let span = self.asked.entry(key).or_insert((from, to));
                        *span = (span.0.min(from), span.1.max(to));
                    }
                    if planning || self.scan_stale || self.ask == Ask::AfterWait {
                        if last.0 != key {
                            let index = *self.at.entry(key).or_insert_with(|| {
                                self.copies.push((shadow.clone(), from, to));
                                self.copies.len() - 1
                            });
                            last = (key, index);
                        }
                        let (_, start, end) = &mut self.copies[last.1];
                        *start = (*start).min(from);
                        *end = (*end).max(to);
                    }
                    if planning {
                        self.touches.push(Touch::Refresh(key, from, to));
                    }
                }
                Step::GpuWrite(shadow, ..) if planning => self
                    .touches
                    .push(Touch::Write(Arc::as_ptr(shadow) as usize)),
                Step::Texture(upload) if front && wide_textures => {
                    if self
                        .textures_seen
                        .insert(Arc::as_ptr(&upload.staging) as usize)
                    {
                        self.textures.push(upload.staging.clone());
                    }
                }
                Step::Copy(..) if self.refresh == Refresh::Ahead && planning && !taken(i) => {
                    self.stopped = true
                }
                Step::Run(_) | Step::Placed(_) if self.refresh == Refresh::Ahead => {
                    self.stopped = true
                }
                _ => {}
            }
        }
        if self.refresh == Refresh::WideFront {
            self.list_ends.push(self.touches.len());
        }
    }

    pub(super) fn ask_ranges(&self) -> Vec<(usize, usize)> {
        self.ranges(Shadow::asked_ahead)
    }

    fn ranges(&self, asked: impl Fn(&Shadow) -> bool) -> Vec<(usize, usize)> {
        match self.ask {
            Ask::None => Vec::new(),
            Ask::Now => self.asked.values().copied().collect(),
            // The same keys are inserted in the same order and into the
            // same kind of map as plan_refresh_ask.
            Ask::AfterWait => self
                .at
                .values()
                .filter_map(|&i| {
                    let (shadow, from, to) = &self.copies[i];
                    asked(shadow).then_some((*from, *to))
                })
                .collect(),
        }
    }

    fn pending_spans(&self, pending: impl Fn(&Shadow) -> bool) -> Vec<Span> {
        self.copies
            .iter()
            .filter(|(shadow, ..)| pending(shadow))
            .cloned()
            .collect()
    }

    pub(super) fn stale(&self) -> Vec<Span> {
        let scanning = std::time::Instant::now();
        super::stale_of(self.pending_spans(Shadow::writes_pending), scanning)
    }

    fn resolve(&self, spans: Vec<(usize, usize, usize)>) -> Vec<Span> {
        spans
            .into_iter()
            .map(|(key, from, to)| (self.copies[self.at[&key]].0.clone(), from, to))
            .collect()
    }

    /// Wide planning folds each list separately before joining it. Keep that
    /// rule (including empty spans) and let workers fold the recorded touches.
    fn wide_keys(&mut self, parts: &[usize]) -> Vec<(usize, usize, usize)> {
        let ends = std::mem::take(&mut self.list_ends);
        let folds = Arc::new(
            (0..ends.len())
                .map(|_| Mutex::new(Vec::new()))
                .collect::<Vec<_>>(),
        );
        let touches = std::mem::take(&mut self.touches);
        let output = folds.clone();
        crate::shadow::wide_each(ends.len(), move |n| {
            let start = if n == 0 { 0 } else { ends[n - 1] };
            let folded = fold_touches(touches[start..ends[n]].iter().copied());
            *output[n].lock().unwrap_or_else(|e| e.into_inner()) = folded;
        });
        let folds: Vec<_> = folds
            .iter()
            .map(|m| std::mem::take(&mut *m.lock().unwrap_or_else(|e| e.into_inner())))
            .collect();
        join_keys(folds.iter().map(Vec::as_slice), parts)
    }

    pub(super) fn take_front_plan(&mut self, parts: &[usize]) -> Option<FrontRefresh> {
        let keys = match self.refresh {
            Refresh::WideFront => self.wide_keys(parts),
            Refresh::Front => front_spans(std::mem::take(&mut self.touches).into_iter()),
            _ => return None,
        };
        Some((
            self.resolve(keys),
            std::mem::take(&mut self.textures),
            std::mem::take(&mut self.textures_seen),
        ))
    }

    pub(super) fn refresh_ahead(&mut self, batch: &mut Batch) {
        if self.refresh == Refresh::Ahead {
            let spans = written_spans(std::mem::take(&mut self.touches).into_iter());
            batch.refresh_ahead_spans(self.resolve(spans));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn copy(start: u64) -> Arc<Shadow> {
        // The walk uses identity and ranges only.
        Shadow::unbacked(start, std::ptr::null_mut(), 4096, false)
    }

    fn read(shadow: &Arc<Shadow>, from: usize, len: usize) -> Step {
        Step::Refresh(shadow.clone(), shadow.span().0 as usize + from, len)
    }

    fn write(shadow: &Arc<Shadow>) -> Step {
        Step::GpuWrite(shadow.clone(), shadow.span().0 as usize, 1, false)
    }

    fn keys(spans: Vec<Span>) -> Vec<(u64, usize, usize)> {
        spans
            .into_iter()
            .map(|(shadow, from, to)| (shadow.span().0, from, to))
            .collect()
    }

    #[test]
    fn live_ask_checks_every_refresh_and_keeps_hash_table_order() {
        let a = copy(0x1000);
        let b = copy(0x2000);
        let c = copy(0x1000);
        let steps = [
            read(&a, 0, 4),
            read(&b, 12, 6),
            read(&a, 32, 8),
            read(&c, 4, 2),
            read(&a, 48, 16),
        ];
        let asked = [true, true, false, true, true];
        let mut baseline = ByCopy::default();
        for (step, eligible) in steps.iter().zip(asked) {
            if let Step::Refresh(shadow, from, len) = step
                && eligible
            {
                let span = baseline
                    .entry(Arc::as_ptr(shadow) as usize)
                    .or_insert((*from, *from + *len));
                *span = (span.0.min(*from), span.1.max(*from + *len));
            }
        }
        let i = Cell::new(0);
        let mut walk = Walk::new(Ask::Now, Refresh::None, true);
        walk.record(
            &steps,
            false,
            false,
            |_| false,
            |_| {
                let n = i.get();
                i.set(n + 1);
                asked[n]
            },
        );
        assert_eq!(i.get(), asked.len());
        assert_eq!(
            walk.ask_ranges(),
            baseline.into_values().collect::<Vec<_>>()
        );
        assert_eq!(
            keys(walk.pending_spans(|_| true)),
            [
                (0x1000, 0x1000, 0x1040),
                (0x2000, 0x200c, 0x2012),
                (0x1000, 0x1004, 0x1006)
            ]
        );
    }

    #[test]
    fn early_plan_tests_current_eligibility_and_rechecks_pending_copies_in_order() {
        let a = copy(0x1000);
        let b = copy(0x2000);
        let mut walk = Walk::new(Ask::AfterWait, Refresh::None, true);
        walk.record(
            &[read(&a, 16, 0), read(&b, 0, 4), read(&a, 48, 0)],
            false,
            false,
            |_| false,
            |_| {
                panic!("eligibility is checked after the wait");
            },
        );
        assert_eq!(walk.ranges(|s| s.id() == a.id()), [(0x1010, 0x1030)]);
        assert_eq!(walk.ranges(|s| s.id() == b.id()), [(0x2000, 0x2004)]);
        let pending = std::cell::RefCell::new(Vec::new());
        let got = walk.pending_spans(|s| {
            pending.borrow_mut().push(s.id());
            true
        });
        assert_eq!(pending.into_inner(), [a.id(), b.id()]);
        assert_eq!(
            keys(got),
            [(0x1000, 0x1010, 0x1030), (0x2000, 0x2000, 0x2004)]
        );
        assert_eq!(
            keys(walk.pending_spans(|s| s.id() == b.id())),
            [(0x2000, 0x2000, 0x2004)]
        );
    }

    #[test]
    fn early_ask_matches_the_original_table_across_growth() {
        let shadows: Vec<_> = (1..=48).map(|n| copy(n * 0x1000)).collect();
        let mut original = super::super::AskSpans::default();
        let mut steps = Vec::new();
        for shadow in shadows.iter().rev() {
            let from = shadow.span().0 as usize;
            original.insert(
                Arc::as_ptr(shadow) as usize,
                (shadow.clone(), (from, from + 16)),
            );
            steps.push(read(shadow, 0, 4));
            steps.push(read(shadow, 8, 8));
        }
        let mut walk = Walk::new(Ask::AfterWait, Refresh::None, true);
        walk.record(&steps, false, false, |_| false, |_| unreachable!());
        assert_eq!(
            walk.ranges(|_| true),
            original
                .into_values()
                .map(|(_, range)| range)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn front_respects_part_order_and_wide_folding() {
        let a = copy(0x1000);
        let b = copy(0x2000);
        let lists = [
            vec![write(&b), read(&a, 0, 4), write(&a), read(&a, 0, 512)],
            vec![],
            vec![read(&a, 12, 4), read(&b, 10, 8)],
            vec![read(&a, 64, 0)],
        ];
        for mode in [Refresh::Front, Refresh::WideFront] {
            let mut walk = Walk::new(Ask::None, mode, false);
            for (n, steps) in lists.iter().enumerate() {
                walk.record(steps, n == 2, false, |_| false, |_| false);
            }
            let (spans, textures, seen) = walk.take_front_plan(&[2]).unwrap();
            let a_end = if mode == Refresh::Front {
                0x1040
            } else {
                0x1010
            };
            assert_eq!(
                keys(spans),
                [(0x2000, 0x200a, 0x2012), (0x1000, 0x1000, a_end)]
            );
            assert!(textures.is_empty() && seen.is_empty());
        }
    }

    #[test]
    fn ahead_skips_taken_copies_and_stops_at_title_writes() {
        let a = copy(0x1000);
        let b = copy(0x2000);
        for make_barrier in
            [|| Step::Copy(0, 0, 0), || Step::Run(Box::new(|| {}))] as [fn() -> Step; 2]
        {
            let mut walk = Walk::new(Ask::Now, Refresh::Ahead, true);
            walk.record(
                &[
                    read(&a, 0, 4),
                    Step::Copy(0, 0, 0),
                    read(&a, 4, 4),
                    write(&a),
                ],
                false,
                false,
                |i| i == 1,
                |_| true,
            );
            walk.record(
                &[make_barrier(), read(&b, 0, 8), write(&b)],
                false,
                false,
                |_| false,
                |_| true,
            );
            let plan = written_spans(std::mem::take(&mut walk.touches).into_iter());
            assert_eq!(keys(walk.resolve(plan)), [(0x1000, 0x1000, 0x1008)]);
            assert_eq!(
                keys(walk.pending_spans(|_| true)),
                [(0x1000, 0x1000, 0x1008), (0x2000, 0x2000, 0x2008)]
            );
        }
    }

    #[test]
    fn batch_keeps_capacity_and_releases_previous_submission_state() {
        let shadow = copy(0x1000);
        let mut batch = Batch::reused();
        batch.add(&shadow, 0x1000, 8);
        batch.ahead.insert(1, (1, 2));
        batch.texture_due(&shadow);
        batch.placed.push((shadow.clone(), 0x1000, vec![0; 4]));
        let site = super::super::fill_trace::StageSite {
            start: 0x1000,
            len: 4,
            generation: 1,
        };
        batch
            .fill_mirrors
            .push(super::super::fill_stage::Mirror::new(
                site,
                &shadow,
                vec![0; 4],
            ));
        batch.fills.push((0, 0, 0));
        batch.trace_fills.reserve(1 << 17);
        batch.front = true;
        batch.give_back();

        let batch = Batch::reused();
        assert!(!batch.front);
        assert!(batch.refreshes.is_empty() && batch.refreshes.capacity() > 0);
        assert!(batch.index.is_empty() && batch.index.capacity() > 0);
        assert!(batch.textures.is_empty() && batch.ahead.is_empty() && batch.due.is_empty());
        assert!(batch.placed.is_empty() && batch.fills.is_empty() && batch.fill_mirrors.is_empty());
        assert_eq!(batch.trace_fills.capacity(), 0);
        assert_eq!(Arc::strong_count(&shadow), 2); // local and unbacked's test-only reference
    }
}
