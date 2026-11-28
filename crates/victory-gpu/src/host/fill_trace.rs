//! Compare-only tracing for the recurring learned upload fill.
use super::{Host, HostList, Line, Step, card_steps};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

pub(crate) const SIZE: usize = 544;
const DETAIL_FRAMES: u64 = 300;
const EVENTS_PER_FRAME: usize = 96;
const HISTORY: usize = 16;
const PROBES: usize = 8;
pub(super) type Bytes = [u8; SIZE];

#[inline]
pub(crate) fn on() -> bool {
    // VICTORY_FILL_TRACE=1 enables byte-level diagnostics. Off by default.
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_FILL_TRACE").is_some_and(|value| value == "1"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Site {
    pub(super) start: usize,
    pub(super) generation: u64,
}

impl Site {
    fn intersection(self, start: usize, len: usize) -> Option<(usize, usize)> {
        let lo = self.start.max(start);
        let hi = (self.start + SIZE).min(start.saturating_add(len));
        (lo < hi).then_some((lo, hi))
    }

    pub(super) fn sample(self) -> Option<Bytes> {
        let mut bytes = [0; SIZE];
        super::read_into(self.start as *const u8, &mut bytes).then_some(bytes)
    }
}

/// The whole registered buffer covered by a staged descriptor fill.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct StageSite {
    pub(super) start: usize,
    pub(super) len: usize,
    pub(super) generation: u64,
}

impl StageSite {
    pub(super) fn overlaps(self, at: usize, len: usize) -> bool {
        len != 0 && at < self.start + self.len && self.start < at.saturating_add(len)
    }
}

struct Resource {
    start: usize,
    len: usize,
    generation: u64,
    buffer: bool,
    creation: String,
}

struct Xmem {
    len: usize,
    protect: u32,
    kind: u32,
    flags: u64,
}

#[derive(Default)]
struct Sites {
    resources: HashMap<usize, Resource>,
    allocations: BTreeMap<usize, Xmem>,
    exact: BTreeMap<usize, Vec<u64>>,
    previous: HashMap<Site, u64>,
    cpu_written: std::collections::HashSet<u64>,
    stage_buffers: BTreeMap<usize, Vec<StageSite>>,
    stage_first_submit: HashMap<StageSite, u64>,
    focused: Option<Site>,
    next: u64,
}

impl Sites {
    fn learn_stage(&mut self, site: StageSite, submit: u64) -> bool {
        *self.stage_first_submit.entry(site).or_insert(submit) != submit
    }

    fn unique_stage_buffer(&self, start: usize, len: usize) -> Option<StageSite> {
        let site = self
            .stage_buffers
            .get(&start)?
            .iter()
            .find(|site| site.len == len)?;
        (!self
            .resources
            .values()
            .any(|r| r.generation != site.generation && site.overlaps(r.start, r.len)))
        .then_some(*site)
    }

    fn insert(&mut self, id: usize, start: usize, len: usize, buffer: bool, creation: String) {
        self.next += 1;
        let generation = self.next;
        self.resources.insert(
            id,
            Resource {
                start,
                len,
                generation,
                buffer,
                creation,
            },
        );
        if buffer && len == SIZE && start.checked_add(SIZE).is_some() {
            self.exact.entry(start).or_default().push(generation);
        }
    }

    fn insert_stage_buffer(&mut self, start: usize, len: usize) {
        self.stage_buffers
            .entry(start)
            .or_default()
            .push(StageSite {
                start,
                len,
                generation: self.next,
            });
    }

    fn remove(&mut self, id: usize) {
        let Some(resource) = self.resources.remove(&id) else {
            return;
        };
        if !resource.buffer {
            return;
        }
        if let Some(sites) = self.stage_buffers.get_mut(&resource.start) {
            sites.retain(|site| site.generation != resource.generation);
            if sites.is_empty() {
                self.stage_buffers.remove(&resource.start);
            }
        }
        self.stage_first_submit.remove(&StageSite {
            start: resource.start,
            len: resource.len,
            generation: resource.generation,
        });
        self.cpu_written.remove(&resource.generation);
        if resource.len != SIZE {
            return;
        }
        if let Some(generations) = self.exact.get_mut(&resource.start) {
            generations.retain(|&generation| generation != resource.generation);
            if generations.is_empty() {
                self.exact.remove(&resource.start);
            }
        }
        let site = Site {
            start: resource.start,
            generation: resource.generation,
        };
        self.previous.remove(&site);
        if Some(site) == self.focused {
            self.focused = None;
        }
    }

    fn stage_written(&mut self, start: usize, len: usize) {
        let end = start.saturating_add(len);
        let min = start.saturating_sub(super::fill_stage::MAX_FILL - 1);
        for site in self
            .stage_buffers
            .range(min..end)
            .flat_map(|(_, sites)| sites)
        {
            if site.overlaps(start, len) {
                self.cpu_written.insert(site.generation);
            }
        }
    }

    fn observe(&mut self, start: usize, len: usize, submit: u64, blocked: bool) -> Option<Site> {
        if self.focused.is_some() || len != SIZE || !blocked {
            return None;
        }
        // Overlapping aliases are logged, but two exact registrations make
        // the fill's resource generation ambiguous.
        let &[generation] = self.exact.get(&start)?.as_slice() else {
            return None;
        };
        let site = Site { start, generation };
        if self
            .previous
            .insert(site, submit)
            .is_some_and(|previous| previous != submit)
        {
            self.focused = Some(site);
            return Some(site);
        }
        None
    }

    fn intersecting(&self, start: usize, len: usize) -> impl Iterator<Item = Site> + '_ {
        let end = start.saturating_add(len);
        self.exact
            .range(start.saturating_sub(SIZE - 1)..end)
            .flat_map(|(&start, generations)| {
                generations
                    .iter()
                    .map(move |&generation| Site { start, generation })
            })
    }
}

#[derive(Default)]
struct Budget {
    first: Option<u64>,
    frame: u64,
    used: usize,
    dropped: u64,
    next_summary: Option<Instant>,
}

impl Budget {
    fn detail(&mut self, frame: u64) -> bool {
        self.allow(frame, EVENTS_PER_FRAME)
    }

    fn allow(&mut self, frame: u64, limit: usize) -> bool {
        if self
            .first
            .is_none_or(|first| frame.saturating_sub(first) >= DETAIL_FRAMES)
        {
            return false;
        }
        if self.frame != frame {
            self.frame = frame;
            self.used = 0;
        }
        if self.used >= limit {
            self.dropped += 1;
            return false;
        }
        self.used += 1;
        true
    }

    fn summary(&mut self, now: Instant) -> bool {
        if self.next_summary.is_some_and(|next| now < next) {
            return false;
        }
        self.next_summary = Some(now + Duration::from_secs(5));
        true
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ListId {
    pub(crate) queue: usize,
    pub(crate) list: usize,
    pub(crate) title_submit: u64,
}

#[derive(Clone)]
pub(super) struct Declaration {
    site: Site,
    start: usize,
    end: usize,
    kind: &'static str,
    source: usize,
    shader: Arc<str>,
}

#[derive(Clone, Copy)]
struct Publication {
    site: Site,
    kind: &'static str,
    fence: usize,
    value: u64,
    bytes: Bytes,
}

#[derive(Default)]
struct Counts {
    blocked: u64,
    fills: u64,
    producer_unknown: u64,
    cpu_compared: u64,
    cpu_mismatch: u64,
    cpu_missing: u64,
    gpu_compared: u64,
    gpu_mismatch: u64,
    gpu_unknown: u64,
    gpu_no_flight: u64,
    gpu_no_probe: u64,
    gpu_busy: u64,
    gpu_failed: u64,
    ordered_cpu_bytes: u64,
    cpu_store_bytes: u64,
    card_merge_bytes: u64,
    shared_merge_bytes: u64,
    explicit_back_bytes: u64,
    unattributed_bytes: u64,
}

#[derive(Default)]
struct State {
    sites: Sites,
    budget: Budget,
    counts: Counts,
    history: VecDeque<(u64, u64, ListId, Vec<Declaration>)>,
    probes: Vec<Probe>,
    staged: VecDeque<(Site, u64, u64, Result<Bytes, &'static str>)>,
    waiting: VecDeque<(Site, u64, u64, Bytes)>,
    publication: Option<Publication>,
    last_sample: Option<Bytes>,
    blocked: Option<(Site, u64, Producer)>,
    fence: Option<(usize, u64)>,
    last_title_write: Option<(Site, std::thread::ThreadId)>,
    polls: Vec<(usize, u64)>,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();
static SELECTED: AtomicUsize = AtomicUsize::new(0);
static STAGE_GENERATION: AtomicU64 = AtomicU64::new(0);
static STAGE_FAULTS: [AtomicU64; 4096] = [const { AtomicU64::new(0) }; 4096];

fn state() -> MutexGuard<'static, State> {
    STATE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn track_resources() -> bool {
    on() || super::fill_stage::on()
}

pub(super) fn registered(start: usize, len: usize) -> Option<StageSite> {
    state().sites.unique_stage_buffer(start, len)
}

pub(super) fn registered_size(start: usize, len: usize) -> Option<usize> {
    state()
        .sites
        .resources
        .values()
        .filter(|r| {
            r.start == start || (r.start < start.saturating_add(len) && start < r.start + r.len)
        })
        .min_by_key(|r| (r.start != start, r.len))
        .map(|r| r.len)
}

pub(super) fn learn_stage(site: StageSite, submit: u64) -> bool {
    state().sites.learn_stage(site, submit)
}

const STAGE_FAULT_PAGE_SHIFT: usize = 12;

fn stage_fault(page: usize) -> &'static AtomicU64 {
    &STAGE_FAULTS[page % STAGE_FAULTS.len()]
}

pub(super) fn stage_cpu_written(site: StageSite) -> bool {
    let state = state();
    let first = site.start >> STAGE_FAULT_PAGE_SHIFT;
    let last = (site.start + site.len - 1) >> STAGE_FAULT_PAGE_SHIFT;
    state.sites.cpu_written.contains(&site.generation)
        || (first..=last).any(|page| stage_fault(page).load(Relaxed) >= site.generation)
}

pub(super) fn reject_stage(site: StageSite) {
    let mut state = state();
    if state.sites.unique_stage_buffer(site.start, site.len) == Some(site) {
        state.sites.cpu_written.insert(site.generation);
    }
}

pub(crate) fn stage_cpu_store(start: usize, len: usize) {
    if !super::fill_stage::on() || len == 0 {
        return;
    }
    state().sites.stage_written(start, len);
}

pub(crate) fn stage_write_fault(at: usize) {
    if !super::fill_stage::on() {
        return;
    }
    if let Some(mut state) = STATE.get().and_then(|state| state.try_lock().ok()) {
        state.sites.stage_written(at, 1);
    } else {
        // The fault handler cannot wait on the registration lock. A bucket
        // collision can reject another live site, so it only reduces coverage.
        let generation = STAGE_GENERATION.load(std::sync::atomic::Ordering::Acquire);
        stage_fault(at >> STAGE_FAULT_PAGE_SHIFT).fetch_max(generation, Relaxed);
    }
}

thread_local! {
    static PIPELINE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) struct Pipeline(usize);

pub(crate) fn using_pipeline(pipeline: usize) -> Pipeline {
    Pipeline(PIPELINE.replace(pipeline))
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        PIPELINE.set(self.0);
    }
}

pub(super) fn pipeline() -> usize {
    PIPELINE.get()
}

fn present() -> u64 {
    crate::queue::presented()
}

pub(super) fn selected(src: usize) -> bool {
    let selected = SELECTED.load(Relaxed);
    selected != 0 && selected == src
}

fn log(budget: &mut Budget, args: std::fmt::Arguments<'_>) {
    let frame = present();
    if budget.detail(frame) {
        tracing::info!("FILLTRACE present={frame} {args}");
    }
}

pub fn xmem_allocated(at: usize, len: usize, protect: u32, kind: u32, flags: u64) {
    if track_resources() && len != 0 {
        state().sites.allocations.insert(
            at,
            Xmem {
                len,
                protect,
                kind,
                flags,
            },
        );
    }
}

pub(crate) fn xmem_freed(at: usize, len: usize) {
    let mut state = state();
    if super::fill_stage::on() {
        let extent = if len == 0 {
            state.sites.allocations.get(&at).map_or(1, |a| a.len)
        } else {
            len
        };
        state.sites.stage_written(at, extent);
    }
    if len == 0 {
        state.sites.allocations.remove(&at);
    } else {
        let end = at.saturating_add(len);
        state
            .sites
            .allocations
            .retain(|&base, allocation| base >= end || base.saturating_add(allocation.len) <= at);
    }
}

pub(crate) fn resource(id: usize, start: usize, len: usize, buffer: bool, creation: String) {
    if len == 0 || start.checked_add(len).is_none() {
        return;
    }
    let mut state = state();
    let stage_buffer = super::fill_stage::on() && buffer && len <= super::fill_stage::MAX_FILL;
    if stage_buffer {
        STAGE_GENERATION.store(state.sites.next + 1, std::sync::atomic::Ordering::Release);
    }
    state.sites.insert(id, start, len, buffer, creation);
    if stage_buffer {
        state.sites.insert_stage_buffer(start, len);
    }
    if super::fill_stage::on() && !on() {
        return;
    }
    if let Some(site) = state.sites.focused {
        resource_line(&mut state, site, id);
        if state
            .sites
            .exact
            .get(&site.start)
            .is_some_and(|g| g.len() > 1)
        {
            log(
                &mut state.budget,
                format_args!("release site={site:?} reason=ambiguous-exact-alias"),
            );
            state.sites.focused = None;
            state.sites.previous.remove(&site);
            SELECTED.store(0, Relaxed);
            state.publication = None;
            state.last_sample = None;
            state.last_title_write = None;
        }
    }
}

pub(crate) fn released(id: usize) {
    let mut state = state();
    if let Some(site) = state.sites.focused {
        if state
            .sites
            .resources
            .get(&id)
            .is_some_and(|r| r.generation == site.generation)
        {
            log(
                &mut state.budget,
                format_args!("release site={site:?} resource={id:#x}"),
            );
        }
    }
    state.sites.remove(id);
    if state.sites.focused.is_none() {
        SELECTED.store(0, Relaxed);
        state.publication = None;
        state.last_sample = None;
        state.last_title_write = None;
    }
}

fn xmem_line(state: &mut State, site: Site) {
    for (&base, a) in state.sites.allocations.range(..=site.start).rev() {
        if base.saturating_add(a.len) >= site.start + SIZE {
            log(
                &mut state.budget,
                format_args!(
                    "xmem site={site:?} base={base:#x} len={:#x} offset={:#x} protect={:#x} kind={:#x} flags={:#x}",
                    a.len,
                    site.start - base,
                    a.protect,
                    a.kind,
                    a.flags
                ),
            );
        }
    }
}

fn resource_line(state: &mut State, site: Site, id: usize) {
    let Some(r) = state.sites.resources.get(&id) else {
        return;
    };
    if let Some((lo, hi)) = site.intersection(r.start, r.len) {
        log(
            &mut state.budget,
            format_args!(
                "resource site={site:?} resource={id:#x} generation={} span={:#x}+{:#x} overlap={lo:#x}..{hi:#x} {}",
                r.generation, r.start, r.len, r.creation
            ),
        );
    }
}

pub(super) fn declarations(
    start: usize,
    len: usize,
    kind: &'static str,
    source: usize,
    pipeline: usize,
) -> Vec<Declaration> {
    if len == 0 {
        return Vec::new();
    }
    let sites: Vec<_> = state().sites.intersecting(start, len).collect();
    if sites.is_empty() {
        return Vec::new();
    }
    let shader: Arc<str> = crate::pipeline::host_pipeline(pipeline as crate::object::This)
        .map(|p| {
            p.stages
                .iter()
                .map(|s| s.shader.hash.to_string())
                .collect::<Vec<_>>()
                .join("+")
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "none".into())
        .into();
    sites
        .into_iter()
        .filter_map(|site| {
            let (start, end) = site.intersection(start, len)?;
            Some(Declaration {
                site,
                start,
                end,
                kind,
                source,
                shader: shader.clone(),
            })
        })
        .collect()
}

fn producer_lines(
    state: &mut State,
    site: Site,
    flight: u64,
    fence: u64,
    list: ListId,
    declarations: &[Declaration],
) {
    for d in declarations.iter().filter(|d| d.site == site) {
        state.counts.producer_unknown += u64::from(d.kind == "gpu-write-unknown");
        let frame = present();
        if state.budget.allow(frame, EVENTS_PER_FRAME / 2) {
            tracing::info!(
                "FILLTRACE present={frame} producer site={site:?} flight={flight} host_fence={fence} queue={:#x} list={:#x} title_submit={} kind={} intersection={:#x}..{:#x} source={:#x} shader={}",
                list.queue,
                list.list,
                list.title_submit,
                d.kind,
                d.start,
                d.end,
                d.source,
                d.shader
            );
        }
    }
}

pub(super) fn submitted(list: &HostList, flight: u64, fence: u64) {
    let deferred = list.deferred();
    let mut declarations = deferred.trace_declarations.clone();
    for step in &deferred.copies {
        let Step::GpuWrite(shadow, at, len, _) = step else {
            continue;
        };
        for unknown in self::declarations(*at, *len, "gpu-write-unknown", shadow.id() as usize, 0) {
            if !declarations.iter().any(|known| {
                known.site == unknown.site
                    && known.start <= unknown.start
                    && known.end >= unknown.end
                    && matches!(
                        known.kind,
                        "root-uav" | "table-uav" | "raw-write" | "ordered-copy"
                    )
            }) {
                declarations.push(unknown);
            }
        }
    }
    for (back, at, [row, rows, pitch]) in &deferred.backs {
        // Restrict the trace to rows that can intersect a registered slice.
        let extent = rows
            .saturating_sub(1)
            .saturating_mul(*pitch)
            .saturating_add(*row);
        let state = state();
        let sites: Vec<_> = state.sites.intersecting(*at, extent).collect();
        drop(state);
        for site in sites {
            let first = site
                .start
                .saturating_sub(at.saturating_add(row.saturating_sub(1)))
                / (*pitch).max(1);
            for i in first..*rows {
                let start = at.saturating_add(i.saturating_mul(*pitch));
                if start >= site.start + SIZE {
                    break;
                }
                if let Some((start, end)) = site.intersection(start, *row) {
                    declarations.push(Declaration {
                        site,
                        start,
                        end,
                        kind: "explicit-texture-back",
                        source: back.as_raw() as usize,
                        shader: "none".into(),
                    });
                }
            }
        }
    }
    for back in &deferred.texture_backs {
        let (start, end) = back.range();
        declarations.extend(self::declarations(start, end - start, "texture-back", 0, 0));
    }
    if declarations.is_empty() {
        return;
    }
    let list = deferred.trace_list;
    let mut state = state();
    if let Some(site) = state.sites.focused {
        producer_lines(&mut state, site, flight, fence, list, &declarations);
    } else {
        if state
            .history
            .back()
            .is_some_and(|entry| entry.0 + HISTORY as u64 <= flight)
        {
            state
                .history
                .retain(|entry| entry.0 + HISTORY as u64 > flight);
        }
        // Bound the retained recording history independently of list count.
        if state.history.len() == 128 {
            state.history.pop_front();
        }
        state.history.push_back((flight, fence, list, declarations));
    }
}

pub(super) fn blocked(runs: &[&HostList], submit: u64) {
    let fills = card_steps::learned_fills(runs);
    if !fills.iter().any(|&(_, _, len)| len == SIZE) {
        return;
    }
    let line = super::line();
    let writers = card_steps::writers(&line.line);
    let blocked: Vec<_> = fills
        .into_iter()
        .filter_map(|(dst, src, len)| {
            (len == SIZE && super::read_blocked(&line.written, src, len))
                .then(|| (dst, src, len, pending_producer(&line, &writers, src)))
        })
        .collect();
    drop(line);
    let mut state = state();
    for (dst, src, len, producer) in blocked {
        if let Some(site) = state.sites.observe(src, len, submit, true) {
            SELECTED.store(src, Relaxed);
            state.budget.first.get_or_insert_with(present);
            log(
                &mut state.budget,
                format_args!("discover site={site:?} bytes={SIZE} submit={submit}"),
            );
            xmem_line(&mut state, site);
            let ids: Vec<_> = state.sites.resources.keys().copied().collect();
            for id in ids {
                resource_line(&mut state, site, id);
            }
            for (flight, fence, list, declarations) in std::mem::take(&mut state.history) {
                producer_lines(&mut state, site, flight, fence, list, &declarations);
            }
        }
        let Some(site) = state.sites.focused.filter(|s| s.start == src) else {
            continue;
        };
        if state.blocked != Some((site, submit, producer)) {
            state.counts.blocked += 1;
            state.blocked = Some((site, submit, producer));
            log(
                &mut state.budget,
                format_args!(
                    "block site={site:?} submit={submit} dst={dst:#x} producer={producer:?}"
                ),
            );
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Producer {
    flight: u64,
    shadow: Result<u64, &'static str>,
}

fn pending_producer(line: &Line, queued: &[card_steps::Writer], src: usize) -> Producer {
    let end = src + SIZE;
    let writers: Vec<_> = line
        .landing
        .iter()
        .chain(queued)
        .filter(|w| w.overlaps(src, end))
        .cloned()
        .collect();
    let flight = writers.iter().map(|w| w.flight).max().unwrap_or_default();
    let shadow = if writers.is_empty() {
        Err("no-ordered-writer")
    } else {
        card_steps::holder(&writers, src, end).map(|shadow| shadow.id())
    };
    Producer { flight, shadow }
}

fn focused(start: usize, len: usize) -> Option<Site> {
    let at = SELECTED.load(Relaxed);
    if at == 0 || start >= at + SIZE || start.saturating_add(len) <= at {
        return None;
    }
    state()
        .sites
        .focused
        .filter(|site| site.intersection(start, len).is_some())
}

fn changed(before: &Bytes, after: &Bytes) -> u64 {
    before.iter().zip(after).filter(|(a, b)| a != b).count() as u64
}

fn hex(bytes: &Bytes) -> String {
    use std::fmt::Write;
    let mut result = String::with_capacity(2 * SIZE);
    for byte in bytes {
        let _ = write!(result, "{byte:02x}");
    }
    result
}

pub(crate) struct Change {
    site: Site,
    before: Bytes,
    included: [bool; SIZE],
}

pub(crate) fn before(start: usize, len: usize) -> Option<Change> {
    let site = focused(start, len)?;
    let (from, to) = site.intersection(start, len)?;
    let mut included = [false; SIZE];
    included[from - site.start..to - site.start].fill(true);
    Some(Change {
        site,
        before: site.sample()?,
        included,
    })
}

pub(super) fn before_ranges(ranges: impl IntoIterator<Item = (usize, usize)>) -> Option<Change> {
    if SELECTED.load(Relaxed) == 0 {
        return None;
    }
    let site = state().sites.focused?;
    let mut included = [false; SIZE];
    for (from, to) in ranges {
        if let Some((lo, hi)) = site.intersection(from, to.saturating_sub(from)) {
            included[lo - site.start..hi - site.start].fill(true);
        }
    }
    included
        .iter()
        .any(|&bit| bit)
        .then(|| {
            Some(Change {
                site,
                before: site.sample()?,
                included,
            })
        })
        .flatten()
}

fn gap(state: &mut State, site: Site, now: &Bytes) {
    if let Some(last) = &state.last_sample {
        let count = changed(last, now);
        state.counts.unattributed_bytes += count;
        if count != 0 {
            log(
                &mut state.budget,
                format_args!("delta site={site:?} kind=unattributed changed={count}"),
            );
        }
    }
}

#[inline]
pub(crate) fn after(sample: Option<Change>, kind: &'static str, flight: u64, context: usize) {
    if let Some(sample) = sample {
        record_change(sample, kind, flight, context);
    }
}

fn record_change(sample: Change, kind: &'static str, flight: u64, context: usize) {
    let Change {
        site,
        before,
        included,
    } = sample;
    let Some(after) = site.sample() else { return };
    let mut state = state();
    if state.sites.focused != Some(site) {
        return;
    }
    gap(&mut state, site, &before);
    let count = before
        .iter()
        .zip(&after)
        .zip(included)
        .filter(|((a, b), include)| *include && a != b)
        .count() as u64;
    state.counts.unattributed_bytes += changed(&before, &after) - count;
    state.last_sample = Some(after);
    if kind == "cpu-store" {
        state.last_title_write = Some((site, std::thread::current().id()));
    }
    match kind {
        "cpu-store" => state.counts.cpu_store_bytes += count,
        "ordered-cpu-store" | "cpu-buffer-copy" | "placed-cpu-mirror" => {
            state.counts.ordered_cpu_bytes += count
        }
        "relay-card-merge" => state.counts.card_merge_bytes += count,
        "relay-shared-merge" => state.counts.shared_merge_bytes += count,
        _ => state.counts.explicit_back_bytes += count,
    }
    let frame = present();
    if state.budget.detail(frame) {
        let bytes_covered = included.iter().filter(|&&bit| bit).count();
        let tid = std::thread::current().id();
        let fence = state.fence;
        tracing::info!(
            "FILLTRACE present={frame} delta site={site:?} kind={kind} flight={flight} context={context:#x} tid={tid:?} last_fence={fence:?} covered={bytes_covered} changed={count} before={} after={}",
            hex(&before),
            hex(&after)
        );
    }
}

pub(crate) fn access(kind: &'static str, start: usize, len: usize, ip: usize) {
    let at = SELECTED.load(Relaxed);
    if at == 0 || start >= at + SIZE || start.saturating_add(len) <= at {
        return;
    }
    // The existing protection-fault handler calls this too. It must never
    // block on a diagnostic lock or read the faulting memory.
    let Some(mut state) = STATE.get().and_then(|state| state.try_lock().ok()) else {
        return;
    };
    let Some(site) = state.sites.focused else {
        return;
    };
    let Some((from, to)) = site.intersection(start, len) else {
        return;
    };
    let fence = state.fence;
    let tid = std::thread::current().id();
    if kind == "cpu-write-fault" {
        state.last_title_write = Some((site, tid));
    }
    log(
        &mut state.budget,
        format_args!(
            "access site={site:?} kind={kind} tid={tid:?} ip={ip:#x} intersection={from:#x}..{to:#x} last_fence={fence:?}"
        ),
    );
}

pub(crate) fn fence(kind: &'static str, id: usize, value: u64) {
    if SELECTED.load(Relaxed) == 0 {
        return;
    }
    let mut state = state();
    let Some(site) = state.sites.focused else {
        return;
    };
    if kind == "publish" {
        state.fence = Some((id, value));
    }
    if kind == "poll" {
        if state.polls.contains(&(id, value)) {
            return;
        }
        if state.polls.len() == HISTORY {
            state.polls.remove(0);
        }
        state.polls.push((id, value));
    }
    let tid = std::thread::current().id();
    log(
        &mut state.budget,
        format_args!("fence site={site:?} kind={kind} tid={tid:?} fence={id:#x} value={value}"),
    );
}

pub(crate) fn unmap(start: usize, len: usize, resource: usize) {
    if focused(start, len).is_some() {
        access("unmap-written-range", start, len, 0);
        publish_cpu("unmap", resource, 0);
    }
}

pub(crate) fn cpu_publication(fence: usize, value: u64) {
    publish_cpu("title-cpu-signal", fence, value);
}

fn publish_cpu(kind: &'static str, fence: usize, value: u64) {
    if SELECTED.load(Relaxed) == 0 {
        return;
    }
    let tid = std::thread::current().id();
    let site = {
        let mut state = state();
        let Some(site) = state.sites.focused else {
            return;
        };
        if kind == "title-cpu-signal" {
            if state.last_title_write != Some((site, tid)) {
                return;
            }
            state.last_title_write = None;
        }
        site
    };
    let Some(bytes) = site.sample() else { return };
    let mut state = state();
    if state.sites.focused == Some(site) {
        state.publication = Some(Publication {
            site,
            kind,
            fence,
            value,
            bytes,
        });
        log(
            &mut state.budget,
            format_args!(
                "cpu-publication site={site:?} kind={kind} tid={tid:?} object={fence:#x} value={value}"
            ),
        );
        gap(&mut state, site, &bytes);
        state.last_sample = Some(bytes);
    }
}

pub(super) fn fill(dst: usize, src: usize, len: usize, list: ListId, step: usize) {
    if len != SIZE || !selected(src) {
        return;
    }
    let submit = super::STARTED.load(Relaxed);
    let Some(site) = state().sites.focused.filter(|site| site.start == src) else {
        return;
    };
    let mut bytes = [0; SIZE];
    if !super::read_into(dst as *const u8, &mut bytes) {
        return;
    }
    let mut state = state();
    if state.sites.focused != Some(site) {
        return;
    }
    collect(&mut state);
    state.counts.fills += 1;
    gap(&mut state, site, &bytes);
    state.last_sample = Some(bytes);
    let frame = present();
    if state.budget.detail(frame) {
        tracing::info!(
            "FILLTRACE present={frame} fill site={site:?} submit={submit} queue={:#x} list={:#x} title_submit={} step={step} dst={dst:#x} bytes={}",
            list.queue,
            list.list,
            list.title_submit,
            hex(&bytes)
        );
    }
    if let Some(publication) = state.publication.take().filter(|p| p.site == site) {
        let diff = changed(&publication.bytes, &bytes);
        state.counts.cpu_compared += 1;
        state.counts.cpu_mismatch += u64::from(diff != 0);
        log(
            &mut state.budget,
            format_args!(
                "eligibility source=cpu site={site:?} submit={submit} kind={} object={:#x} value={} different={diff}",
                publication.kind, publication.fence, publication.value
            ),
        );
    } else {
        state.counts.cpu_missing += 1;
    }
    let Some((_, _, producer)) = state
        .blocked
        .filter(|&entry| entry.0 == site && entry.1 == submit)
    else {
        state.counts.gpu_no_flight += 1;
        return;
    };
    let Producer { flight, shadow } = producer;
    let Ok(shadow) = shadow else {
        state.counts.gpu_unknown += 1;
        log(
            &mut state.budget,
            format_args!(
                "eligibility source=gpu site={site:?} flight={flight} fallback={shadow:?}"
            ),
        );
        return;
    };
    if let Some((_, _, _, result)) = state
        .staged
        .iter()
        .find(|entry| entry.0 == site && entry.1 == flight && entry.2 == shadow)
        .copied()
    {
        gpu_result(&mut state, site, flight, result, &bytes);
    } else if state
        .probes
        .iter()
        .any(|probe| probe.site == site && probe.flight == flight && probe.source.id() == shadow)
    {
        if state.waiting.len() == HISTORY {
            state.waiting.pop_front();
            state.counts.gpu_busy += 1;
        }
        state.waiting.push_back((site, flight, shadow, bytes));
    } else {
        state.counts.gpu_no_probe += 1;
    }
}

struct Probe {
    site: Site,
    flight: u64,
    fence: ID3D12Fence,
    buffer: ID3D12Resource,
    _commands: super::Prelude,
    source: Arc<crate::shadow::Shadow>,
}

fn gpu_result(
    state: &mut State,
    site: Site,
    flight: u64,
    result: Result<Bytes, &'static str>,
    reference: &Bytes,
) {
    match result {
        Ok(bytes) => {
            let diff = changed(&bytes, reference);
            state.counts.gpu_compared += 1;
            state.counts.gpu_mismatch += u64::from(diff != 0);
            log(
                &mut state.budget,
                format_args!(
                    "eligibility source=gpu site={site:?} flight={flight} different={diff}"
                ),
            );
        }
        Err(reason) => {
            state.counts.gpu_failed += 1;
            log(
                &mut state.budget,
                format_args!(
                    "eligibility source=gpu site={site:?} flight={flight} fallback={reason}"
                ),
            );
        }
    }
}

fn collect(state: &mut State) {
    let mut i = 0;
    while i < state.probes.len() {
        let probe = &state.probes[i];
        // SAFETY: a query on this probe's own fence.
        let done = unsafe { probe.fence.GetCompletedValue() };
        if done == 0 {
            i += 1;
            continue;
        }
        let probe = state.probes.swap_remove(i);
        // SAFETY: the copy has finished and this readback allocation is private.
        let result = if done == u64::MAX {
            Err("device-removed")
        } else {
            unsafe {
                let mut mapped = std::ptr::null_mut();
                let range = D3D12_RANGE {
                    Begin: 0,
                    End: SIZE,
                };
                if probe.buffer.Map(0, Some(&range), Some(&mut mapped)).is_ok() && !mapped.is_null()
                {
                    let mut bytes = [0; SIZE];
                    std::ptr::copy_nonoverlapping(mapped.cast::<u8>(), bytes.as_mut_ptr(), SIZE);
                    probe.buffer.Unmap(0, Some(&D3D12_RANGE::default()));
                    Ok(bytes)
                } else {
                    Err("readback-map")
                }
            }
        };
        if state.staged.len() == HISTORY {
            state.staged.pop_front();
        }
        state
            .staged
            .push_back((probe.site, probe.flight, probe.source.id(), result));
        let mut i = 0;
        while i < state.waiting.len() {
            if state.waiting[i].0 == probe.site
                && state.waiting[i].1 == probe.flight
                && state.waiting[i].2 == probe.source.id()
            {
                if let Some((site, flight, _, reference)) = state.waiting.remove(i) {
                    gpu_result(state, site, flight, result, &reference);
                }
            } else {
                i += 1;
            }
        }
    }
}

/// A separate GPU readback follows this producer on the ordinary graphics
/// queue. The existing submission fence is signalled first. The submit and
/// relay lanes never wait for this readback.
pub(super) fn stage_gpu(host: &Host, flight: u64, back: &[super::Declared], runs: &[&HostList]) {
    if SELECTED.load(Relaxed) == 0 {
        return;
    }
    let Some(site) = state().sites.focused else {
        return;
    };
    let competing = runs.iter().any(|list| {
        let d = list.deferred();
        d.writes
            .iter()
            .any(|&(at, _, len)| site.intersection(at, len).is_some())
            || d.texture_backs.iter().any(|back| {
                let (start, end) = back.range();
                site.intersection(start, end - start).is_some()
            })
            || d.backs.iter().any(|&(_, at, [row, rows, pitch])| {
                site.intersection(
                    at,
                    rows.saturating_sub(1)
                        .saturating_mul(pitch)
                        .saturating_add(row),
                )
                .is_some()
            })
    });
    let mut state = state();
    if state.sites.focused != Some(site) {
        return;
    }
    collect(&mut state);
    let mut holders = back.iter().filter(|(_, ranges)| {
        ranges
            .iter()
            .any(|&(a, b)| site.intersection(a, b.saturating_sub(a)).is_some())
    });
    let Some((shadow, _)) = holders.next() else {
        return;
    };
    let (base, len) = shadow.span();
    if competing
        || holders.next().is_some()
        || shadow.in_place()
        || (site.start as u64) < base
        || (site.start + SIZE) as u64 > base + len
    {
        state.counts.gpu_unknown += 1;
        log(
            &mut state.budget,
            format_args!(
                "eligibility source=gpu site={site:?} flight={flight} fallback=ambiguous-backing"
            ),
        );
        return;
    }
    if state.probes.len() >= PROBES {
        state.counts.gpu_busy += 1;
        return;
    }
    let mut make = || {
        let buffer = host.read_back_buffer(SIZE as u64)?;
        let (allocator, commands) = host.make_prelude()?;
        // SAFETY: a fresh allocator, closed list and private readback
        // buffer. D3D12 buffers decay to common across Execute calls.
        unsafe {
            let fence: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).ok()?;
            commands.Reset(&allocator, None).ok()?;
            commands.CopyBufferRegion(
                &buffer,
                0,
                &shadow.buffer,
                site.start as u64 - base,
                SIZE as u64,
            );
            commands.Close().ok()?;
            let list = commands.cast::<ID3D12CommandList>().ok()?;
            host.queue.ExecuteCommandLists(&[Some(list)]);
            let probe = Probe {
                site,
                flight,
                fence,
                buffer,
                _commands: (allocator, commands),
                source: shadow.clone(),
            };
            if host.queue.Signal(&probe.fence, 1).is_err() {
                // The copy was already queued. Keep the objects alive even
                // if the fence couldn't be queued (typically device removal).
                state.counts.gpu_failed += 1;
            }
            Some(probe)
        }
    };
    if let Some(probe) = make() {
        state.probes.push(probe);
    } else {
        state.counts.gpu_failed += 1;
    }
}

pub(crate) fn tick() {
    let mut state = state();
    collect(&mut state);
    if state.budget.summary(Instant::now()) {
        let site = state.sites.focused;
        let n = &state.counts;
        tracing::info!(
            "FILLTRACE present={} summary site={site:?} blocked={} fills={} producer_unknown={} cpu_compared={} cpu_mismatch={} cpu_missing={} gpu_compared={} gpu_mismatch={} gpu_unknown={} gpu_no_flight={} gpu_no_probe={} gpu_busy={} gpu_failed={} gpu_pending={} ordered_cpu_bytes={} cpu_store_bytes={} card_merge_bytes={} shared_merge_bytes={} explicit_back_bytes={} unattributed_bytes={} detail_dropped={}",
            present(),
            n.blocked,
            n.fills,
            n.producer_unknown,
            n.cpu_compared,
            n.cpu_mismatch,
            n.cpu_missing,
            n.gpu_compared,
            n.gpu_mismatch,
            n.gpu_unknown,
            n.gpu_no_flight,
            n.gpu_no_probe,
            n.gpu_busy,
            n.gpu_failed,
            state.waiting.len(),
            n.ordered_cpu_bytes,
            n.cpu_store_bytes,
            n.card_merge_bytes,
            n.shared_merge_bytes,
            n.explicit_back_bytes,
            n.unattributed_bytes,
            state.budget.dropped
        );
    }
}

#[cfg(test)]
mod fill_trace_tests {
    use super::*;

    #[test]
    fn discovery_needs_an_exact_live_registration_and_distinct_blocked_submits() {
        let mut sites = Sites::default();
        let start = 0x10000;
        sites.insert(1, start, 6144, true, String::new());
        assert_eq!(sites.observe(start, SIZE, 1, true), None);
        sites.insert(2, start, SIZE, true, String::new());
        assert_eq!(sites.observe(start + 1, SIZE, 2, true), None);
        assert_eq!(sites.observe(start, SIZE, 2, false), None);
        assert_eq!(sites.observe(start, SIZE, 3, true), None);
        assert_eq!(sites.observe(start, SIZE, 3, true), None);
        sites.remove(2);
        sites.insert(2, start, SIZE, true, String::new());
        assert_eq!(sites.observe(start, SIZE, 4, true), None);
        assert_eq!(
            sites.observe(start, SIZE, 5, true),
            Some(Site {
                start,
                generation: 3
            })
        );
        assert_eq!(sites.intersecting(start + SIZE, 1).count(), 0);
        sites.remove(2);
        assert_eq!(sites.focused, None);
    }

    #[test]
    fn ambiguous_exact_alias_does_not_inherit_discovery() {
        let mut sites = Sites::default();
        sites.insert(1, 0x1000, SIZE, true, String::new());
        sites.insert(2, 0x1000, SIZE, true, String::new());
        assert_eq!(sites.observe(0x1000, SIZE, 1, true), None);
        assert_eq!(sites.observe(0x1000, SIZE, 2, true), None);
        sites.remove(2);
        assert_eq!(sites.observe(0x1000, SIZE, 3, true), None);
    }

    #[test]
    fn stage_registration_rejects_partial_aliases_and_reused_generations() {
        let mut sites = Sites::default();
        let start = 0x30000;
        sites.insert(1, start, SIZE, true, String::new());
        sites.insert_stage_buffer(start, SIZE);
        let original = sites.unique_stage_buffer(start, SIZE).unwrap();
        sites.cpu_written.insert(original.generation);
        sites.insert(2, start + SIZE - 1, 4, false, String::new());
        assert!(sites.unique_stage_buffer(start, SIZE).is_none());
        sites.remove(2);
        assert_eq!(sites.unique_stage_buffer(start, SIZE), Some(original));
        sites.remove(1);
        sites.insert(1, start, SIZE, true, String::new());
        sites.insert_stage_buffer(start, SIZE);
        let current = sites.unique_stage_buffer(start, SIZE).unwrap();
        assert_ne!(original.generation, current.generation);
        assert!(!sites.cpu_written.contains(&current.generation));
    }

    #[test]
    fn stage_learning_tracks_each_generation_across_submissions() {
        let mut sites = Sites::default();
        sites.insert(1, 4096, SIZE, true, String::new());
        sites.insert_stage_buffer(4096, SIZE);
        sites.insert(2, 8192, 832, true, String::new());
        sites.insert_stage_buffer(8192, 832);
        let a = sites.unique_stage_buffer(4096, SIZE).unwrap();
        let b = sites.unique_stage_buffer(8192, 832).unwrap();
        assert!(sites.unique_stage_buffer(8192, SIZE).is_none());
        sites.stage_written(8192 + 831, 1);
        assert!(sites.cpu_written.contains(&b.generation));
        assert!(!sites.cpu_written.contains(&a.generation));
        assert!(!sites.learn_stage(a, 10));
        assert!(!sites.learn_stage(b, 10));
        assert!(!sites.learn_stage(a, 10));
        assert!(sites.learn_stage(a, 11));
        assert!(sites.learn_stage(b, 11));
        sites.remove(1);
        sites.insert(1, 4096, SIZE, true, String::new());
        sites.insert_stage_buffer(4096, SIZE);
        let reused = sites.unique_stage_buffer(4096, SIZE).unwrap();
        assert!(!sites.learn_stage(reused, 12));
        assert!(sites.learn_stage(b, 12));
    }

    #[test]
    fn detail_and_summaries_are_bounded() {
        let mut budget = Budget::default();
        assert!(!budget.detail(9));
        budget.first = Some(10);
        for _ in 0..EVENTS_PER_FRAME {
            assert!(budget.detail(10));
        }
        assert!(!budget.detail(10));
        assert_eq!(budget.dropped, 1);
        assert!(budget.detail(11));
        assert!(budget.detail(10 + DETAIL_FRAMES - 1));
        assert!(!budget.detail(10 + DETAIL_FRAMES));

        let now = Instant::now();
        assert!(budget.summary(now));
        assert!(!budget.summary(now + Duration::from_millis(4999)));
        assert!(budget.summary(now + Duration::from_secs(5)));
    }
}
