//! The title's buffer copies, done on the card at their place in the list
//! (`VICTORY_COPIES_IN_PLACE`, on by default; `0`: all at submission, on the
//! CPU, as before).
//!
//! A buffer copy was done in title memory when its list was submitted, before
//! any draw of the submission ran, and the host copies refreshed after it.
//! That is another order than the list's: draws ahead of the copy read what
//! it put; of two copies to the same bytes with a draw behind each, both
//! draws read the second; a source that a dispatch of the same submission
//! writes first was read as it was before it; and a destination the
//! submissions in the air still read changed under them (where its host copy
//! has one side only, `crate::shadow::card_all`).
//!
//! Now the list copies, in the destination's host copy: out of the source's
//! host copy where shaders write that one, else out of upload memory of the
//! list that takes the source's bytes when the list is submitted (a source
//! shaders never wrote is the title's CPU's, or a copy's put there earlier in
//! the submission). What is written there is a shader's write from then on:
//! the bytes are declared, and what the card made of them is put into title
//! memory before the title is told of the submission.
//!
//! Title memory takes the copy at submission as well, as it did: fills of
//! upload memory, textures and host copies that lie over the same bytes read
//! it there. The reference of the destination's host copy takes the same
//! bytes ([`Shadow::placed_copy`]), so what the landing finds is what the card
//! made of them afterwards (a counter copied to zero and counted up; a source
//! that a shader wrote in between), and nothing is sent up over it. Where
//! flights in the air may write the source or the destination this is left to
//! the landing: what they wrote is not in title memory yet, and what they
//! will put there must not stand over this copy's bytes. If a step of the
//! submission reads the destination on the CPU, it waits for them instead
//! ([`Placed::waits`]).
//!
//! Copies to memory that has no host copy yet are done as before: nothing on
//! the card has read or written it. So are those of more than 8 MiB out of
//! memory shaders do not write (streaming).

use super::*;
use crate::shadow::Shadow;

pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_COPIES_IN_PLACE").is_none_or(|v| v != "0"))
}

/// The most bytes copied out of memory shaders do not write.
const MOST: usize = 8 << 20;

/// Since the last frame-rate line: copies at their place, their bytes, those
/// out of a host copy, and texture copies out of one.
pub(super) static STATS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// What the CPU does at submission for a copy at its place in a list.
pub(super) struct Placed {
    pub(super) dst: usize,
    pub(super) src: usize,
    pub(super) len: usize,
    /// The destination's host copy.
    pub(super) shadow: std::sync::Arc<Shadow>,
    /// Upload memory the list copies from, to be given the source's bytes.
    from: Option<usize>,
}

impl Placed {
    pub(super) fn upload_source(&self) -> bool {
        self.from.is_some()
    }

    /// Whether flights that write `written` are waited for.
    pub(super) fn waits(&self, written: &[(usize, usize)]) -> Waits {
        let source = touches(written, self.src, self.src + self.len);
        if source && self.from.is_some() {
            return Waits::Yes;
        }
        match source || touches(written, self.dst, self.dst + self.len) {
            true => Waits::ForReaders,
            false => Waits::No,
        }
    }

    /// At submission, in the order of the steps: the list's upload memory
    /// takes the source's bytes and, if `free` (no flight in the air may write
    /// source or destination), title memory at the destination does. Gives
    /// the bytes if it took them.
    pub(super) fn prepare(&self, free: bool) -> Option<Vec<u8>> {
        if !free && self.from.is_none() {
            return None;
        }
        let mut bytes = vec![0u8; self.len];
        // (What is not there reads as zeros, as any copy's source.)
        copy_mapped(bytes.as_mut_ptr(), self.src as *const u8, self.len, false);
        if let Some(to) = self.from {
            // SAFETY: the list's own upload memory of that many bytes.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), to as *mut u8, self.len) };
        }
        if !free {
            return None;
        }
        copy_mapped(self.dst as *mut u8, bytes.as_ptr(), self.len, true);
        crate::watch::wrote(self.dst, self.len);
        // Title memory that is not all there was left alone.
        let mut there = vec![0u8; self.len];
        (read_into(self.dst as *const u8, &mut there) && there == bytes).then_some(bytes)
    }
}

/// Whether a copy waits for flights before its submission is prepared: not;
/// yes, as it takes a source on the CPU that they may write; or only if
/// another step of the submission reads its destination on the CPU.
pub(super) enum Waits {
    No,
    ForReaders,
    Yes,
}

/// Whether a step of `runs` reads on the CPU what one of their copies at its
/// place, ahead of it, waits for its readers ([`Waits::ForReaders`]) with. (A
/// reader ahead of the copy wants what was there before it, and the steps are
/// done in this order: `VICTORY_PLACED_READERS=0` counts those as well, as
/// before.)
pub(super) fn read_by(runs: &[&HostList], written: &[(usize, usize)]) -> Option<(usize, usize)> {
    static ALL: OnceLock<bool> = OnceLock::new();
    let all = *ALL.get_or_init(|| std::env::var_os("VICTORY_PLACED_READERS").is_some_and(|v| v == "0"));
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let waits = |p: &Placed| matches!(p.waits(written), Waits::ForReaders);
    if all {
        for list in runs {
            let steps = &list.deferred().copies;
            let placed = steps.iter().filter_map(|s| if let Step::Placed(p) = s { Some(p) } else { None });
            let placed: Vec<_> = placed.filter(|p| waits(p)).map(|p| (p.dst, p.dst + p.len)).collect();
            join_ranges(&mut ranges, placed);
        }
    }
    runs.iter().find_map(|list| {
        list.deferred().copies.iter().find_map(|step| {
            // What reads, by kind ([`READERS`]).
            let (at, len, kind) = match step {
                Step::Placed(p) => {
                    let len = if p.from.is_some() && touches(&ranges, p.src, p.src + p.len) { p.len } else { 0 };
                    if !all && waits(p) {
                        join_ranges(&mut ranges, [(p.dst, p.dst + p.len)]);
                    }
                    return (len != 0).then(|| {
                        #[cfg(feature = "diagnostics")]
                        READERS[0].fetch_add(1, Ordering::Relaxed);
                        (p.src, len)
                    });
                }
                _ if ranges.is_empty() => return None,
                &Step::Copy(_, src, len) => (src, len, 1),
                &Step::Fill(_, src, len, _) => (src, len, 2),
                Step::Texture(staging) => {
                    let (at, len) = staging.memory();
                    (at, len, 3)
                }
                &Step::Host(_, (from, to)) => (from, to.saturating_sub(from), 4),
                _ => return None,
            };
            touches(&ranges, at, at + len).then(|| {
                #[cfg(feature = "diagnostics")]
                READERS[kind].fetch_add(1, Ordering::Relaxed);
                let _ = kind;
                (at, len)
            })
        })
    })
}

/// Diagnostics: the steps found reading what a copy at its place writes
/// ([`read_by`]) since the last frame line: another such copy, a buffer copy,
/// a fill, a texture, a step of ours.
#[cfg(feature = "diagnostics")]
pub(super) static READERS: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];

/// Everything recorded so far is done, and seen, before what follows.
///
/// # Safety
/// An open list.
unsafe fn wait_for_all(host: &Host, list: &ID3D12GraphicsCommandList) {
    static ENHANCED: OnceLock<bool> = OnceLock::new();
    let enhanced = *ENHANCED.get_or_init(|| {
        let mut o = D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
        // SAFETY: a feature structure of its size.
        let known = unsafe {
            host.device.CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS12,
                (&raw mut o).cast(),
                size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS12>() as u32,
            )
        };
        known.is_ok() && o.EnhancedBarriersSupported.as_bool()
    });
    // SAFETY: the caller's.
    unsafe {
        if enhanced && let Ok(list) = list.cast::<ID3D12GraphicsCommandList7>() {
            let all = [D3D12_GLOBAL_BARRIER {
                SyncBefore: D3D12_BARRIER_SYNC_ALL,
                SyncAfter: D3D12_BARRIER_SYNC_ALL,
                AccessBefore: D3D12_BARRIER_ACCESS_COMMON,
                AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
            }];
            list.Barrier(&[D3D12_BARRIER_GROUP {
                Type: D3D12_BARRIER_TYPE_GLOBAL,
                NumBarriers: 1,
                Anonymous: D3D12_BARRIER_GROUP_0 {
                    pGlobalBarriers: all.as_ptr(),
                },
            }]);
            return;
        }
        let alias = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_ALIASING,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Aliasing: std::mem::ManuallyDrop::new(D3D12_RESOURCE_ALIASING_BARRIER {
                    pResourceBefore: std::mem::ManuallyDrop::new(None),
                    pResourceAfter: std::mem::ManuallyDrop::new(None),
                }),
            },
        };
        let uav = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(None),
                }),
            },
        };
        list.ResourceBarrier(&[alias, uav]);
    }
}

/// The host copy of `[src, src + len)` if shaders write it: what it holds at
/// a place in a list is not what title memory holds at submission.
fn shaders_own(src: usize, len: usize) -> Option<std::sync::Arc<Shadow>> {
    crate::shadow::peek(src as u64, len as u64).filter(|s| s.written() && !s.in_place())
}

impl HostList {
    /// Copies `len` bytes of title memory at `src` to `dst`, at this place of
    /// the list (see the file). `false` if it is to be done at submission.
    pub(crate) fn place_copy(&self, dst: usize, src: usize, len: usize) -> bool {
        if !on() {
            return false;
        }
        let Some(host) = host() else {
            return false;
        };
        let Some(to) = crate::shadow::peek(dst as u64, len as u64).filter(|s| !s.in_place()) else {
            return false;
        };
        let own = shaders_own(src, len);
        let scratch = match &own {
            Some(_) => None,
            None if len <= MOST => match self.scratch_at(len as u64, false) {
                Some(scratch) => Some(scratch),
                None => return false,
            },
            None => return false,
        };
        let at = to.offset(dst as u64);
        // What the title's CPU wrote around and under it so far goes first.
        to.refresh(self, dst as u64, len as u64);
        // SAFETY (both): an open list; live buffers (the list holds the
        // copies and its scratch memory), ranges inside them.
        unsafe { wait_for_all(host, &self.list) };
        match (&own, &scratch) {
            (Some(from), _) => {
                from.refresh(self, src as u64, len as u64);
                let offset = from.offset(src as u64);
                if from.buffer.as_raw() == to.buffer.as_raw() {
                    let Some(between) = self.between(host, len as u64) else {
                        return false;
                    };
                    unsafe {
                        self.list.CopyBufferRegion(&between, 0, &from.buffer, offset, len as u64);
                        self.list.ResourceBarrier(&[transition(&between, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                        wait_for_all(host, &self.list);
                        self.list.CopyBufferRegion(&to.buffer, at, &between, 0, len as u64);
                    }
                } else {
                    unsafe { self.list.CopyBufferRegion(&to.buffer, at, &from.buffer, offset, len as u64) };
                }
                STATS[2].fetch_add(1, Ordering::Relaxed);
            }
            (None, Some((from, offset, _))) => unsafe {
                self.list.CopyBufferRegion(&to.buffer, at, from, *offset, len as u64);
            },
            (None, None) => return false,
        }
        unsafe { wait_for_all(host, &self.list) };
        STATS[0].fetch_add(1, Ordering::Relaxed);
        STATS[1].fetch_add(len as u64, Ordering::Relaxed);
        to.ordered_copy_writes(self, dst as u64, len as u64);
        let from = scratch.map(|s| s.2 as usize);
        let step = {
            let mut deferred = self.deferred();
            let step = deferred.copies.len();
            deferred.copies.push(Step::Placed(Placed { dst, src, len, shadow: to, from }));
            deferred.title_written();
            step
        };
        if super::fill_trace::on() {
            self.fill_trace_note_at(
                dst, len, "ordered-copy", src,
                Some(super::fill_trace::Position::Copy { step, upload_source: from.is_some() }),
            );
        }
        self.changed_something();
        true
    }

    /// For a copy of `[src, src + len)` into a texture: a buffer (readable by
    /// copies) that holds what shaders wrote there, at this place of the list.
    /// `None` where shaders do not write it.
    pub(crate) fn place_source(&self, src: usize, len: usize) -> Option<ID3D12Resource> {
        if !on() {
            return None;
        }
        let host = host()?;
        let from = shaders_own(src, len)?;
        let between = self.between(host, len as u64)?;
        from.refresh(self, src as u64, len as u64);
        STATS[3].fetch_add(1, Ordering::Relaxed);
        // SAFETY: an open list; live buffers, ranges inside them.
        unsafe {
            wait_for_all(host, &self.list);
            self.list.CopyBufferRegion(&between, 0, &from.buffer, from.offset(src as u64), len as u64);
            self.list.ResourceBarrier(&[transition(&between, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            wait_for_all(host, &self.list);
        }
        Some(between)
    }

    /// A buffer on the card for this recording alone.
    fn between(&self, host: &Host, len: u64) -> Option<ID3D12Resource> {
        let buffer = host.uav_buffer(len.next_multiple_of(1 << 16))?;
        name(&buffer, || "bytes between copies".into());
        self.keep(&buffer);
        Some(buffer)
    }
}

// From Grimkaaah/Victory-Grimkaaah f2586ef (audited clean by revisao-refs 27/11).
/// Whether a fill of upload memory that flights in the air may write, and
/// that stands behind a copy at its place of the same submission which puts
/// all of its bytes, takes them from that copy instead (`VICTORY_FILL_FORWARD=1`;
/// off by default; `VICTORY_AB` can switch it while the title runs).
///
/// Why: the title keeps small blocks of constants (0xb0 to 0xd60 bytes) in
/// buffers it puts new values in each frame with a buffer copy out of its
/// upload memory, and draws read them as constants, some ahead of the copy
/// (the old values), some behind it (the new ones). The copy of the frame
/// before is a flight's declared write there, so the fills wait for flights;
/// done on the card in front of all lists they would read the old values
/// behind the copy too, so the whole submission was refused
/// (`card_steps`, "a copy at its place in a list writes what it reads") and
/// stood until the card had run everything: 13 to 28 ms a frame with the
/// ray-tracing structure builder on (runs trace and trace2: lists 11 and
/// 13 behind the copy at list 11 step 313, lists 0, 7 and 11 ahead of the
/// one at step 367).
///
/// What the fill reads then is what the card puts there: a copy whose source
/// is taken on the CPU at submission ([`Placed::prepare`]) puts in its list's
/// own upload memory (`from`) the bytes the card copies, before any step
/// behind it is done. Only when nothing between the copy and the fill writes
/// any of the fill's bytes (another copy, a buffer copy, a shader's declared
/// write, a step of ours), and only for a fill that would wait otherwise.
/// The fills ahead of the copy still read the old values, on the card with
/// `VICTORY_PLACED_ORDER=1`, which takes what stands ahead of a copy at its
/// place.
pub(super) fn forwarding() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_FILL_FORWARD") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_FILL_FORWARD").is_some_and(|v| v == "1"))
}

/// Since the last frame line: fills that took their bytes from a copy at its
/// place ([`forward_fills`]).
pub(super) static FORWARDED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// What [`forwards`] looks at of a step.
#[derive(Clone, Copy, Debug)]
enum View {
    /// A copy at its place: where it puts its bytes, how many, and where its
    /// list holds them if it took them on the CPU at submission.
    Put { dst: usize, len: usize, from: Option<usize> },
    /// A write of `[at, at + len)`: a buffer copy, a shader's declared write.
    Writes { at: usize, len: usize },
    /// A step of ours: it may write anything.
    Run,
    /// A fill of upload memory out of `[src, src + len)`.
    Fill { src: usize, len: usize },
    /// Reads alone.
    Other,
}

impl View {
    fn of(step: &Step) -> View {
        match step {
            Step::Placed(p) => View::Put { dst: p.dst, len: p.len, from: p.from },
            &Step::Copy(dst, _, len) => View::Writes { at: dst, len },
            &Step::GpuWrite(_, at, len, _) => View::Writes { at, len },
            Step::Run(_) => View::Run,
            &Step::Fill(_, src, len, _) => View::Fill { src, len },
            _ => View::Other,
        }
    }
}

/// Which fills of `runs` (each: whether its list is named twice in the
/// submission, its steps in order) take their bytes from a copy at its
/// place ([`forwarding`]); `blocked` says which fills would wait for
/// flights. Each: (the run's place, the step's place, where its bytes are).
fn forwards(runs: &[(bool, Vec<View>)], blocked: impl Fn(usize, usize) -> bool) -> Vec<(usize, usize, usize)> {
    // The copies whose bytes still stand: (where, how many, where held).
    let mut puts: Vec<(usize, usize, usize)> = Vec::new();
    let mut moves = Vec::new();
    // What writes `[at, at + n)` leaves no copy's bytes standing there.
    let wrote = |puts: &mut Vec<(usize, usize, usize)>, at: usize, n: usize| puts.retain(|p| !(at < p.0 + p.1 && p.0 < at + n));
    for (k, (twice, steps)) in runs.iter().enumerate() {
        for (i, step) in steps.iter().enumerate() {
            match *step {
                View::Put { dst, len, from } => {
                    wrote(&mut puts, dst, len);
                    if let Some(from) = from {
                        puts.push((dst, len, from));
                    }
                }
                View::Writes { at, len } => wrote(&mut puts, at, len),
                View::Run => puts.clear(),
                // (A list named twice in a submission does its steps twice:
                // left alone.)
                View::Fill { src, len } if !twice && len > 0 && blocked(src, len) => {
                    if let Some(&(dst, _, from)) = puts.iter().rev().find(|p| p.0 <= src && src + len <= p.0 + p.1) {
                        moves.push((k, i, from + (src - dst)));
                    }
                }
                View::Fill { .. } | View::Other => {}
            }
        }
    }
    moves
}

/// [`forwarding`]: before anything looks at what the steps of `runs` read,
/// with flights that write `written` in the air, the fills that can take
/// their bytes from a copy at its place ahead of them read those instead.
pub(super) fn forward_fills(runs: &[&HostList], written: &[(usize, usize)]) {
    if written.is_empty() {
        return;
    }
    let lists: Vec<usize> = runs.iter().map(|l| std::ptr::from_ref::<HostList>(l) as usize).collect();
    // One list's lock at a time: a submission may name a list twice.
    let views: Vec<(bool, Vec<View>)> = runs
        .iter()
        .enumerate()
        .map(|(k, list)| {
            let twice = lists.iter().filter(|&&l| l == lists[k]).count() > 1;
            (twice, list.deferred().copies.iter().map(View::of).collect())
        })
        .collect();
    let moves = forwards(&views, |src, len| read_blocked(written, src, len));
    for &(k, i, from) in &moves {
        if let Some(Step::Fill(_, src, ..)) = runs[k].deferred().copies.get_mut(i) {
            *src = from;
        }
    }
    FORWARDED.fetch_add(moves.len() as u64, Ordering::Relaxed);
}

// Ported from HypeLobbiesHD/ViceLite 0ca0ee1e8d26 (`fill_from_flights`:
// "forward fills across host flights"), adapted: chosen under the submission
// lock, gated on title memory, with a verify mode.
/// Whether a fill of upload memory that waits for flights in the air, because
/// one declares a write of its bytes, takes them now instead
/// (`VICTORY_FILL_FORWARD_FLIGHTS=1`; off by default). Only when the newest
/// thing in the air that writes any of them is a copy at its place that puts
/// all of them out of its list's upload memory (the source taken on the CPU at
/// its submission, [`Placed::prepare`]: what the card copies), nothing of its
/// own submission writes them ahead of the fill, and title memory holds those
/// very bytes now (else a store of the title's CPU, or through an alias, came
/// since, or the copy's bytes are not in title memory yet: the wait decides).
/// What the fill would read once the flights landed is then what the card put
/// there, which is those bytes; the copy itself stays in its list.
///
/// Why: the RT-on diner waits ~32 ms a frame (6 RT off) at one learned
/// 544-byte fill whose bytes the flight before puts with such a copy
/// (reports rt1-cost.md, rt1-fill2.md: 300 of 300 blocks join a full copy).
pub(super) fn flights_forwarding() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_FILL_FORWARD_FLIGHTS").is_some_and(|v| v == "1"))
}

/// `VICTORY_FILL_FORWARD_FLIGHTS_VERIFY=1` (off by default; wins over
/// [`flights_forwarding`]): the same fills are chosen and their bytes taken,
/// but they still wait; when each is done, what it reads is compared with
/// what it would have been given ([`verify_fill`], [`flights_line`]).
pub(super) fn flights_verifying() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_FILL_FORWARD_FLIGHTS_VERIFY").is_some_and(|v| v == "1"))
}

/// A list's fills [`forward_from_flights`] chose, until its next submission.
#[derive(Default)]
pub(super) struct Forwarded {
    /// Forwarded: the step, the title memory it read, the bytes it reads now
    /// (the step's source points at them).
    taken: Vec<(usize, usize, Box<[u8]>)>,
    /// Verifying: the step, the bytes it would have read, whether title
    /// memory held them when chosen.
    expected: Vec<(usize, Box<[u8]>, bool)>,
}

/// Why a fill that waits for flights was not forwarded ([`FLIGHT_WHY`]).
const NONE: usize = 0;
const WRITTEN: usize = 1;
const RUN: usize = 2;
const PARTIAL: usize = 3;
const NOT_UPLOAD: usize = 4;
const TITLE: usize = 5;
const AHEAD: usize = 6;
const TWICE: usize = 7;
const BIG: usize = 8;
const PICKED: usize = 9;
const WHY_NAMES: [&str; 10] = [
    "no copy in the air writes it",
    "written after the newest copy",
    "a step of ours after the newest copy",
    "the newest copy puts only part of it",
    "the newest copy is not out of upload memory",
    "title memory holds other bytes",
    "its own submission writes it ahead of it",
    "its list is named twice",
    "over 64 KiB",
    "VICTORY_PICKED_WRITES declares writes no step shows",
];
static FLIGHT_WHY: [std::sync::atomic::AtomicU64; 10] = [const { std::sync::atomic::AtomicU64::new(0) }; 10];

/// Since the last frame line: forwarded (or chosen, verifying), then matched
/// and mismatched with title memory agreeing when chosen, then without.
static FLIGHT_STATS: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];
const CHOSEN: usize = 0;
const MATCHED: usize = 1;
const MISMATCHED: usize = 2;

/// The newest of `writers` (in queue order) that writes any of
/// `[src, src + len)`: where its bytes stand in upload memory if it is a copy
/// at its place that puts all of them out of upload memory; else why not.
fn newest_put(writers: &[View], src: usize, len: usize) -> Result<usize, usize> {
    let end = src + len;
    let meets = |at: usize, n: usize| n > 0 && at < end && src < at + n;
    for view in writers.iter().rev() {
        match *view {
            View::Put { dst, len: n, from } if meets(dst, n) => {
                return match from {
                    _ if !(dst <= src && end <= dst + n) => Err(PARTIAL),
                    Some(from) => Ok(from + (src - dst)),
                    None => Err(NOT_UPLOAD),
                };
            }
            View::Writes { at, len: n } if meets(at, n) => return Err(WRITTEN),
            View::Run => return Err(RUN),
            _ => {}
        }
    }
    Err(NONE)
}

/// Whether title memory now (`None`: not all there) holds a copy's bytes.
fn agrees(title: Option<&[u8]>, copy: &[u8]) -> bool {
    title == Some(copy)
}

/// What in the air writes any of `targets` (in order, joined), in queue
/// order: each flight's lists' steps in order, then what of the flight no step
/// shows (read-backs, texture read-backs, our copies on the card; with no
/// lists, a flight of ours, all of it), then each bottom-of-pipe write. The
/// flights' declared writes are their lists' `GpuWrite` steps (but with
/// `VICTORY_PICKED_WRITES`, refused before this). Under the line's lock.
fn in_the_air(line: &Line, targets: &[(usize, usize)]) -> Vec<View> {
    let meets = |at: usize, n: usize| touches(targets, at, at.saturating_add(n));
    let mut out = Vec::new();
    for item in &line.line {
        if let Late::Run(flight) = item {
            for &k in &flight.order {
                let Some(list) = flight.lists.get(k) else {
                    out.push(View::Run);
                    continue;
                };
                for step in &list.host().deferred().copies {
                    let view = View::of(step);
                    let keep = match view {
                        View::Put { dst, len, .. } => meets(dst, len),
                        View::Writes { at, len } => meets(at, len),
                        View::Run => true,
                        View::Fill { .. } | View::Other => false,
                    };
                    if keep {
                        out.push(view);
                    }
                }
            }
        }
        let no_lists = matches!(item, Late::Run(f) if f.order.is_empty());
        for writer in card_steps::writers_in(std::slice::from_ref(item), |from, to| touches(targets, from, to)) {
            if no_lists || !matches!(writer.producer_kind(), "gpu_write" | "ordered_copy") {
                let (from, to) = writer.span();
                out.push(View::Writes { at: from, len: to - from });
            }
        }
    }
    out
}

/// [`flights_forwarding`] or [`flights_verifying`]: under the submission
/// lock, before anything looks at what the steps of `runs` read, the fills
/// that wait for flights in the air and can take their bytes now are chosen
/// (no flight joins the line meanwhile; one that lands leaves it, and then is
/// not found). Every submission first gives back what the lists' last one
/// was given: `late` (sent ahead) or not, a list may be submitted again.
pub(super) fn forward_from_flights(runs: &[&HostList], late: bool) {
    let verifying = flights_verifying();
    if !verifying && !flights_forwarding() {
        return;
    }
    // What was forwarded at a list's last submission reads title memory again.
    for list in runs {
        let deferred = &mut *list.deferred();
        let Deferred { copies, forwarded, .. } = deferred;
        for (i, src, _bytes) in forwarded.taken.drain(..) {
            if let Some(Step::Fill(_, at, ..)) = copies.get_mut(i) {
                *at = src;
            }
        }
        forwarded.expected.clear();
    }
    if !late {
        return;
    }
    let written = line().written.clone();
    if written.is_empty() {
        return;
    }
    let refused = |why: usize| FLIGHT_WHY[why].fetch_add(1, Ordering::Relaxed);
    let lists: Vec<usize> = runs.iter().map(|l| std::ptr::from_ref::<HostList>(l) as usize).collect();
    // Each: the run's place, the step's place, source, bytes.
    let mut fills = Vec::new();
    // What the submission writes ahead of each fill.
    let mut ahead: Vec<View> = Vec::new();
    for (k, list) in runs.iter().enumerate() {
        let twice = lists.iter().filter(|&&l| l == lists[k]).count() > 1;
        for (i, step) in list.deferred().copies.iter().enumerate() {
            match View::of(step) {
                View::Fill { src, len } if len > 0 && read_blocked(&written, src, len) => {
                    if twice {
                        refused(TWICE);
                    } else if len > fill_stage::MAX_FILL {
                        refused(BIG);
                    } else if newest_put(&ahead, src, len) != Err(NONE) {
                        refused(AHEAD);
                    } else {
                        fills.push((k, i, src, len));
                    }
                }
                view @ (View::Put { .. } | View::Writes { .. } | View::Run) => ahead.push(view),
                View::Fill { .. } | View::Other => {}
            }
        }
    }
    if fills.is_empty() {
        return;
    }
    if crate::picked::on() {
        FLIGHT_WHY[PICKED].fetch_add(fills.len() as u64, Ordering::Relaxed);
        return;
    }
    let mut targets = Vec::new();
    join_ranges(&mut targets, fills.iter().map(|&(_, _, src, len)| (src, src + len)));
    let mut chosen = Vec::with_capacity(fills.len());
    {
        let line = line();
        let air = in_the_air(&line, &targets);
        for &(k, i, src, len) in &fills {
            match newest_put(&air, src, len) {
                Ok(from) => {
                    let mut bytes = vec![0u8; len].into_boxed_slice();
                    // SAFETY: the upload memory of a list of a flight still in
                    // the line, `len` bytes there: a flight's lists are reset
                    // only once it has left the line ([`land`]), and this lock
                    // is held.
                    unsafe { std::ptr::copy_nonoverlapping(from as *const u8, bytes.as_mut_ptr(), len) };
                    chosen.push((k, i, src, bytes));
                }
                Err(why) => {
                    refused(why);
                }
            }
        }
    }
    for (k, i, src, bytes) in chosen {
        let mut now = vec![0u8; bytes.len()];
        let agreed = agrees(read_into(src as *const u8, &mut now).then_some(&now[..]), &bytes);
        let deferred = &mut *runs[k].deferred();
        if verifying {
            if !agreed {
                refused(TITLE);
            }
            deferred.forwarded.expected.push((i, bytes, agreed));
            FLIGHT_STATS[CHOSEN].fetch_add(1, Ordering::Relaxed);
            continue;
        }
        if !agreed {
            refused(TITLE);
            continue;
        }
        if let Some(Step::Fill(_, at, ..)) = deferred.copies.get_mut(i)
            && *at == src
        {
            *at = bytes.as_ptr() as usize;
            deferred.forwarded.taken.push((i, src, bytes));
            FLIGHT_STATS[CHOSEN].fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// [`flights_verifying`], as the fill at `step` of a list (reading `len`
/// bytes of title memory at `src`) is done after its wait: whether it reads
/// what it would have been given.
pub(super) fn verify_fill(forwarded: &Forwarded, step: usize, src: usize, len: usize) {
    let Some((_, expected, agreed)) = forwarded.expected.iter().find(|e| e.0 == step) else {
        return;
    };
    let mut now = vec![0u8; len];
    let readable = read_into(src as *const u8, &mut now);
    let same = readable && *now == **expected;
    let at = if same { MATCHED } else { MISMATCHED } + if *agreed { 0 } else { 2 };
    FLIGHT_STATS[at].fetch_add(1, Ordering::Relaxed);
    static LOGGED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if same || LOGGED.fetch_add(1, Ordering::Relaxed) >= 16 {
        return;
    }
    let offsets = differing(&now, expected);
    let shown: Vec<String> = offsets
        .iter()
        .take(8)
        .map(|&(from, to)| format!("+{from:#x}..+{to:#x} (forwarded {:02x?}, waited {:02x?})", &expected[from..to.min(from + 4)], &now[from..to.min(from + 4)]))
        .collect();
    tracing::warn!(
        "fill forward verify mismatch: {len} bytes at {src:#x} (step {step}){}; title memory held the copy's bytes when chosen: {agreed}; {} differing ranges: {}",
        if readable { "" } else { ", title memory not all there after the wait" },
        offsets.len(),
        shown.join(", ")
    );
}

/// The byte ranges (from, to) where `a` and `b` differ.
fn differing(a: &[u8], b: &[u8]) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for i in (0..a.len().min(b.len())).filter(|&i| a[i] != b[i]) {
        match out.last_mut() {
            Some(last) if last.1 == i => last.1 = i + 1,
            _ => out.push((i, i + 1)),
        }
    }
    out
}

/// The frame line's part for [`flights_forwarding`] / [`flights_verifying`]:
/// counts since the last one (about a second).
pub(super) fn flights_line() {
    let verifying = flights_verifying();
    if !verifying && !flights_forwarding() {
        return;
    }
    let [chosen, matched, mismatched, matched_refused, mismatched_refused] =
        [0, 1, 2, 3, 4].map(|i| FLIGHT_STATS[i].swap(0, Ordering::Relaxed));
    let why: Vec<String> = (0..WHY_NAMES.len())
        .filter_map(|i| {
            let n = FLIGHT_WHY[i].swap(0, Ordering::Relaxed);
            (n > 0).then(|| format!("{} {n}", WHY_NAMES[i]))
        })
        .collect();
    let why = if why.is_empty() { "none".to_string() } else { why.join(", ") };
    if verifying {
        let compared = matched + mismatched + matched_refused + mismatched_refused;
        tracing::info!(
            "fill forward verify: {matched} matched, {mismatched} mismatched (VICTORY_FILL_FORWARD_FLIGHTS_VERIFY=1: the fills VICTORY_FILL_FORWARD_FLIGHTS=1 would forward); \
             title memory held other bytes when chosen for {matched_refused} more that matched, {mismatched_refused} that mismatched; \
             {} chosen but not done on the CPU; not chosen: {why}",
            chosen.saturating_sub(compared)
        );
    } else {
        tracing::info!("fills forwarded across flights (VICTORY_FILL_FORWARD_FLIGHTS=1): {chosen}; not forwarded: {why}");
    }
}

/// [`newest_put`] and [`agrees`]: which fill takes the bytes of a copy in the
/// air, and which waits.
#[cfg(test)]
mod flight_tests {
    use super::{NONE, NOT_UPLOAD, PARTIAL, RUN, View, WRITTEN, agrees, differing, newest_put};

    fn put(dst: usize, len: usize, from: usize) -> View {
        View::Put { dst, len, from: Some(from) }
    }

    fn writes(at: usize, len: usize) -> View {
        View::Writes { at, len }
    }

    #[test]
    fn the_last_full_ordered_copy_is_taken() {
        // An older flight's copy, then a newer flight's: the newer one's bytes.
        let air = vec![put(0x1000, 0x220, 0x9000), View::Other, put(0x1000, 0x220, 0xa000)];
        assert_eq!(newest_put(&air, 0x1000, 0x220), Ok(0xa000));
        // A fill of part of what it puts, at its offset.
        assert_eq!(newest_put(&air, 0x1020, 0x20), Ok(0xa020));
        // Its own declared (ordered) write comes ahead of it in its list.
        let air = vec![writes(0x1000, 0x220), put(0x1000, 0x220, 0x9000)];
        assert_eq!(newest_put(&air, 0x1000, 0x220), Ok(0x9000));
        // Fills and reads in the air write nothing of title memory.
        let air = vec![put(0x1000, 0x220, 0x9000), View::Fill { src: 0x1000, len: 0x220 }, View::Other];
        assert_eq!(newest_put(&air, 0x1000, 0x220), Ok(0x9000));
        // Writes elsewhere leave it standing.
        let air = vec![put(0x1000, 0x220, 0x9000), writes(0x1220, 4), writes(0xffc, 4)];
        assert_eq!(newest_put(&air, 0x1000, 0x220), Ok(0x9000));
    }

    #[test]
    fn partial_copies_wait() {
        // The newest copy puts only part of the fill's bytes.
        let air = vec![put(0x1000, 0x220, 0x9000), put(0x1100, 0x20, 0xa000)];
        assert_eq!(newest_put(&air, 0x1000, 0x220), Err(PARTIAL));
        // A copy that ends short of the fill's end.
        assert_eq!(newest_put(&[put(0x1000, 0x200, 0x9000)], 0x1000, 0x220), Err(PARTIAL));
        // A full copy behind a partial one is the newest: taken.
        let air = vec![put(0x1100, 0x20, 0xa000), put(0x1000, 0x220, 0x9000)];
        assert_eq!(newest_put(&air, 0x1000, 0x220), Ok(0x9000));
        // Out of a host copy (shaders write the source), not upload memory.
        let air = vec![View::Put { dst: 0x1000, len: 0x220, from: None }];
        assert_eq!(newest_put(&air, 0x1000, 0x220), Err(NOT_UPLOAD));
        // Nothing in the air writes it.
        assert_eq!(newest_put(&[put(0x2000, 0x220, 0x9000)], 0x1000, 0x220), Err(NONE));
        assert_eq!(newest_put(&[], 0x1000, 0x220), Err(NONE));
    }

    #[test]
    fn interleaved_writes_wait() {
        // After the copy: a CPU buffer copy into it, a shader's declared write,
        // a read-back or bottom-of-pipe write (all `Writes`), one byte of it.
        for at in [0x1000, 0x121f, 0x10c0] {
            let air = vec![put(0x1000, 0x220, 0x9000), writes(at, 1)];
            assert_eq!(newest_put(&air, 0x1000, 0x220), Err(WRITTEN), "{at:#x}");
        }
        // A step of ours after it may write anything.
        let air = vec![put(0x1000, 0x220, 0x9000), View::Run];
        assert_eq!(newest_put(&air, 0x1000, 0x220), Err(RUN));
        // Ahead of the copy they are overwritten by it.
        let air = vec![View::Run, writes(0x1000, 0x220), put(0x1000, 0x220, 0x9000)];
        assert_eq!(newest_put(&air, 0x1000, 0x220), Ok(0x9000));
        // The fill's own submission ahead of it: anything there that writes
        // it, a copy too, is refused (the caller asks for exactly `NONE`).
        assert_ne!(newest_put(&[writes(0x1010, 4)], 0x1000, 0x220), Err(NONE));
        assert_ne!(newest_put(&[put(0x1000, 0x220, 0x9000)], 0x1000, 0x220), Err(NONE));
    }

    #[test]
    fn a_title_cpu_store_since_the_copy_waits() {
        let copy = [0x12u8, 0, 0, 0];
        assert!(agrees(Some(&[0x12, 0, 0, 0]), &copy));
        // The title's CPU (or an alias) stored another value since.
        assert!(!agrees(Some(&[0x34, 0, 0, 0]), &copy));
        // Title memory not all there.
        assert!(!agrees(None, &copy));
        assert_eq!(differing(&[1, 2, 3, 4, 5], &[1, 9, 9, 4, 0]), vec![(1, 3), (4, 5)]);
    }
}

#[cfg(test)]
mod tests {
    /// What copies with two sides cost to make (ignored: a measurement for
    /// `VICTORY_CARD_ALL`): buffers of 64 KiB on the card and in the PC's
    /// memory.
    #[test]
    #[ignore]
    fn small_buffers_cost() {
        let Some(host) = super::host() else {
            return;
        };
        const N: usize = 1000;
        let used = || host.video_memory().map_or(0, |m| m[1] >> 20);
        let before = used();
        let t = std::time::Instant::now();
        let card: Vec<_> = (0..N).map(|_| host.uav_buffer(1 << 16)).collect();
        let card_us = t.elapsed().as_micros() as f64 / N as f64;
        let after = used();
        let t = std::time::Instant::now();
        let pc: Vec<_> = (0..N).map(|_| host.shared_buffer(1 << 16)).collect();
        let pc_us = t.elapsed().as_micros() as f64 / N as f64;
        println!(
            "{N} buffers of 64 KiB: on the card {card_us:.0} us each, {} MB of its memory; in the PC's memory {pc_us:.0} us each",
            after.saturating_sub(before)
        );
        drop((card, pc));
    }
}

/// [`forwards`]: which fills take the bytes of a copy at its place ahead of
/// them, and which keep reading title memory.
#[cfg(test)]
mod forward_tests {
    use super::{View, forwards};

    fn put(dst: usize, len: usize, from: usize) -> View {
        View::Put { dst, len, from: Some(from) }
    }

    fn fill(src: usize, len: usize) -> View {
        View::Fill { src, len }
    }

    #[test]
    fn a_fill_behind_a_copy_takes_its_bytes() {
        let runs = vec![(false, vec![put(0x1000, 0xd0, 0x9000), View::Other, fill(0x1020, 0xb0)])];
        assert_eq!(forwards(&runs, |_, _| true), vec![(0, 2, 0x9020)]);
        // In a later list too.
        let runs = vec![(false, vec![put(0x1000, 0xd0, 0x9000)]), (false, vec![View::Other, fill(0x1000, 0xd0)])];
        assert_eq!(forwards(&runs, |_, _| true), vec![(1, 1, 0x9000)]);
    }

    #[test]
    fn fills_ahead_of_the_copy_keep_the_old_bytes() {
        let runs = vec![(false, vec![fill(0x1000, 0x20)]), (false, vec![fill(0x1040, 0x20), put(0x1000, 0xd0, 0x9000)])];
        assert!(forwards(&runs, |_, _| true).is_empty());
    }

    #[test]
    fn the_last_copy_ahead_of_the_fill_is_the_one_taken() {
        let runs = vec![(false, vec![put(0x1000, 0xd0, 0x9000), put(0x1000, 0xd0, 0xa000), fill(0x1010, 0x10)])];
        assert_eq!(forwards(&runs, |_, _| true), vec![(0, 2, 0xa010)]);
        // One that puts only part of the first leaves neither standing there.
        let runs = vec![(false, vec![put(0x1000, 0xd0, 0x9000), put(0x1080, 0x10, 0xa000), fill(0x1000, 0x10)])];
        assert!(forwards(&runs, |_, _| true).is_empty());
    }

    #[test]
    fn anything_that_may_change_the_bytes_leaves_the_fill_alone() {
        let alone = |steps: Vec<View>, twice: bool, blocked: bool| forwards(&[(twice, steps)], |_, _| blocked).is_empty();
        // A shader's declared write or a buffer copy in between.
        assert!(alone(vec![put(0x1000, 0xd0, 0x9000), View::Writes { at: 0x10cc, len: 4 }, fill(0x1000, 0xd0)], false, true));
        // A step of ours in between.
        assert!(alone(vec![put(0x1000, 0xd0, 0x9000), View::Run, fill(0x1000, 0xd0)], false, true));
        // A fill that reaches past the copy's bytes.
        assert!(alone(vec![put(0x1000, 0xd0, 0x9000), fill(0x1000, 0xe0)], false, true));
        // A copy that did not take its bytes on the CPU (out of a host copy).
        assert!(alone(vec![View::Put { dst: 0x1000, len: 0xd0, from: None }, fill(0x1000, 0xd0)], false, true));
        // A list named twice in the submission.
        assert!(alone(vec![put(0x1000, 0xd0, 0x9000), fill(0x1000, 0xd0)], true, true));
        // A fill that would not wait for flights: as before.
        assert!(alone(vec![put(0x1000, 0xd0, 0x9000), fill(0x1000, 0xd0)], false, false));
        // A write elsewhere leaves it standing.
        assert!(!alone(vec![put(0x1000, 0xd0, 0x9000), View::Writes { at: 0x10d0, len: 4 }, fill(0x1000, 0xd0)], false, true));
    }
}
