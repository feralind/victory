//! Queue-ordered staging for learned fills with certified buffer-copy producers.
use super::{HostList, Step, blocking_step, card_steps, fill_trace, line};
use crate::shadow::Shadow;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use windows::Win32::Graphics::Direct3D12::{D3D12_RANGE, ID3D12Resource};

use fill_trace::StageSite;

// D3D12 constant-buffer views require 256-byte alignment and allow 64 KiB.
const ALIGN: u64 = 256;
pub(crate) const MAX_FILL: usize = 64 << 10;

pub(super) fn verify() -> bool {
    // Preserve the normal consumer and compare it with a queued staging readback.
    // VICTORY_FILL_GPU_STAGE_VERIFY=1 enables this mode. Off by default.
    static VERIFY: OnceLock<bool> = OnceLock::new();
    *VERIFY
        .get_or_init(|| std::env::var_os("VICTORY_FILL_GPU_STAGE_VERIFY").is_some_and(|v| v == "1"))
}

pub(crate) fn on() -> bool {
    // VICTORY_FILL_GPU_STAGE=1 replaces learned-fill landing waits
    // with queue-ordered copies when all blocked reads qualify. Off by default.
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_FILL_GPU_STAGE").is_some_and(|v| v == "1"))
        || verify()
}

/// The exact bytes delivered to both the CPU mirror and the producer's
/// private upload buffer, when placement took the source on the CPU.
pub(super) struct Mirror {
    site: StageSite,
    shadow: Arc<Shadow>,
    bytes: Vec<u8>,
}

impl Mirror {
    pub(super) fn new(site: StageSite, shadow: &Arc<Shadow>, bytes: Vec<u8>) -> Self {
        Self {
            site,
            shadow: shadow.clone(),
            bytes,
        }
    }
}

pub(super) struct Producer(Mirror);

impl Producer {
    fn key(&self) -> (usize, usize, *const Shadow) {
        let mirror = &self.0;
        (
            mirror.site.start,
            mirror.site.len,
            Arc::as_ptr(&mirror.shadow),
        )
    }

    pub(super) fn find(
        sorted: &[Arc<Self>],
        shadow: &Arc<Shadow>,
        from: usize,
        to: usize,
    ) -> Option<Arc<Self>> {
        let key = (from, to.checked_sub(from)?, Arc::as_ptr(shadow));
        let first = sorted.partition_point(|producer| producer.key() < key);
        sorted
            .get(first)
            .filter(|producer| producer.key() == key)
            .cloned()
    }
}

/// Certify one whole-span copy, using the actual write steps rather than
/// trace strings or the joined shadow ranges. Ordered writes are recorded
/// independently of UAV write deduplication.
pub(super) fn producers(
    runs: &[&HostList],
    mut mirrors: Vec<Mirror>,
    picked: &[crate::picked::Range],
) -> Vec<Arc<Producer>> {
    mirrors.retain(|mirror| {
        let site = mirror.site;
        mirror.shadow.carded() && fill_trace::registered(site.start, site.len) == Some(site)
    });
    if mirrors.is_empty() {
        return Vec::new();
    }

    let mut targets = Vec::new();
    super::join_ranges(
        &mut targets,
        mirrors.iter().map(|mirror| {
            let site = mirror.site;
            (site.start, site.start + site.len)
        }),
    );
    let mut writes = ProducerWrites::default();
    for &(_, at, len) in picked {
        writes.push(&targets, at, len, None);
    }
    for list in runs {
        for step in &list.deferred().copies {
            match step {
                Step::GpuWrite(shadow, at, len, ordered) => {
                    let source = ordered.then_some((Arc::as_ptr(shadow), ProducerWrites::GPU));
                    writes.push(&targets, *at, *len, source);
                }
                Step::Placed(p) => {
                    let source = p
                        .upload_source()
                        .then_some((Arc::as_ptr(&p.shadow), ProducerWrites::PLACED));
                    writes.push(&targets, p.dst, p.len, source);
                }
                &Step::Copy(dst, _, len) => writes.push(&targets, dst, len, None),
                Step::Run(_) => return Vec::new(),
                _ => {}
            }
        }
    }
    writes.sort();
    let mut producers: Vec<_> = mirrors
        .into_iter()
        .filter(|mirror| writes.certifies(mirror.site, Arc::as_ptr(&mirror.shadow)))
        .map(|mirror| Arc::new(Producer(mirror)))
        .collect();
    // Preserve the first mirror for duplicate keys.
    producers.sort_by_key(|producer| producer.key());
    producers
}

#[derive(Default)]
struct ProducerWrites {
    starts: Vec<usize>,
    ends: Vec<usize>,
    exact: HashMap<(usize, usize, *const Shadow), u8>,
}

impl ProducerWrites {
    const GPU: u8 = 1;
    const PLACED: u8 = 2;

    fn push(
        &mut self,
        targets: &[(usize, usize)],
        at: usize,
        len: usize,
        source: Option<(*const Shadow, u8)>,
    ) {
        let end = at.saturating_add(len);
        if super::touches(targets, at, end) {
            self.starts.push(at);
            self.ends.push(end);
            if let Some((shadow, kind)) = source {
                *self.exact.entry((at, len, shadow)).or_default() |= kind;
            }
        }
    }

    fn sort(&mut self) {
        self.starts.sort_unstable();
        self.ends.sort_unstable();
    }

    /// Exactly two overlaps, one ordered write and one placed upload through
    /// the mirror's shadow. A second write of either kind still blocks staging.
    fn certifies(&self, site: StageSite, shadow: *const Shadow) -> bool {
        let key = (site.start, site.len, shadow);
        if self.exact.get(&key).copied() != Some(Self::GPU | Self::PLACED) {
            return false;
        }
        let starts = self
            .starts
            .partition_point(|&at| at < site.start + site.len);
        let ends = self.ends.partition_point(|&end| end <= site.start);
        starts - ends == 2
    }
}

#[derive(Clone, Copy)]
pub(super) enum Fallback {
    Registration,
    Learning,
    Producer,
    CpuStore,
    Source,
    OtherLearnedFill,
    OtherBlockedRead,
    CopiedRead,
    DeferredFill,
    DeferredRefresh,
    DeferredCopy,
    DeferredGpuWrite,
    DeferredPlaced,
    DeferredHost,
    Destination,
    Allocation,
}

impl Fallback {
    const NAMES: [&str; Self::Allocation as usize + 1] = [
        "registration",
        "learning",
        "producer",
        "cpu_store",
        "source",
        "other_learned_fill",
        "other_blocked_read",
        "copied_read",
        "deferred_fill",
        "deferred_refresh",
        "deferred_copy",
        "deferred_gpuwrite",
        "deferred_placed",
        "deferred_host",
        "destination",
        "allocation",
    ];

    fn competing(
        self,
        address: usize,
        size: usize,
        producer_kind: impl FnOnce() -> &'static str,
        cause: Option<Self>,
    ) -> Self {
        static LOGGED: AtomicU64 = AtomicU64::new(0);
        let bit = 1 << self as usize;
        if LOGGED.fetch_or(bit, Relaxed) & bit == 0 {
            let registered_size = fill_trace::registered_size(address, size);
            tracing::info!(
                reason = Self::NAMES[self as usize],
                address = format_args!("{address:#x}"),
                size,
                ?registered_size,
                producer_kind = producer_kind(),
                cause = cause.map(|reason| Self::NAMES[reason as usize]),
                "FILLSTAGE competing span"
            );
        }
        self
    }
}

pub(super) struct Fill {
    pub(super) list: usize,
    pub(super) step: usize,
    pub(super) dst: usize,
    pub(super) slot: (usize, u32),
    pub(super) source: usize,
}

struct Source {
    producer: Arc<Producer>,
    staging: u64,
}

pub(super) struct Candidate {
    sources: Vec<Source>,
    fills: Vec<Fill>,
}

impl Candidate {
    pub(super) fn fills(&self) -> &[Fill] {
        &self.fills
    }

    pub(super) fn site(&self, source: usize) -> StageSite {
        self.sources[source].producer.0.site
    }

    pub(super) fn offset(&self, source: usize) -> u64 {
        self.sources[source].staging
    }
}

fn staging_stride(len: usize) -> u64 {
    (len as u64).next_multiple_of(ALIGN)
}

fn latest<'a>(
    site: StageSite,
    writers: impl Iterator<Item = &'a card_steps::Writer>,
) -> Result<Option<Arc<Producer>>, Fallback> {
    let mut latest: Option<(u64, &Arc<Producer>)> = None;
    for writer in writers.filter(|w| w.overlaps(site.start, site.start + site.len)) {
        let producer = writer.fill_producer.as_ref().ok_or(Fallback::Producer)?;
        if producer.0.site != site {
            return Err(Fallback::Registration);
        }
        if let Some((flight, previous)) = latest {
            if !Arc::ptr_eq(&previous.0.shadow, &producer.0.shadow) || flight == writer.flight {
                return Err(Fallback::Producer);
            }
            if flight > writer.flight {
                continue;
            }
        }
        latest = Some((writer.flight, producer));
    }
    Ok(latest.map(|(_, producer)| producer.clone()))
}

impl Candidate {
    pub(super) fn capture(runs: &[&HostList]) -> Result<Option<Self>, Fallback> {
        let learned = card_steps::learned_fills(runs);
        let line = line();
        let mut seen = HashSet::new();
        let blocked: Vec<_> = learned
            .into_iter()
            .map(|(_, src, len)| (src, len))
            .filter(|&(src, len)| {
                super::read_blocked(&line.written, src, len) && seen.insert((src, len))
            })
            .collect();
        if blocked.is_empty() {
            return Ok(None);
        }

        let submit = super::STARTED.load(Relaxed) + 1;
        // Observe every registered span, in fill order, even if another span
        // fails. Repeated fills in one submission are one observation.
        let registered: Vec<_> = blocked
            .iter()
            .map(|&(src, len)| {
                let site = fill_trace::registered(src, len).ok_or(Fallback::Registration)?;
                if !fill_trace::learn_stage(site, submit) {
                    return Err(Fallback::Learning);
                }
                Ok(site)
            })
            .collect();
        let mut by_start: Vec<_> = registered
            .iter()
            .enumerate()
            .filter_map(|(i, site)| site.as_ref().ok().map(|site| (site.start, site.len, i)))
            .collect();
        by_start.sort_unstable();
        let mut targets = Vec::new();
        super::join_ranges(
            &mut targets,
            by_start.iter().map(|&(at, len, _)| (at, at + len)),
        );
        let mut relevant = vec![Vec::new(); registered.len()];
        let queued;
        if !targets.is_empty() {
            queued =
                card_steps::writers_in(&line.line, |from, to| super::touches(&targets, from, to));
            for writer in line.landing.iter().chain(&queued) {
                let (from, to) = writer.span();
                let earliest = from.saturating_sub(MAX_FILL - 1);
                let first = by_start.partition_point(|&(start, _, _)| start < earliest);
                for &(start, len, i) in by_start[first..]
                    .iter()
                    .take_while(|&&(start, _, _)| start < to)
                {
                    if writer.overlaps(start, start + len) {
                        relevant[i].push(writer);
                    }
                }
            }
        }
        let producer_kind = |src: usize, len: usize, default| {
            let end = src.saturating_add(len);
            let queued = card_steps::writers_in(&line.line, |from, to| {
                src < end && from < to && from < end && src < to
            });
            line.landing
                .iter()
                .chain(&queued)
                .filter(|w| w.overlaps(src, end))
                .min_by_key(|w| w.fill_producer.is_some())
                .map_or(default, card_steps::Writer::producer_kind)
        };
        let mut producers = Vec::with_capacity(blocked.len());
        let mut first_failure = None;
        for ((&(src, len), registered), writers) in blocked.iter().zip(registered).zip(relevant) {
            let found = registered
                .and_then(|site| latest(site, writers.into_iter())?.ok_or(Fallback::Producer));
            match found {
                Ok(producer) => producers.push(producer),
                Err(cause) => {
                    first_failure.get_or_insert((src, len, cause));
                }
            }
        }
        if let Some((src, len, cause)) = first_failure {
            return Err(if producers.is_empty() {
                cause
            } else {
                Fallback::OtherLearnedFill.competing(
                    src,
                    len,
                    || producer_kind(src, len, "unknown"),
                    Some(cause),
                )
            });
        }

        if let Some((_, at, len, kind)) = blocking_step(&line.written, runs, false, &|at, len| {
            seen.contains(&(at, len))
        }) {
            return Err(Fallback::OtherBlockedRead.competing(
                at,
                len,
                || producer_kind(at, len, kind),
                None,
            ));
        }
        if let Some((at, len)) = card_steps::copied_read_span(&card_steps::copies(&line), runs) {
            return Err(Fallback::CopiedRead.competing(at, len, || "card_copy", None));
        }
        drop(line);

        let sources: HashMap<_, _> = blocked
            .into_iter()
            .enumerate()
            .map(|(i, span)| (span, i))
            .collect();
        let mut by_start: Vec<_> = producers.iter().map(|producer| &producer.0).collect();
        by_start.sort_unstable_by_key(|mirror| mirror.site.start);
        let mut fills = Vec::new();
        let mut slots = HashMap::new();
        let mut destinations = Vec::new();
        for list in runs {
            for (i, step) in list.deferred().copies.iter().enumerate() {
                if let Step::Fill(dst, at, len, to) = step {
                    let source = sources.get(&(*at, *len)).copied();
                    if let Some(card_steps::FillTo::Slot(heap, slot)) = to {
                        let key = (*heap, *slot);
                        let staged = source.is_some();
                        if slots
                            .insert(key, staged)
                            .is_some_and(|previous| previous || staged)
                        {
                            return Err(Fallback::Destination);
                        }
                        if let Some(source) = source {
                            fills.push(Fill {
                                list: std::ptr::from_ref(*list) as usize,
                                step: i,
                                dst: *dst,
                                slot: key,
                                source,
                            });
                        }
                    } else if source.is_some() {
                        return Err(Fallback::Destination);
                    }
                    if *len != 0 {
                        destinations.push((*dst, dst.saturating_add(*len), source.is_some()));
                    }
                }
                if let Some((reason, at, len, kind)) = interfering_step(&by_start, step) {
                    return Err(reason.competing(at, len, || kind, None));
                }
            }
        }
        // The late fallback refills skipped destinations after preparation.
        // A staged upload may share neither its slot nor its bytes with another fill.
        if !disjoint_destinations(&mut destinations) {
            return Err(Fallback::Destination);
        }
        let mut staging = 0;
        let sources = producers
            .into_iter()
            .map(|producer| {
                let source = Source { staging, producer };
                staging += staging_stride(source.producer.0.site.len);
                source
            })
            .collect();
        let candidate = Self { sources, fills };
        candidate.check()?;
        Ok(Some(candidate))
    }

    pub(super) fn reads(
        &self,
        capacity: u64,
    ) -> Result<Vec<(&ID3D12Resource, u64, u64, u64)>, Fallback> {
        self.sources
            .iter()
            .map(|source| {
                let mirror = &source.producer.0;
                let at = source.staging;
                let offset = mirror.shadow.offset(mirror.site.start as u64);
                let buffer = &mirror.shadow.buffer;
                let len = mirror.site.len as u64;
                if at + staging_stride(mirror.site.len) > capacity {
                    return Err(Fallback::Allocation);
                }
                // SAFETY: a descriptor query on a live buffer.
                if offset
                    .checked_add(len)
                    .is_none_or(|end| end > unsafe { buffer.GetDesc().Width })
                {
                    return Err(Fallback::Source);
                }
                Ok((buffer, offset, at, len))
            })
            .collect()
    }

    pub(super) fn check(&self) -> Result<(), Fallback> {
        let mut bytes = Vec::new();
        for (i, source) in self.sources.iter().enumerate() {
            let mirror = &source.producer.0;
            let site = mirror.site;
            bytes.resize(site.len, 0);
            let checked = if fill_trace::registered(site.start, site.len) != Some(site) {
                Err(Fallback::Registration)
            } else if !super::read_into(site.start as *const u8, &mut bytes) {
                Err(Fallback::Source)
            } else if bytes != mirror.bytes || fill_trace::stage_cpu_written(site) {
                Err(Fallback::CpuStore)
            } else {
                Ok(())
            };
            checked.map_err(|cause| {
                if i == 0 {
                    cause
                } else {
                    Fallback::OtherLearnedFill.competing(
                        site.start,
                        site.len,
                        || "ordered_copy",
                        Some(cause),
                    )
                }
            })?;
        }
        Ok(())
    }
}

fn interfering_step(
    mirrors: &[&Mirror],
    step: &Step,
) -> Option<(Fallback, usize, usize, &'static str)> {
    let (reason, at, len, kind) = match *step {
        Step::Fill(_, at, len, _) => (Fallback::DeferredFill, at, len, "fill"),
        Step::Refresh(_, at, len) => (Fallback::DeferredRefresh, at, len, "refresh"),
        Step::Copy(dst, _, len) => (Fallback::DeferredCopy, dst, len, "cpu_copy"),
        Step::GpuWrite(_, at, len, ordered) => (
            Fallback::DeferredGpuWrite,
            at,
            len,
            if ordered { "ordered_copy" } else { "gpu_write" },
        ),
        Step::Placed(ref p) => (Fallback::DeferredPlaced, p.dst, p.len, "placed_copy"),
        Step::Host(_, (from, to)) => (
            Fallback::DeferredHost,
            from,
            to.saturating_sub(from),
            "host",
        ),
        _ => return None,
    };
    if len == 0 {
        return None;
    }
    let earliest = at.saturating_sub(MAX_FILL - 1);
    let first = mirrors.partition_point(|mirror| mirror.site.start < earliest);
    mirrors[first..]
        .iter()
        .take_while(|mirror| mirror.site.start < at.saturating_add(len))
        .any(|mirror| {
            let site = mirror.site;
            site.overlaps(at, len)
                && match step {
                    Step::Fill(..) => (at, len) != (site.start, site.len),
                    Step::Refresh(other, ..) => !Arc::ptr_eq(other, &mirror.shadow),
                    _ => true,
                }
        })
        .then_some((reason, at, len, kind))
}

fn disjoint_destinations(destinations: &mut [(usize, usize, bool)]) -> bool {
    destinations.sort_unstable();
    let (mut end, mut staged_end) = (0, 0);
    for &(from, to, staged) in destinations.iter() {
        if from < staged_end || (staged && from < end) {
            return false;
        }
        if staged {
            staged_end = to;
        }
        end = end.max(to);
    }
    true
}

struct Reference {
    site: StageSite,
    offset: usize,
    dst: usize,
    bytes: Option<Vec<u8>>,
}

pub(super) struct Comparison {
    submit: u64,
    len: usize,
    fills: Vec<Reference>,
}

impl Comparison {
    pub(super) fn new(candidate: &Candidate, len: u64) -> Self {
        Self {
            submit: super::STARTED.load(Relaxed) + 1,
            len: len as usize,
            fills: candidate
                .fills()
                .iter()
                .map(|fill| Reference {
                    site: candidate.site(fill.source),
                    offset: candidate.offset(fill.source) as usize,
                    dst: fill.dst,
                    bytes: None,
                })
                .collect(),
        }
    }

    pub(super) fn capture(&mut self) {
        for fill in &mut self.fills {
            let mut bytes = vec![0; fill.site.len];
            fill.bytes = super::read_into(fill.dst as *const u8, &mut bytes).then_some(bytes);
        }
    }

    /// The normal flight fence covers the staging prelude and the readback.
    pub(super) fn landed(self, back: &ID3D12Resource) {
        let mut ptr = std::ptr::null_mut();
        let range = D3D12_RANGE {
            Begin: 0,
            End: self.len,
        };
        // SAFETY: the relay only lands a flight after its fence completed.
        if unsafe { back.Map(0, Some(&range), Some(&mut ptr)) }.is_err() || ptr.is_null() {
            tracing::warn!(submit = self.submit, "FILLSTAGE readback unavailable");
            VERIFY_FAILED.fetch_add(self.fills.len() as u64, Relaxed);
            return;
        }
        // SAFETY: this range was copied to the mapped readback.
        let staged = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), self.len) };
        for fill in self.fills {
            let Some(reference) = fill.bytes else {
                VERIFY_FAILED.fetch_add(1, Relaxed);
                tracing::warn!(
                    submit = self.submit,
                    dst = fill.dst,
                    "FILLSTAGE normal fill reference unavailable"
                );
                continue;
            };
            let different = differing_bytes(staged, fill.offset, &reference);
            if different != 0 {
                MISMATCHED.fetch_add(1, Relaxed);
                fill_trace::reject_stage(fill.site);
                tracing::warn!(
                    submit = self.submit,
                    generation = fill.site.generation,
                    src = fill.site.start,
                    dst = fill.dst,
                    different,
                    "FILLSTAGE mismatch"
                );
            }
            COMPARED.fetch_add(1, Relaxed);
        }
        // SAFETY: this mapping was opened above and we did not write to it.
        unsafe { back.Unmap(0, Some(&D3D12_RANGE::default())) };
    }
}

fn differing_bytes(staged: &[u8], offset: usize, reference: &[u8]) -> usize {
    staged[offset..offset + reference.len()]
        .iter()
        .zip(reference)
        .filter(|(a, b)| a != b)
        .count()
}

static WAIT_NS: AtomicU64 = AtomicU64::new(0);
static STAGED: AtomicU64 = AtomicU64::new(0);
static COMPARED: AtomicU64 = AtomicU64::new(0);
static MISMATCHED: AtomicU64 = AtomicU64::new(0);
static VERIFY_FAILED: AtomicU64 = AtomicU64::new(0);
static FALLBACKS: [AtomicU64; Fallback::NAMES.len()] =
    [const { AtomicU64::new(0) }; Fallback::NAMES.len()];

pub(super) fn record_wait(waited: Option<std::time::Duration>) {
    if let Some(waited) = waited {
        WAIT_NS.fetch_add(waited.as_nanos() as u64, Relaxed);
    }
}

pub(super) fn staged(fills: usize) {
    STAGED.fetch_add(fills as u64, Relaxed);
}

pub(super) fn fallback(reason: Fallback) {
    FALLBACKS[reason as usize].fetch_add(1, Relaxed);
}

pub(crate) fn live_fields(frames: usize) -> String {
    if !on() {
        return String::new();
    }
    let staged = STAGED.swap(0, Relaxed) as f64 / frames.max(1) as f64;
    let wait_ms = WAIT_NS.swap(0, Relaxed) as f64 / 1e6 / frames.max(1) as f64;
    let compared = COMPARED.swap(0, Relaxed);
    let mismatched = MISMATCHED.swap(0, Relaxed);
    let failed = VERIFY_FAILED.swap(0, Relaxed);
    let mut fields = format!(
        " fill_staged_per_frame={staged:.2} fill_stage_lane_wait_ms_per_frame={wait_ms:.3} fill_stage_compared={compared} fill_stage_mismatched={mismatched} fill_stage_verify_failed={failed}"
    );
    for (reason, count) in Fallback::NAMES.into_iter().zip(&FALLBACKS) {
        let _ = write!(
            fields,
            " fill_stage_fallback_{reason}={}",
            count.swap(0, Relaxed)
        );
    }
    fields
}

#[cfg(test)]
mod fill_stage_tests {
    use super::*;
    use fill_trace::SIZE;

    #[test]
    fn indexed_producer_writes_match_the_scan() {
        let shadow = std::ptr::without_provenance::<Shadow>(1);
        let other = std::ptr::without_provenance::<Shadow>(2);
        let site = StageSite {
            start: 128,
            len: 128,
            generation: 7,
        };
        let mut random = 17u64;
        let mut next = || {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            random as usize
        };
        for tick in 0..2_000 {
            let mut spans = vec![
                (site.start, site.len, Some((shadow, ProducerWrites::GPU))),
                (site.start, site.len, Some((shadow, ProducerWrites::PLACED))),
            ];
            if tick % 4 == 0 {
                spans.swap_remove(next() % 2);
            }
            for _ in 0..next() % 7 {
                let at = [0, 127, 128, 129, 255, 256, usize::MAX - 1][next() % 7];
                let len = [0, 1, 128, usize::MAX][next() % 4];
                let kind = [
                    None,
                    Some((shadow, ProducerWrites::GPU)),
                    Some((other, ProducerWrites::PLACED)),
                ][next() % 3];
                spans.push((at, len, kind));
            }
            let (mut gpu, mut placed) = (0, 0);
            let valid = spans.iter().all(|&(at, len, source)| {
                if !site.overlaps(at, len) {
                    return true;
                }
                if (at, len) != (site.start, site.len) {
                    return false;
                }
                match source {
                    Some((s, ProducerWrites::GPU)) if s == shadow => gpu += 1,
                    Some((s, ProducerWrites::PLACED)) if s == shadow => placed += 1,
                    _ => return false,
                }
                true
            });
            let mut writes = ProducerWrites::default();
            for (at, len, kind) in spans {
                writes.push(
                    &[(site.start, site.start + site.len), (300, 500)],
                    at,
                    len,
                    kind,
                );
            }
            writes.sort();
            assert_eq!(
                writes.certifies(site, shadow),
                valid && gpu == 1 && placed == 1,
                "tick {tick}"
            );
        }
    }

    #[test]
    fn unproven_queued_or_landing_writer_blocks_the_stage() {
        let site = StageSite {
            start: 4096,
            len: SIZE,
            generation: 7,
        };
        let touching = card_steps::Writer::test_writer(10, 0, site.start);
        let unknown = card_steps::Writer::test_writer(
            11,
            site.start + site.len - 1,
            site.start + site.len + 1,
        );
        assert!(matches!(latest(site, [&touching].into_iter()), Ok(None)));
        assert!(matches!(
            latest(site, [&touching, &unknown].into_iter()),
            Err(Fallback::Producer)
        ));
    }

    #[test]
    fn source_extent_includes_first_and_last_byte() {
        let site = StageSite {
            start: 4096,
            len: SIZE,
            generation: 2,
        };
        assert!(site.overlaps(site.start - 1, 2));
        assert!(site.overlaps(site.start + site.len - 1, 1));
        assert!(!site.overlaps(site.start - 1, 1));
        assert!(!site.overlaps(site.start + site.len, 1));
        assert!(!site.overlaps(site.start + 1, 0));
    }

    #[test]
    fn verify_reads_each_sources_own_aligned_bytes() {
        let second_size = 832;
        let second = staging_stride(SIZE) as usize;
        assert!(second >= SIZE);
        assert_eq!(second % ALIGN as usize, 0);
        let mut staged = vec![0; second + second_size];
        staged[..SIZE].fill(0x12);
        staged[second..].fill(0x34);
        assert_eq!(differing_bytes(&staged, 0, &[0x12; SIZE]), 0);
        assert_eq!(differing_bytes(&staged, second, &[0x34; 832]), 0);
        staged[second + second_size - 1] = 0;
        assert_eq!(differing_bytes(&staged, second, &[0x34; 832]), 1);
        assert_eq!(differing_bytes(&staged, 0, &[0x12; SIZE]), 0);
    }

    #[test]
    fn late_fallback_can_refill_only_private_upload_ranges() {
        assert!(disjoint_destinations(&mut [
            (40, 64, true),
            (1, 40, false),
            (15, 16, false)
        ]));
        assert!(!disjoint_destinations(&mut [
            (20, 60, true),
            (1, 40, false),
            (15, 16, false)
        ]));
        assert!(!disjoint_destinations(&mut [
            (40, 64, true),
            (63, 80, true)
        ]));
    }
}
