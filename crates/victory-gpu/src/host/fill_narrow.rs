use super::{
    FINISHED, HostList, Line, WHY_READ, blocked_by_but, card_steps, copy_mapped, line, relay_wait,
};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

pub(super) fn on() -> bool {
    // VICTORY_FILL_NARROW=1 moves independent planning before a learned-fill
    // wait and waits through its overlapping producer flights. Off by default.
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_FILL_NARROW").is_some_and(|v| v == "1"))
}

fn verify() -> bool {
    // VICTORY_FILL_NARROW_VERIFY=1 checks the narrow bytes against a full
    // landing wait before sending the submission. Off by default.
    static VERIFY: OnceLock<bool> = OnceLock::new();
    *VERIFY.get_or_init(|| std::env::var_os("VICTORY_FILL_NARROW_VERIFY").is_some_and(|v| v == "1"))
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
struct Range {
    src: usize,
    len: usize,
}

impl Range {
    fn end(self) -> usize {
        self.src + self.len
    }
}

struct Fill {
    dst: usize,
    range: Range,
    producer: u64,
}

pub(super) struct Plan {
    fills: Vec<Fill>,
    after: u64,
    full: u64,
    site: Range,
    eligible: bool,
    validate: bool,
}

fn producer<'a>(range: Range, writers: impl IntoIterator<Item = &'a card_steps::Writer>) -> u64 {
    writers
        .into_iter()
        .filter(|w| w.overlaps(range.src, range.end()))
        .map(|w| w.flight)
        .max()
        .unwrap_or(0)
}

fn pending(after: u64, finished: u64) -> bool {
    after > finished
}

impl Plan {
    /// Capture under the submission lock. The relay can move flights from
    /// the queue to landing, but another submit cannot add a newer producer.
    pub(super) fn capture(runs: &[&HostList]) -> Option<Self> {
        let fills = card_steps::learned_fills(runs);
        if fills.is_empty() {
            return None;
        }
        let line = line();
        let finished = FINISHED.load(Ordering::Acquire);
        let writers = if on() {
            card_steps::writers(&line.line)
        } else {
            Vec::new()
        };
        let fills: Vec<_> = fills
            .into_iter()
            .map(|(dst, src, len)| {
                let range = Range { src, len };
                let producer = producer(range, line.landing.iter().chain(&writers));
                Fill {
                    dst,
                    range,
                    producer,
                }
            })
            .collect();
        let after = fills.iter().map(|f| f.producer).max().unwrap_or(0);
        let site = fills
            .iter()
            .filter(|f| super::read_blocked(&line.written, f.range.src, f.range.len))
            .max_by_key(|f| f.producer)?
            .range;
        let full = line
            .line
            .iter()
            .rev()
            .find_map(|item| match item {
                super::Late::Run(flight) => Some(flight.number),
                _ => None,
            })
            .unwrap_or_else(|| super::DRAINED.load(Ordering::Acquire));
        let mut plan = Self {
            fills,
            after,
            full,
            site,
            eligible: false,
            validate: false,
        };
        // Preserve the ordinary wait if some other step needs it, or a
        // blocked fill cannot be attributed to an ordered producer.
        plan.eligible = on()
            && pending(after, finished)
            && after <= full
            && plan.fills.iter().all(|fill| {
                fill.producer != 0
                    || !super::read_blocked(&line.written, fill.range.src, fill.range.len)
            })
            && !plan.other_blocks(&line, runs);
        Some(plan)
    }

    pub(super) fn can_narrow(&self) -> bool {
        self.eligible
    }

    fn other_blocks(&self, line: &Line, runs: &[&HostList]) -> bool {
        blocked_by_but(&line.written, runs, false, &|src, len| {
            self.fills.iter().any(|f| f.range == (Range { src, len }))
        })
        .is_some()
            || card_steps::copied_read(&card_steps::copies(line), runs)
    }

    pub(super) fn wait(&mut self, runs: &[&HostList]) {
        let waited = relay_wait(WHY_READ, |_| {
            !pending(self.after, FINISHED.load(Ordering::Acquire))
        });
        // Recheck both the byte ranges and the remaining submission order
        // before any CPU reads. The submission lock is still held.
        let fallback = {
            let line = line();
            let finished = FINISHED.load(Ordering::Acquire);
            let writers = card_steps::writers(&line.line);
            self.fills.iter().any(|f| {
                pending(
                    producer(f.range, line.landing.iter().chain(&writers)),
                    finished,
                )
            }) || self.other_blocks(&line, runs)
        };
        if fallback {
            let fallback = relay_wait(WHY_READ, |_| {
                !pending(self.full, FINISHED.load(Ordering::Acquire))
            });
            self.record_wait(waited);
            self.record_wait(fallback);
        } else {
            self.record_wait(waited);
            if waited.is_none() && crate::live_diag::on() {
                notes(self.site, None, true);
            }
            self.validate = verify();
        }
    }

    pub(super) fn record_wait(&self, waited: Option<Duration>) {
        if waited.is_some() && crate::live_diag::on() {
            notes(self.site, waited, false);
        }
    }

    pub(super) fn verifying(&self) -> bool {
        self.validate
    }

    pub(super) fn includes(&self, dst: usize, src: usize, len: usize) -> bool {
        self.fills
            .iter()
            .any(|f| f.dst == dst && f.range == (Range { src, len }))
    }

    pub(super) fn verify_fill(&self, dst: usize, src: usize, len: usize) {
        // Sample at the fill's normal place in the step sequence. Publish
        // reference bytes if landing or a late store changes the source.
        copy_mapped(dst as *mut u8, src as *const u8, len, false);
        relay_wait(WHY_READ, |_| {
            !pending(self.full, FINISHED.load(Ordering::Acquire))
        });
        let mut reference = vec![0u8; len];
        copy_mapped(reference.as_mut_ptr(), src as *const u8, len, false);
        // SAFETY: the list owns this mapped upload allocation until landing.
        let used = unsafe { std::slice::from_raw_parts_mut(dst as *mut u8, len) };
        if used != reference {
            tracing::warn!(
                src = format_args!("{src:#x}"),
                len = format_args!("{len:#x}"),
                producer = self
                    .fills
                    .iter()
                    .find(|f| f.dst == dst && f.range == (Range { src, len }))
                    .map_or(0, |f| f.producer),
                full = self.full,
                "learned upload fill differed after the full landing wait"
            );
            used.copy_from_slice(&reference);
        }
    }
}

#[derive(Default)]
struct Counts {
    waits: u64,
    ns: u64,
    avoided: u64,
}

static SITES: Mutex<Option<HashMap<Range, Counts>>> = Mutex::new(None);

fn notes(site: Range, waited: Option<Duration>, avoided: bool) {
    let mut sites = SITES.lock().unwrap_or_else(|e| e.into_inner());
    let counts = sites
        .get_or_insert_with(HashMap::new)
        .entry(site)
        .or_default();
    if let Some(waited) = waited {
        counts.waits += 1;
        counts.ns += waited.as_nanos() as u64;
    }
    counts.avoided += u64::from(avoided);
}

pub(crate) fn live_fields(frames: usize) -> String {
    let mut sites: Vec<_> = SITES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .unwrap_or_default()
        .into_iter()
        .collect();
    let (waits, ns, avoided) = sites
        .iter()
        .fold((0, 0, 0), |(waits, ns, avoided), (_, c)| {
            (waits + c.waits, ns + c.ns, avoided + c.avoided)
        });
    sites.sort_unstable_by_key(|(site, c)| (std::cmp::Reverse((c.ns, c.waits, c.avoided)), *site));
    let frames = frames.max(1) as f64;
    let mut line = format!(
        "fill_waits_per_frame={:.2} fill_wait_ms_per_frame={:.3} fill_waits_avoided_per_frame={:.2}",
        waits as f64 / frames,
        ns as f64 / 1e6 / frames,
        avoided as f64 / frames,
    );
    use std::fmt::Write;
    for i in 0..3 {
        if let Some((range, c)) = sites.get(i) {
            let Range { src, len } = *range;
            let _ = write!(
                line,
                " fill_site{}={src:#x}+{len:#x},{:.2},{:.3},{:.2}",
                i + 1,
                c.waits as f64 / frames,
                c.ns as f64 / 1e6 / frames,
                c.avoided as f64 / frames
            );
        } else {
            let _ = write!(line, " fill_site{}=na", i + 1);
        }
    }
    line
}

#[cfg(test)]
mod fill_narrow_tests {
    use super::*;

    fn writer(flight: u64, from: usize, to: usize) -> card_steps::Writer {
        card_steps::Writer::test_writer(flight, from, to)
    }

    #[test]
    fn accepts_only_exact_overlaps_and_uses_last_producer() {
        let writers = [
            writer(41, 80, 105),
            writer(42, 110, 120),
            writer(43, 109, 113),
            writer(44, 96, 100),
            writer(45, 108, 108),
        ];
        assert_eq!(producer(Range { src: 100, len: 10 }, &writers), 43);
        assert_eq!(producer(Range { src: 120, len: 1 }, &writers), 0);
        assert_eq!(producer(Range { src: 108, len: 0 }, &writers), 0);
    }

    #[test]
    fn waits_for_the_queued_producer_after_an_earlier_landing() {
        let landing = [writer(11, 100, 104)];
        let queued = [writer(12, 103, 107), writer(13, 107, 150)];
        let after = producer(Range { src: 100, len: 7 }, landing.iter().chain(&queued));
        assert_eq!(after, 12);
        assert!(pending(after, 11));
        assert!(!pending(after, 12));
        assert!(!pending(after, 13));
    }
}
