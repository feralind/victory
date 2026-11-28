//! Account-picker viewport probes, restricted to title allocations from XMem.

use super::{PAGE, Physical, SHOWN, physical};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::ops::Range;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_MAPPED, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ,
    PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_READONLY, PAGE_READWRITE,
    PAGE_WRITECOPY, VirtualQuery,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::core::BOOL;

const PAIR_BYTES: usize = 8;
const CONTEXT_BYTES: usize = 32;
const HIT_LIMIT: usize = 2000;
const CHUNK: usize = 1 << 20;
const HOST_PAGE: usize = 4096;

type Allocations = BTreeMap<usize, usize>;
static ALLOCATIONS: OnceLock<Mutex<Allocations>> = OnceLock::new();

/// XMem reservations and explicit XMem heap suballocations. Physical views
/// already have a live table, including private replacements and aliases.
pub(super) fn allocated(at: usize, len: usize) {
    if let Some(allocations) = ALLOCATIONS.get()
        && let Some(end) = at.checked_add(len)
        && at < end
    {
        allocations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(at, end);
    }
}

pub(super) fn release(at: usize, free: impl FnOnce() -> BOOL) -> BOOL {
    let Some(allocations) = ALLOCATIONS.get() else {
        return free();
    };
    let mut allocations = allocations.lock().unwrap_or_else(|e| e.into_inner());
    let result = free();
    if result != 0 {
        allocations.remove(&at);
    }
    result
}

#[derive(Debug, PartialEq, Eq)]
enum Selection {
    Scan,
    Addresses(BTreeSet<usize>),
}

fn parse_second(text: &str) -> Option<u64> {
    let second = text.trim();
    if second.is_empty() || !second.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    second.parse().ok()
}

fn parse_address(text: &str) -> Option<usize> {
    let hex = text.trim();
    let hex = hex
        .strip_prefix("0x")
        .or_else(|| hex.strip_prefix("0X"))
        .unwrap_or(hex);
    if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let at = usize::from_str_radix(hex, 16).ok()?;
    (at >= 0x10000 && at.checked_add(PAIR_BYTES).is_some()).then_some(at)
}

fn parse_poke(text: &str) -> Option<(u64, Selection)> {
    let (second, addresses) = text.split_once(':')?;
    let second = parse_second(second)?;
    let selection = if addresses.trim() == "scan" {
        Selection::Scan
    } else {
        Selection::Addresses(
            addresses
                .split(',')
                .map(parse_address)
                .collect::<Option<_>>()?,
        )
    };
    Some((second, selection))
}

fn setting<T>(name: &str, parse: impl FnOnce(&str) -> Option<T>, expected: &str) -> Option<T> {
    let value = std::env::var_os(name)?;
    let parsed = value.to_str().and_then(parse);
    if parsed.is_none() {
        tracing::warn!(name, expected, value = %value.to_string_lossy(), "UI_MEMORY_BAD_SETTING");
    }
    parsed
}

pub(crate) fn start() {
    let scan = setting("VICTORY_UI_SCAN", parse_second, "whole seconds");
    let mut poke = setting(
        "VICTORY_UI_POKE",
        parse_poke,
        "second:hex[,hex...] or second:scan",
    );
    if let Some((second, Selection::Scan)) = &poke
        && scan.is_none_or(|scan_second| scan_second > *second)
    {
        tracing::warn!("UI_POKE scan requires VICTORY_UI_SCAN at or before the poke second");
        poke = None;
    }
    if scan.is_none() && poke.is_none() {
        return;
    }
    let allocations = ALLOCATIONS.get_or_init(Default::default);
    let start = Instant::now();
    if let Some(second) = scan {
        tracing::info!(second, hit_limit = HIT_LIMIT, "UI_SCAN_WAIT");
    }
    if let Some((second, selection)) = &poke {
        let mode = if matches!(selection, Selection::Scan) {
            "scan"
        } else {
            "addresses"
        };
        tracing::info!(second, mode, "UI_POKE_WAIT");
    }
    if let Err(error) = std::thread::Builder::new()
        .name("victory-ui-scan".into())
        .spawn(move || {
            let mut hits = Vec::new();
            // Explicit pokes can be scheduled before or after the scan.
            if let Some((second, Selection::Addresses(addresses))) = &poke
                && scan.is_some_and(|scan_second| *second < scan_second)
            {
                wait(start, *second);
                poke_at(*second, start, allocations, Some(addresses), Vec::new());
                poke = None;
            }
            if let Some(second) = scan {
                wait(start, second);
                hits = scan_at(
                    second,
                    start,
                    allocations,
                    matches!(&poke, Some((_, Selection::Scan))),
                );
            }
            if let Some((second, selection)) = poke {
                wait(start, second);
                match selection {
                    Selection::Scan => poke_at(second, start, allocations, None, hits),
                    Selection::Addresses(addresses) => {
                        poke_at(second, start, allocations, Some(&addresses), hits)
                    }
                }
            }
        })
    {
        tracing::warn!(%error, "UI_MEMORY_THREAD_FAILED");
    }
}

fn wait(start: Instant, second: u64) {
    std::thread::sleep(Duration::from_secs(second).saturating_sub(start.elapsed()));
}

const fn pair(a: u32, b: u32) -> u64 {
    a as u64 | ((b as u64) << 32)
}

const fn floats(a: f32, b: f32) -> u64 {
    pair(a.to_bits(), b.to_bits())
}

const DIM_U32: u64 = pair(3840, 2160);
const DIM_F32: u64 = floats(3840.0, 2160.0);
const RECIP: u64 = floats(1.0 / 3840.0, 1.0 / 2160.0);
const RECIP2: u64 = floats(2.0 / 3840.0, 2.0 / 2160.0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pattern {
    U32,
    F32,
    RecipF32,
    Recip2F32,
}

impl Pattern {
    fn classify(bits: u64) -> Option<Self> {
        match bits {
            DIM_U32 => Some(Self::U32),
            DIM_F32 => Some(Self::F32),
            RECIP => Some(Self::RecipF32),
            RECIP2 => Some(Self::Recip2F32),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::U32 => "u32",
            Self::F32 => "f32",
            Self::RecipF32 => "recip_f32",
            Self::Recip2F32 => "recip2_f32",
        }
    }

    fn replacement(self) -> u64 {
        match self {
            Self::U32 => pair(1920, 1080),
            Self::F32 => floats(1920.0, 1080.0),
            Self::RecipF32 => floats(1.0 / 1920.0, 1.0 / 1080.0),
            Self::Recip2F32 => floats(2.0 / 1920.0, 2.0 / 1080.0),
        }
    }
}

#[derive(Clone, Copy)]
struct Hit {
    at: usize,
    allocation: usize,
    kind: Pattern,
}

fn query(at: usize) -> Option<MEMORY_BASIC_INFORMATION> {
    let mut info = MEMORY_BASIC_INFORMATION::default();
    // SAFETY: the query fills only the local record.
    let found = unsafe { VirtualQuery(at as *const c_void, &mut info, size_of_val(&info)) };
    (found != 0).then_some(info)
}

fn readable(info: &MEMORY_BASIC_INFORMATION) -> bool {
    info.State == MEM_COMMIT
        && matches!(info.Type, MEM_PRIVATE | MEM_MAPPED)
        && info.Protect & PAGE_GUARD == 0
        && matches!(
            info.Protect & 0xff,
            PAGE_READONLY
                | PAGE_READWRITE
                | PAGE_WRITECOPY
                | PAGE_EXECUTE_READ
                | PAGE_EXECUTE_READWRITE
                | PAGE_EXECUTE_WRITECOPY
        )
}

fn writable(info: &MEMORY_BASIC_INFORMATION) -> bool {
    readable(info)
        && matches!(
            info.Protect & 0xff,
            PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY
        )
}

fn region_end(info: &MEMORY_BASIC_INFORMATION) -> usize {
    (info.BaseAddress as usize).saturating_add(info.RegionSize)
}

fn read(at: usize, out: &mut [u8]) -> usize {
    let mut copied = 0;
    // SAFETY: the output is our initialized buffer. The kernel copies from
    // the source address and reports any short read caused by a mapping race.
    unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            at as *const c_void,
            out.as_mut_ptr().cast(),
            out.len(),
            &mut copied,
        );
    }
    copied.min(out.len())
}

fn read_pair(at: usize) -> Option<u64> {
    let mut bytes = [0; PAIR_BYTES];
    (read(at, &mut bytes) == PAIR_BYTES).then(|| u64::from_le_bytes(bytes))
}

fn title_spans(allocations: &Mutex<Allocations>) -> Vec<Range<usize>> {
    let mut spans: Vec<_> = allocations
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(&start, &end)| start..end)
        .collect();
    spans.extend(
        physical()
            .views
            .iter()
            .map(|(&start, &(size, _))| start..start + size),
    );
    spans.sort_unstable_by_key(|span| span.start);

    // A private replacement or view can overlap another tracked reservation.
    // Join overlapping or adjacent spans. The scan still checks AllocationBase
    // before matching a pair that crosses a region boundary.
    let mut merged: Vec<Range<usize>> = Vec::new();
    for span in spans {
        if let Some(previous) = merged.last_mut()
            && span.start <= previous.end
        {
            previous.end = previous.end.max(span.end);
        } else {
            merged.push(span);
        }
    }
    merged
}

fn matching_pairs(bytes: &[u8]) -> impl Iterator<Item = (usize, Pattern)> + '_ {
    bytes
        .windows(PAIR_BYTES)
        .enumerate()
        .filter_map(|(offset, pair)| {
            Some((
                offset,
                Pattern::classify(u64::from_le_bytes(pair.try_into().ok()?))?,
            ))
        })
}

fn scan_at(second: u64, start: Instant, allocations: &Mutex<Allocations>, keep: bool) -> Vec<Hit> {
    tracing::info!(
        second,
        elapsed_ms = start.elapsed().as_millis() as u64,
        "UI_SCAN_BEGIN"
    );
    let began = Instant::now();
    let spans = title_spans(allocations);
    let mut buffer = vec![0; CHUNK + PAIR_BYTES - 1];
    let mut retained = Vec::new();
    let (mut total, mut bytes, mut unreadable) = (0, 0, 0);
    for span in &spans {
        let (mut at, mut carry, mut allocation) = (span.start, 0, 0);
        while at < span.end {
            let Some(info) = query(at) else { break };
            let end = region_end(&info).min(span.end);
            if end <= at {
                break;
            }
            if !readable(&info) {
                at = end;
                carry = 0;
                continue;
            }
            if info.AllocationBase as usize != allocation {
                allocation = info.AllocationBase as usize;
                carry = 0;
            }
            while at < end {
                let want = (end - at).min(CHUNK);
                let mut copied = read(at, &mut buffer[carry..carry + want]);
                if copied == 0 && want > HOST_PAGE {
                    let page = HOST_PAGE - at % HOST_PAGE;
                    copied = read(at, &mut buffer[carry..carry + page]);
                }
                if copied == 0 {
                    at = (at + HOST_PAGE - at % HOST_PAGE).min(end);
                    carry = 0;
                    unreadable += 1;
                    continue;
                }
                let len = carry + copied;
                for (offset, kind) in matching_pairs(&buffer[..len]) {
                    let hit = Hit {
                        at: at - carry + offset,
                        allocation,
                        kind,
                    };
                    if total < HIT_LIMIT {
                        log_hit(hit, &buffer[..len], offset, &info);
                    }
                    total += 1;
                    if keep && matches!(kind, Pattern::U32 | Pattern::F32) {
                        retained.push(hit);
                    }
                }
                carry = len.min(PAIR_BYTES - 1);
                buffer.copy_within(len - carry..len, 0);
                at += copied;
                bytes += copied;
            }
        }
    }
    tracing::info!(
        second,
        spans = spans.len(),
        bytes,
        hits = total,
        logged = total.min(HIT_LIMIT),
        omitted = total.saturating_sub(HIT_LIMIT),
        poke_candidates = retained.len(),
        read_fail_pages = unreadable,
        duration_ms = began.elapsed().as_millis() as u64,
        "UI_SCAN_END"
    );
    retained
}

fn log_hit(hit: Hit, scanned: &[u8], offset: usize, info: &MEMORY_BASIC_INFORMATION) {
    let flank = (CONTEXT_BYTES - PAIR_BYTES) / 2;
    let start = offset
        .saturating_sub(flank)
        .min(scanned.len().saturating_sub(CONTEXT_BYTES));
    let context = &scanned[start..(start + CONTEXT_BYTES).min(scanned.len())];
    let first = hit.at - (offset - start);
    tracing::info!(
        addr = format_args!("{:#x}", hit.at),
        kind = hit.kind.name(),
        allocation = format_args!("{:#x}", hit.allocation),
        region = format_args!("{:#x}+{:#x}", info.BaseAddress as usize, info.RegionSize),
        mem_type = if info.Type == MEM_MAPPED {
            "mapped"
        } else {
            "private"
        },
        protect = format_args!("{:#x}", info.Protect),
        context_at = format_args!("{first:#x}"),
        context = format_args!("{:02x?}", context),
        "UI_SCAN_HIT"
    );
}

/// Return the allocation base if all eight bytes lie in accessible pages
/// of one allocation. A pair can straddle two protection regions.
fn eligible(at: usize, permitted: fn(&MEMORY_BASIC_INFORMATION) -> bool) -> Option<usize> {
    let end = at.checked_add(PAIR_BYTES)?;
    let first = query(at)?;
    if !permitted(&first) {
        return None;
    }
    let next = region_end(&first);
    if end > next {
        let second = query(next)?;
        if second.AllocationBase != first.AllocationBase
            || !permitted(&second)
            || end > region_end(&second)
        {
            return None;
        }
    }
    Some(first.AllocationBase as usize)
}

fn skip(at: usize, reason: &str) {
    tracing::info!(addr = format_args!("{at:#x}"), reason, "UI_POKE_SKIP");
}

fn explicit_hits(allocations: &Mutex<Allocations>, addresses: &BTreeSet<usize>) -> Vec<Hit> {
    let spans = title_spans(allocations);
    addresses
        .iter()
        .filter_map(|&at| {
            let i = spans.partition_point(|span| span.start <= at);
            if i == 0 || spans[i - 1].end < at + PAIR_BYTES {
                skip(at, "outside_title_ranges");
                return None;
            }
            let Some(allocation) = eligible(at, readable) else {
                skip(at, "unreadable");
                return None;
            };
            let Some(kind) = read_pair(at).and_then(Pattern::classify) else {
                skip(at, "no_matching_pair");
                return None;
            };
            Some(Hit {
                at,
                allocation,
                kind,
            })
        })
        .collect()
}

fn poke_at(
    second: u64,
    start: Instant,
    allocations: &Mutex<Allocations>,
    addresses: Option<&BTreeSet<usize>>,
    hits: Vec<Hit>,
) {
    let candidates = addresses.map_or(hits.len(), BTreeSet::len);
    tracing::info!(
        second,
        elapsed_ms = start.elapsed().as_millis() as u64,
        candidates,
        "UI_POKE_BEGIN"
    );
    let hits = addresses.map_or_else(|| hits, |addresses| explicit_hits(allocations, addresses));
    let written = hits
        .into_iter()
        .filter(|&hit| poke_one(allocations, hit))
        .count();
    tracing::info!(
        second,
        written,
        skipped = candidates - written,
        "UI_POKE_END"
    );
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtWriteVirtualMemory(
        process: *mut c_void,
        base: *mut c_void,
        buffer: *const c_void,
        len: usize,
        written: *mut usize,
    ) -> i32;
}

/// Follow overlapping title ranges until the whole pair is accounted for.
/// The locks keep tracked releases and XMem remaps out during the write.
fn owned(allocations: &Allocations, views: &Physical, at: usize, end: usize) -> bool {
    let mut cursor = at;
    while cursor < end {
        let allocation_end = allocations
            .range(..=cursor)
            .next_back()
            .map_or(cursor, |(_, &end)| end);
        let view_end = views
            .views
            .range(..=cursor)
            .next_back()
            .map_or(cursor, |(&base, &(len, _))| base + len);
        let next = allocation_end.max(view_end);
        if next <= cursor {
            return false;
        }
        cursor = next;
    }
    true
}

fn poke_one(allocations: &Mutex<Allocations>, hit: Hit) -> bool {
    let Hit {
        at,
        allocation,
        kind,
    } = hit;
    let views = physical();
    let tracked = allocations.lock().unwrap_or_else(|e| e.into_inner());
    if !owned(&tracked, &views, at, at + PAIR_BYTES) {
        skip(at, "outside_title_ranges");
        return false;
    }
    if eligible(at, writable) != Some(allocation) {
        skip(at, "unwritable_or_allocation_changed");
        return false;
    }
    let Some(before) = read_pair(at) else {
        skip(at, "unreadable");
        return false;
    };
    if Pattern::classify(before) != Some(kind) {
        skip(at, "pair_changed");
        return false;
    }
    let replacement = kind.replacement().to_le_bytes();
    let mut written = 0;
    // SAFETY: the source and count are local. This kernel call leaves page
    // protections alone and can fail if this range stops being writable.
    let status = unsafe {
        NtWriteVirtualMemory(
            GetCurrentProcess(),
            at as *mut c_void,
            replacement.as_ptr().cast(),
            replacement.len(),
            &mut written,
        )
    };
    let after = read_pair(at);
    let touched = aliases(&views, at, written.min(PAIR_BYTES));
    drop(tracked);
    drop(views);
    for (addr, len) in touched {
        victory_gpu::kernel_will_write(addr, len);
    }
    let verified = status >= 0 && written == PAIR_BYTES && after == Some(kind.replacement());
    tracing::info!(
        addr = format_args!("{at:#x}"),
        kind = kind.name(),
        before = format_args!("{before:016x}"),
        after = format_args!("{after:016x?}"),
        status = format_args!("{:#x}", status as u32),
        written,
        verified,
        "UI_POKE_WRITE"
    );
    verified
}

/// Tell the renderer where a kernel write changed title bytes. It can have
/// a cached copy through a different view of the same physical page.
fn aliases(views: &Physical, start: usize, len: usize) -> Vec<(usize, usize)> {
    let mut touched = Vec::new();
    if len != 0 {
        touched.push((start, len));
    }
    let mut at = start;
    let shown = SHOWN.read().unwrap_or_else(|e| e.into_inner());
    while at < start + len {
        let offset = at % PAGE;
        let count = (PAGE - offset).min(start + len - at);
        if let Some(slice) = views.slice_at(at) {
            touched.extend(
                shown
                    .at(&slice)
                    .into_iter()
                    .map(|(base, _)| (base + offset, count))
                    .filter(|&(other, _)| other != at),
            );
        }
        at += count;
    }
    touched
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_protection_excludes_read_only_and_guarded_regions() {
        let mut info = MEMORY_BASIC_INFORMATION {
            State: MEM_COMMIT,
            Type: MEM_MAPPED,
            Protect: PAGE_READONLY,
            ..Default::default()
        };
        assert!(readable(&info));
        assert!(!writable(&info));
        info.Protect = PAGE_READWRITE | PAGE_GUARD;
        assert!(!readable(&info));
        assert!(!writable(&info));
        info.Protect = PAGE_READWRITE;
        assert!(writable(&info));
        info.State = 0;
        assert!(!writable(&info));
    }

    #[test]
    fn parses_schedule_and_hex_addresses() {
        assert_eq!(parse_second(" 40 "), Some(40));
        assert_eq!(parse_poke("42: scan"), Some((42, Selection::Scan)));
        assert_eq!(
            parse_poke(" 42 : 0X2575dca0,2575dca4,0x2575dca0 "),
            Some((
                42,
                Selection::Addresses(BTreeSet::from([0x2575dca0, 0x2575dca4]))
            ))
        );
        for bad in [
            "",
            "-1:scan",
            "1.5:scan",
            "42:",
            "42:0xzz",
            "42:0xffff",
            "42:+20000",
            "42:0xffffffffffffffff",
            "42:0x20000,",
            "42:scan,0x20000",
            "18446744073709551616:scan",
        ] {
            assert_eq!(parse_poke(bad), None, "{bad}");
        }
    }

    #[test]
    fn matches_little_endian_pairs_at_any_alignment() {
        let pairs = [DIM_U32, DIM_F32, RECIP, RECIP2];
        let kinds = [
            Pattern::U32,
            Pattern::F32,
            Pattern::RecipF32,
            Pattern::Recip2F32,
        ];
        let mut bytes = vec![0xff; 3];
        for bits in pairs {
            bytes.extend(bits.to_le_bytes());
        }
        assert_eq!(
            matching_pairs(&bytes).collect::<Vec<_>>(),
            kinds
                .into_iter()
                .enumerate()
                .map(|(i, kind)| (3 + PAIR_BYTES * i, kind))
                .collect::<Vec<_>>()
        );
        assert_eq!(matching_pairs(&DIM_U32.to_le_bytes()[..7]).count(), 0);
        assert_eq!(Pattern::classify(pair(2160, 3840)), None);
        assert_eq!(Pattern::classify(RECIP2 ^ (1 << 32)), None);
    }

    #[test]
    fn rewrites_each_representation() {
        assert_eq!(Pattern::U32.replacement(), pair(1920, 1080));
        assert_eq!(Pattern::F32.replacement(), floats(1920.0, 1080.0));
        assert_eq!(Pattern::RecipF32.replacement(), RECIP2);
        assert_eq!(
            Pattern::Recip2F32.replacement(),
            floats(2.0 / 1920.0, 2.0 / 1080.0)
        );
    }
}
