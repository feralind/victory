//! Provenance for indexed texture fingerprint mismatches.

use crate::descriptor::{self, View};
use std::{collections::VecDeque, sync::{Mutex, OnceLock}};

/// VICTORY_TEX_NOTICE_LOG=1 reports mismatches and records known writers. Default off.
pub fn log_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_TEX_NOTICE_LOG"))
}

/// VICTORY_TEX_NOTICE_GUARD=1 arms write guards for small placed indexed textures. Default off.
pub(crate) fn guard_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_TEX_NOTICE_GUARD"))
}

/// Prefer an existing GPU backing or a compatible GPU producer for indexed textures.
pub(crate) fn gpu_source_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_TEX_NOTICE_GPU_SOURCE"))
}

/// Make completed DirectStorage ranges due on the first indexed pass that sees them.
pub(crate) fn stream_complete_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_TEX_NOTICE_STREAM_COMPLETE"))
}

/// The backing of a shader view already resolved by a prior look.
pub(crate) fn known_gpu_source(view: &View) -> Option<crate::texture::IndexedGpuSource> {
    let resource = match view {
        View::Placed(false, words, desc) => {
            let address = u64::from(desc[10]) | u64::from(desc[11]) << 32;
            crate::resource::placed_known(address, words)?
        }
        View::Shader(resource, _) => *resource as crate::object::This,
        _ => return None,
    };
    crate::texture::indexed_gpu_source(resource)
}

#[derive(Clone, Copy)]
struct Write {
    start: usize,
    end: usize,
    ms: u64,
    kind: &'static str,
}

#[derive(Default)]
struct Rate {
    second: u64,
    emitted: u32,
    suppressed: u64,
}

impl Rate {
    fn admit(&mut self, ms: u64) -> Option<u64> {
        const PER_SECOND: u32 = 64;
        let second = ms / 1000;
        if self.second != second {
            self.second = second;
            self.emitted = 0;
        }
        if self.emitted == PER_SECOND {
            self.suppressed += 1;
            return None;
        }
        self.emitted += 1;
        Some(std::mem::take(&mut self.suppressed))
    }
}

static WRITES: Mutex<VecDeque<Write>> = Mutex::new(VecDeque::new());
static RATE: Mutex<Rate> = Mutex::new(Rate { second: 0, emitted: 0, suppressed: 0 });

/// A writer touched title memory, or is about to where its kind says so.
/// Keep a bounded history. Fault notices are at guard-block granularity.
pub(crate) fn note(at: usize, len: usize, kind: &'static str) {
    if !log_enabled() || len == 0 {
        return;
    }
    const CAPACITY: usize = 8192;
    let mut writes = WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let ms = crate::host::now_ms();
    let end = at.saturating_add(len);
    if let Some(last) = writes.back_mut()
        && last.kind == kind && last.ms == ms && last.start <= at && at <= last.end
    {
        last.end = end.max(last.end);
        return;
    }
    if writes.len() == CAPACITY {
        writes.pop_front();
    }
    writes.push_back(Write { start: at, end, ms, kind });
}

/// Latest observed overlapping write. Ranges are sorted by start and their
/// ends accumulate the maximum so far, including when ranges overlap.
fn latest(writes: &VecDeque<Write>, ranges: &[(usize, usize)]) -> Option<Write> {
    writes.iter().rev().copied().find(|w| {
        let n = ranges.partition_point(|&(start, _)| start < w.end);
        n != 0 && w.start < ranges[n - 1].1
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn mismatch(
    handle: Option<u64>, slot: u32, at: u64, len: u64, upload_ms: Option<u64>,
    frames_after_upload: u64, looks: u8, changed: u64,
) {
    let (now, admission) = {
        let mut rate = RATE.lock().unwrap_or_else(|e| e.into_inner());
        let now = crate::host::now_ms();
        (now, rate.admit(now))
    };
    let Some(suppressed) = admission else {
        return;
    };
    let (start, end) = (at as usize, at.saturating_add(len) as usize);
    let aliases = crate::inplace::shown_elsewhere(start, end);
    let blocks_shown_elsewhere = aliases.len();
    let mut ranges = vec![(start, end)];
    for (page, aliases) in aliases {
        let from = start.max(page) - page;
        let to = end.min(page + crate::watch::PAGE) - page;
        ranges.extend(aliases.into_iter().map(|alias| (alias + from, alias + to)));
    }
    ranges.sort_unstable();
    for i in 1..ranges.len() {
        ranges[i].1 = ranges[i].1.max(ranges[i - 1].1);
    }
    let writer = latest(&WRITES.lock().unwrap_or_else(|e| e.into_inner()), &ranges);
    let writer_age_ms = writer.map(|w| now.saturating_sub(w.ms));
    let writer_after_upload = writer.zip(upload_ms).map(|(w, t)| w.ms > t);
    let upload_age_ms = upload_ms.map(|ms| now.saturating_sub(ms));
    let view = handle.and_then(descriptor::view);
    let (view_kind, resource_desc, first_mip, view_address) = match &view {
        Some(View::Placed(false, words, desc)) => {
            let address = u64::from(desc[10]) | u64::from(desc[11]) << 32;
            // SAFETY: the placed record holds the ResourceDesc in these 56 bytes.
            let resource_desc = unsafe { words.as_ptr().cast::<crate::resource::ResourceDesc>().read_unaligned() };
            ("placed", Some(resource_desc), crate::resource::first_mip(desc), address)
        }
        Some(View::Shader(resource, desc)) => {
            let resource = *resource as crate::object::This;
            let (address, resource_desc) = crate::resource::texture_memory(resource)
                .map_or((0, None), |(memory, desc)| (memory as u64, Some(desc)));
            ("object", resource_desc, desc.as_ref().map_or(0, |d| crate::resource::first_mip(d)), address)
        }
        _ => ("unknown", None, 0, 0),
    };
    let gpu_source = view.as_ref().filter(|_| view_address == at).and_then(known_gpu_source);
    let [width, height, format, mips] = resource_desc.map_or([0; 4], |d| d.shape());
    tracing::warn!(
        slot, descriptor = format_args!("{:#x}", handle.unwrap_or(0)), view_kind,
        view_address = format_args!("{view_address:#x}"), ?gpu_source,
        address = format_args!("{at:#x}"), bytes = len, format, width, height, mips, first_mip,
        blocks_shown_elsewhere, mapped_view = crate::watch::readable_view(start),
        any_guard = crate::watch::guards_any(start, len as usize),
        last_writer = writer.map_or("unknown", |w| w.kind),
        last_writer_address = format_args!("{:#x}", writer.map_or(0, |w| w.start)),
        ?writer_age_ms, ?writer_after_upload, ?upload_age_ms,
        frames_after_upload, looks, changed, suppressed, "TEX_NOTICE: indexed texture fingerprint changed"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_recovers_after_every_burst() {
        let mut rate = Rate::default();
        for second in 0..10 {
            assert_eq!(rate.admit(second * 1000), Some(u64::from(second != 0)));
            for _ in 1..64 {
                assert_eq!(rate.admit(second * 1000 + 999), Some(0));
            }
            assert_eq!(rate.admit(second * 1000 + 999), None);
        }
    }

    #[test]
    fn picks_latest_overlapping_writer_at_either_view() {
        let writes = VecDeque::from([
            Write { start: 10, end: 20, ms: 1, kind: "cpu" },
            Write { start: 50, end: 60, ms: 2, kind: "xg" },
            Write { start: 60, end: 65, ms: 3, kind: "storage" },
        ]);
        assert_eq!(latest(&writes, &[(12, 20)]).map(|w| w.ms), Some(1));
        assert_eq!(latest(&writes, &[(12, 20), (55, 60)]).map(|w| w.ms), Some(2));
        assert!(latest(&writes, &[(20, 50)]).is_none());
    }
}
