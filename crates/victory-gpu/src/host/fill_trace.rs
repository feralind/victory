//! Compare-only tracing for the recurring learned upload fill.
use super::{Host, HostList, Line, Step, card_steps};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

#[path = "fill_trace_index.rs"]
mod index;
use index::Coverage;

pub(crate) const SIZE: usize = 544;
const DETAIL_FRAMES: u64 = 300;
static FIRST_PRESENT: OnceLock<Instant> = OnceLock::new();

fn discovery_ready() -> bool {
    static AT: OnceLock<u64> = OnceLock::new();
    let seconds = *AT.get_or_init(|| {
        std::env::var("VICTORY_FILL_TRACE_AT").ok().and_then(|v| v.parse().ok()).unwrap_or(0)
    });
    seconds == 0 || FIRST_PRESENT.get().is_some_and(|start| start.elapsed().as_secs() >= seconds)
}
const EVENTS_PER_FRAME: usize = 256;
const HISTORY: usize = 16;
const PROBES: usize = 8;
pub(super) type Bytes = [u8; SIZE];

#[inline]
pub(crate) fn on() -> bool {
    // VICTORY_FILL_TRACE=1 enables byte-level diagnostics. Off by default.
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_FILL_TRACE").is_some_and(|value| value == "1"))
}

/// Add position and pre/post-wait samples to the ordinary compare-only trace.
pub(super) fn order_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_FILL_TRACE_ORDER").is_some_and(|value| value == "1"))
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
struct ResourceIndex {
    starts: BTreeSet<(usize, usize, u64)>,
    coverage: Coverage,
}

impl ResourceIndex {
    fn change(&mut self, resource: &Resource, insert: bool) {
        let Resource {
            start,
            len,
            generation,
            ..
        } = *resource;
        let key = (start, len, generation);
        if insert {
            self.starts.insert(key);
        } else {
            self.starts.remove(&key);
        }
        self.coverage.change(start, start + len, generation, insert);
    }

    fn size(&self, start: usize, len: usize) -> Option<usize> {
        if let Some(&(at, size, _)) = self.starts.range((start, 0, 0)..).next() {
            if at == start {
                return Some(size);
            }
        }
        // The old diagnostic also recognized a containing resource for a
        // zero-length query. Exact starts were already handled above.
        self.coverage
            .hit(start, start.saturating_add(len.max(1)))
            .map(|hit| hit.min_len)
    }
}

#[derive(Default)]
struct Sites {
    resources: HashMap<usize, Resource>,
    resource_index: Option<ResourceIndex>,
    allocations: BTreeMap<usize, Xmem>,
    allocation_coverage: Coverage,
    exact: BTreeMap<usize, Vec<u64>>,
    previous: HashMap<Site, u64>,
    cpu_written: std::collections::HashSet<u64>,
    stage_buffers: BTreeMap<(usize, usize), BTreeSet<u64>>,
    stage_first_submit: HashMap<StageSite, u64>,
    focused: Option<Site>,
    next: u64,
}

impl Sites {
    fn learn_stage(&mut self, site: StageSite, submit: u64) -> bool {
        *self.stage_first_submit.entry(site).or_insert(submit) != submit
    }

    fn unique_stage_buffer(&self, start: usize, len: usize) -> Option<StageSite> {
        let &generation = self.stage_buffers.get(&(start, len))?.first()?;
        if self
            .resource_index
            .as_ref()?
            .coverage
            .has_other(start, start + len, generation)
        {
            return None;
        }
        Some(StageSite {
            start,
            len,
            generation,
        })
    }

    fn insert(&mut self, id: usize, start: usize, len: usize, buffer: bool, creation: String) {
        self.next += 1;
        let generation = self.next;
        let resource = Resource {
            start,
            len,
            generation,
            buffer,
            creation,
        };
        if let Some(index) = &mut self.resource_index {
            if let Some(previous) = self.resources.get(&id) {
                index.change(previous, false);
            }
            index.change(&resource, true);
        }
        self.resources.insert(id, resource);
        if buffer && len == SIZE && start.checked_add(SIZE).is_some() {
            self.exact.entry(start).or_default().push(generation);
        }
    }

    fn insert_stage_buffer(&mut self, start: usize, len: usize) {
        self.stage_buffers
            .entry((start, len))
            .or_default()
            .insert(self.next);
    }

    fn remove(&mut self, id: usize) {
        let Some(resource) = self.resources.remove(&id) else {
            return;
        };
        if let Some(index) = &mut self.resource_index {
            index.change(&resource, false);
        }
        if !resource.buffer {
            return;
        }
        let key = (resource.start, resource.len);
        if let Some(generations) = self.stage_buffers.get_mut(&key) {
            generations.remove(&resource.generation);
            if generations.is_empty() {
                self.stage_buffers.remove(&key);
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
        for (&(at, width), generations) in self.stage_buffers.range((min, 0)..(end, 0)) {
            if len != 0 && start < at + width {
                self.cpu_written.extend(generations);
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

    fn in_window(&self, frame: u64) -> bool {
        self.first
            .is_some_and(|first| frame.saturating_sub(first) < DETAIL_FRAMES)
    }

    fn allow(&mut self, frame: u64, limit: usize) -> bool {
        if !self.in_window(frame) {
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
    pub(crate) piece: usize,
}

#[derive(Clone)]
pub(super) struct Declaration {
    site: Site,
    start: usize,
    end: usize,
    kind: &'static str,
    source: usize,
    shader: Arc<str>,
    pub(super) position: Option<Position>,
}

#[derive(Clone, Copy)]
pub(super) enum Position {
    Fill { step: usize, dst: usize },
    Copy { step: usize, upload_source: bool },
}

impl std::fmt::Display for Position {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Fill { step, dst } => write!(f, " step={step} fill_dst={dst:#x}"),
            Self::Copy { step, upload_source } => {
                let input = if *upload_source { "upload" } else { "shadow" };
                write!(f, " step={step} copy_input={input}")
            }
        }
    }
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
    waiting: VecDeque<(Site, u64, u64, Reference)>,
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
    state().sites.resource_index.as_ref()?.size(start, len)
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

pub(crate) struct Execute {
    queue: usize,
    submit: u64,
}

impl Execute {
    pub(crate) fn enter(queue: usize, submit: u64) -> Self {
        let this = Self { queue, submit };
        this.edge("enter");
        this
    }

    fn edge(&self, kind: &'static str) {
        if SELECTED.load(Relaxed) == 0 {
            return;
        }
        let mut state = state();
        let Some(site) = state.sites.focused else { return };
        let tid = std::thread::current().id();
        let Self { queue, submit } = *self;
        log(
            &mut state.budget,
            format_args!("execute site={site:?} kind={kind} queue={queue:#x} title_submit={submit} tid={tid:?}"),
        );
    }
}

impl Drop for Execute {
    fn drop(&mut self) {
        self.edge("return");
    }
}

pub(crate) fn queue_fence(kind: &'static str, queue: usize, id: usize, value: u64) {
    if SELECTED.load(Relaxed) == 0 {
        return;
    }
    let mut state = state();
    let Some(site) = state.sites.focused else { return };
    let tid = std::thread::current().id();
    log(
        &mut state.budget,
        format_args!("fence site={site:?} kind={kind} tid={tid:?} queue={queue:#x} fence={id:#x} value={value}"),
    );
}

pub fn xmem_allocated(at: usize, len: usize, protect: u32, kind: u32, flags: u64) {
    if track_resources() && len != 0 {
        let mut state = state();
        let previous = state.sites.allocations.insert(
            at,
            Xmem {
                len,
                protect,
                kind,
                flags,
            },
        );
        if super::fill_stage::on() {
            let coverage = &mut state.sites.allocation_coverage;
            if let Some(previous) = previous {
                coverage.change(at, at.saturating_add(previous.len), at as u64, false);
            }
            coverage.change(at, at.saturating_add(len), at as u64, true);
        }
    }
}

pub(crate) fn xmem_freed(at: usize, len: usize) {
    let mut state = state();
    let sites = &mut state.sites;
    let staging = super::fill_stage::on();
    if staging {
        let extent = if len == 0 {
            sites.allocations.get(&at).map_or(1, |a| a.len)
        } else {
            len
        };
        sites.stage_written(at, extent);
    }
    if len == 0 {
        if let Some(allocation) = sites.allocations.remove(&at) {
            if staging {
                sites.allocation_coverage.change(
                    at,
                    at.saturating_add(allocation.len),
                    at as u64,
                    false,
                );
            }
        }
    } else {
        let end = at.saturating_add(len);
        if staging {
            while let Some(hit) = sites.allocation_coverage.hit(at, end) {
                let base = hit.id as usize;
                let allocation = sites.allocations.remove(&base).unwrap();
                sites.allocation_coverage.change(
                    base,
                    base.saturating_add(allocation.len),
                    hit.id,
                    false,
                );
            }
        } else {
            sites.allocations.retain(|&base, allocation| {
                base >= end || base.saturating_add(allocation.len) <= at
            });
        }
    }
}

pub(crate) fn resource(id: usize, start: usize, len: usize, buffer: bool, creation: String) {
    if len == 0 || start.checked_add(len).is_none() {
        return;
    }
    let mut state = state();
    let staging = super::fill_stage::on();
    if staging {
        state
            .sites
            .resource_index
            .get_or_insert_with(Default::default);
    }
    let stage_buffer = staging && buffer && len <= super::fill_stage::MAX_FILL;
    if stage_buffer {
        STAGE_GENERATION.store(state.sites.next + 1, std::sync::atomic::Ordering::Release);
    }
    state.sites.insert(id, start, len, buffer, creation);
    if stage_buffer {
        state.sites.insert_stage_buffer(start, len);
    }
    if staging && !on() {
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
                position: None,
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
            let position = d.position.map(|position| position.to_string()).unwrap_or_default();
            tracing::info!(
                "FILLTRACE present={frame} producer site={site:?} flight={flight} host_fence={fence} queue={:#x} list={:#x} title_submit={} piece={} kind={} intersection={:#x}..{:#x} source={:#x} shader={}{position}",
                list.queue,
                list.list,
                list.title_submit,
                list.piece,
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
                        position: None,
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
    if !discovery_ready() {
        return;
    }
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

/// Samples the same registered source around the ordinary wait. These
/// samples are independent of the fill and relay delta accounting.
pub(super) struct WaitSnapshot {
    site: Site,
    submit: u64,
    flight: u64,
    before: Option<Bytes>,
}

impl WaitSnapshot {
    pub(super) fn capture(submit: u64) -> Option<Self> {
        let state = state();
        let (site, id, producer) = state.blocked?;
        if id != submit || state.sites.focused != Some(site) || !state.budget.in_window(present()) {
            return None;
        }
        drop(state);
        Some(Self { site, submit, flight: producer.flight, before: site.sample() })
    }

    pub(super) fn finish(self) {
        let Self { site, submit, flight, before } = self;
        let after = site.sample();
        let mut state = state();
        if state.sites.focused != Some(site) {
            return;
        }
        match (before, after) {
            (Some(before), Some(after)) => log(
                &mut state.budget,
                format_args!(
                    "wait-bytes site={site:?} submit={submit} flight={flight} changed={} offsets={} before={} after={}",
                    changed(&before, &after), difference_offsets(&before, &after), hex(&before), hex(&after)
                ),
            ),
            (before, after) => log(
                &mut state.budget,
                format_args!(
                    "wait-bytes site={site:?} submit={submit} flight={flight} unavailable_before={} unavailable_after={}",
                    before.is_none(), after.is_none()
                ),
            ),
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

fn byte_ranges(mut includes: impl FnMut(usize) -> bool) -> String {
    use std::fmt::Write;
    let mut ranges = String::new();
    let mut start = None;
    for byte in 0..=SIZE {
        if byte < SIZE && includes(byte) {
            start.get_or_insert(byte);
        } else if let Some(first) = start.take() {
            if !ranges.is_empty() {
                ranges.push(',');
            }
            let _ = write!(ranges, "+0x{first:x}..+0x{byte:x}");
        }
    }
    if ranges.is_empty() { "-".into() } else { ranges }
}

fn difference_offsets(before: &Bytes, after: &Bytes) -> String {
    byte_ranges(|byte| before[byte] != after[byte])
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
    if let Some(last) = state.last_sample {
        let count = changed(&last, now);
        state.counts.unattributed_bytes += count;
        if count != 0 {
            log(
                &mut state.budget,
                format_args!("delta site={site:?} kind=unattributed changed={count} offsets={}",
                    byte_ranges(|byte| last[byte] != now[byte])),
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
            "FILLTRACE present={frame} delta site={site:?} kind={kind} flight={flight} context={context:#x} tid={tid:?} last_fence={fence:?} covered={bytes_covered} changed={count} included={} before={} after={}",
            byte_ranges(|byte| included[byte]),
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
            "FILLTRACE present={frame} fill site={site:?} submit={submit} queue={:#x} list={:#x} title_submit={} piece={} step={step} dst={dst:#x} bytes={}",
            list.queue,
            list.list,
            list.title_submit,
            list.piece,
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
                "eligibility source=cpu site={site:?} submit={submit} kind={} object={:#x} value={} different={diff} offsets={}",
                publication.kind, publication.fence, publication.value,
                byte_ranges(|byte| bytes[byte] != publication.bytes[byte])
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
    let reference = Reference { submit, step, dst, bytes };
    if let Some((_, _, _, result)) = state
        .staged
        .iter()
        .find(|entry| entry.0 == site && entry.1 == flight && entry.2 == shadow)
        .copied()
    {
        gpu_result(&mut state, site, flight, result, &reference);
    } else if state
        .probes
        .iter()
        .any(|probe| probe.site == site && probe.flight == flight && probe.source.id() == shadow)
    {
        if state.waiting.len() == HISTORY {
            state.waiting.pop_front();
            state.counts.gpu_busy += 1;
        }
        state.waiting.push_back((site, flight, shadow, reference));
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

struct Reference {
    submit: u64,
    step: usize,
    dst: usize,
    bytes: Bytes,
}

fn gpu_result(
    state: &mut State,
    site: Site,
    flight: u64,
    result: Result<Bytes, &'static str>,
    reference: &Reference,
) {
    let Reference { submit, step, dst, bytes: expected } = reference;
    match result {
        Ok(bytes) => {
            let diff = changed(&bytes, expected);
            state.counts.gpu_compared += 1;
            state.counts.gpu_mismatch += u64::from(diff != 0);
            log(
                &mut state.budget,
                format_args!(
                    "eligibility source=gpu site={site:?} flight={flight} submit={submit} step={step} dst={dst:#x} different={diff} offsets={}",
                    byte_ranges(|byte| bytes[byte] != expected[byte])
                ),
            );
        }
        Err(reason) => {
            state.counts.gpu_failed += 1;
            log(
                &mut state.budget,
                format_args!(
                    "eligibility source=gpu site={site:?} flight={flight} submit={submit} step={step} dst={dst:#x} fallback={reason}"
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
    FIRST_PRESENT.get_or_init(Instant::now);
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

    fn indexed_sites() -> Sites {
        Sites {
            resource_index: Some(ResourceIndex::default()),
            ..Sites::default()
        }
    }

    fn scan_unique(sites: &Sites, site: StageSite) -> Option<StageSite> {
        (!sites
            .resources
            .values()
            .any(|r| r.generation != site.generation && site.overlaps(r.start, r.len)))
        .then_some(site)
    }

    fn scan_size(sites: &Sites, start: usize, len: usize) -> Option<usize> {
        sites
            .resources
            .values()
            .filter(|r| {
                r.start == start || (r.start < start.saturating_add(len) && start < r.start + r.len)
            })
            .min_by_key(|r| (r.start != start, r.len))
            .map(|r| r.len)
    }

    #[test]
    fn stage_index_matches_scans_after_random_registration_churn() {
        let mut random = 43u64;
        let mut next = || {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            random as usize
        };
        let mut sites = indexed_sites();
        // Track the old insertion-order vectors independently of the new map.
        let mut stages: BTreeMap<usize, Vec<StageSite>> = BTreeMap::new();
        for tick in 0..2_000 {
            let id = next() % 64;
            if tick % 11 != 0 {
                if let Some(r) = sites.resources.get(&id).filter(|r| r.buffer) {
                    if let Some(entries) = stages.get_mut(&r.start) {
                        entries.retain(|s| s.generation != r.generation);
                    }
                }
                sites.remove(id);
            }
            if next() % 5 != 0 {
                let base = [0, 0x10_0000_0000, usize::MAX - 0x40000][next() % 3];
                let start = base + (next() % 256) * 64;
                let len = [1, 64, SIZE, 8192, 65536, 196608][next() % 6];
                let buffer = next() % 4 != 0;
                sites.insert(id, start, len, buffer, String::new());
                if buffer && len <= super::super::fill_stage::MAX_FILL {
                    sites.insert_stage_buffer(start, len);
                    stages.entry(start).or_default().push(StageSite {
                        start,
                        len,
                        generation: sites.next,
                    });
                }
            }
            for (&start, entries) in &stages {
                for len in [1, 64, SIZE, 8192, 65536] {
                    let expected = entries
                        .iter()
                        .find(|s| s.len == len)
                        .and_then(|&site| scan_unique(&sites, site));
                    assert_eq!(
                        sites.unique_stage_buffer(start, len),
                        expected,
                        "tick {tick} {start:#x}+{len}"
                    );
                }
            }
            let index = sites.resource_index.as_ref().unwrap();
            for r in sites.resources.values() {
                for (start, len) in [
                    (r.start, 0),
                    (r.start + 1, 0),
                    (r.start.saturating_sub(1), next() % 200_000),
                ] {
                    assert_eq!(
                        index.size(start, len),
                        scan_size(&sites, start, len),
                        "tick {tick} {start:#x}+{len}"
                    );
                }
            }
            assert_eq!(
                index.size(usize::MAX - 0x20000, usize::MAX),
                scan_size(&sites, usize::MAX - 0x20000, usize::MAX)
            );
            assert_eq!(index.size(usize::MAX, 0), None);
        }
    }

    #[test]
    fn stage_size_prefers_exact_start_and_keeps_half_open_boundaries() {
        let mut sites = indexed_sites();
        sites.insert(1, 0, 160, false, String::new());
        sites.insert(2, 100, 100, true, String::new());
        sites.insert(3, 110, 20, true, String::new());
        sites.insert(4, 100, 90, false, String::new());
        sites.insert(5, usize::MAX - 20, 20, false, String::new());
        let index = sites.resource_index.as_ref().unwrap();
        assert_eq!(index.size(100, 20), Some(90));
        assert_eq!(index.size(101, 9), Some(90));
        assert_eq!(index.size(101, 10), Some(20));
        assert_eq!(index.size(130, 0), Some(90));
        assert_eq!(index.size(200, 0), None);
        assert_eq!(index.size(usize::MAX - 1, 10), Some(20));
        assert_eq!(index.size(usize::MAX, 10), None);
    }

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
        let mut sites = indexed_sites();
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
        let mut sites = indexed_sites();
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
    fn wait_offsets_are_half_open_and_include_both_ends() {
        let before = [0; SIZE];
        let mut after = before;
        after[..2].fill(1);
        after[60] = 1;
        after[SIZE - 1] = 1;
        assert_eq!(changed(&before, &after), 4);
        assert_eq!(difference_offsets(&before, &after), "+0x0..+0x2,+0x3c..+0x3d,+0x21f..+0x220");
        assert_eq!(difference_offsets(&before, &before), "-");
    }

    #[test]
    fn position_identifies_exact_fill_or_copy_input() {
        assert_eq!(Position::Fill { step: 17, dst: 0x100 }.to_string(), " step=17 fill_dst=0x100");
        assert_eq!(Position::Copy { step: 18, upload_source: true }.to_string(), " step=18 copy_input=upload");
        assert_eq!(Position::Copy { step: 19, upload_source: false }.to_string(), " step=19 copy_input=shadow");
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
