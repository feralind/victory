//! Short, opt-in account-picker captures and a follow-up CPU write watch.

pub(crate) mod watch;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const DEFAULT_SECOND: u64 = 40;
const FRAMES: u8 = 3;
pub(crate) const BUFFER_BYTES: usize = 256;

struct Timer {
    start: Instant,
    after: Duration,
}

static TIMER: OnceLock<Timer> = OnceLock::new();
static DUMP: AtomicBool = AtomicBool::new(false);
static ACTIVE_FRAME: AtomicU64 = AtomicU64::new(0);
static CAPTURE: Mutex<Capture> = Mutex::new(Capture {
    left: FRAMES,
    frame: Frame {
        draws: Vec::new(),
        layers: Vec::new(),
    },
});

struct Capture {
    left: u8,
    frame: Frame,
}

#[derive(Default)]
struct Frame {
    draws: Vec<Draw>,
    layers: Vec<Layer>,
}

pub(crate) struct Draw {
    pub target: usize,
    pub over: bool,
    pub watch_target: Option<watch::Target>,
    pub text: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Layer {
    pub target: usize,
    pub source: usize,
    pub size: [u64; 2],
    pub target_size: [u64; 2],
}

fn parse_second(text: &str) -> Option<u64> {
    text.trim().parse().ok()
}

/// Called just before entering the title. Both diagnostics are off by default.
pub fn start(base: usize, size: usize) {
    let dump = std::env::var_os("VICTORY_UI_DUMP").is_some_and(|v| v == "1");
    let watch = watch::asked();
    if !dump && watch.is_none() {
        return;
    }
    let second = std::env::var("VICTORY_UI_DUMP_AT").ok().map_or(DEFAULT_SECOND, |value| {
        parse_second(&value).unwrap_or_else(|| {
            tracing::warn!(%value, default = DEFAULT_SECOND, "VICTORY_UI_DUMP_AT expects whole seconds");
            DEFAULT_SECOND
        })
    });
    TIMER.get_or_init(|| Timer {
        start: Instant::now(),
        after: Duration::from_secs(second),
    });
    // Automatic watches use the same draw snapshots and timer as UI_DUMP.
    if dump || matches!(&watch, Some(watch::Request::Auto(_))) {
        DUMP.store(true, Relaxed);
        tracing::info!(
            second,
            frames = FRAMES,
            cbv_bytes = BUFFER_BYTES,
            console = crate::console::current().name(),
            "UI_DUMP_WAIT"
        );
    }
    if let Some(request) = watch {
        watch::start(base, size, request, second);
    }
}

pub(super) fn due() -> bool {
    TIMER
        .get()
        .is_some_and(|timer| timer.start.elapsed() >= timer.after)
}

pub(crate) fn dump_on() -> bool {
    DUMP.load(Relaxed)
}

pub(crate) fn active_frame() -> u64 {
    ACTIVE_FRAME.load(Relaxed)
}

pub(crate) fn draw(frame: u64, draw: Draw) {
    let mut capture = CAPTURE.lock().unwrap_or_else(|e| e.into_inner());
    if frame == active_frame() {
        capture.frame.draws.push(draw);
    }
}

pub(crate) fn layer(frame: u64, layer: Layer) {
    let mut capture = CAPTURE.lock().unwrap_or_else(|e| e.into_inner());
    if frame == active_frame() && !capture.frame.layers.contains(&layer) {
        capture.frame.layers.push(layer);
    }
}

/// Called at the title's Present boundary, before any host-generated frames.
pub(crate) fn presented(frame: u64) {
    watch::presented(frame);
    if !dump_on() || !due() {
        return;
    }
    let (previous, finished, left) = {
        let mut capture = CAPTURE.lock().unwrap_or_else(|e| e.into_inner());
        if capture.left == 0 {
            return;
        }
        let previous = active_frame();
        if previous != 0 {
            capture.left -= 1;
        }
        let left = capture.left;
        ACTIVE_FRAME.store(if left == 0 { 0 } else { frame + 1 }, Relaxed);
        (previous, std::mem::take(&mut capture.frame), left)
    };
    if previous == 0 {
        tracing::info!(first_present = frame + 1, "UI_DUMP_BEGIN");
        return;
    }
    // The selected draw has consumed its constants for this recording interval.
    // Arm before control returns to the title for the next one.
    if let Some(auto) = watch::auto() {
        if let Some(target) = finished.draws.iter().find_map(|draw| draw.watch_target) {
            watch::select(auto, previous, target);
        } else if left == 0 {
            tracing::warn!(present = previous, shader_prefix = %auto.prefix, dword = auto.dword, "UI_WATCH_NO_MATCH");
        }
    }
    for layer in &finished.layers {
        tracing::info!(
            present = previous,
            source = format_args!("{:#x}", layer.source),
            source_size = ?layer.size,
            target = format_args!("{:#x}", layer.target),
            target_size = ?layer.target_size,
            "UI_DUMP_LAYER"
        );
    }
    let has_producers = finished
        .draws
        .iter()
        .any(|d| finished.layers.iter().any(|l| l.source == d.target));
    tracing::info!(
        present = previous,
        candidates = finished.draws.len(),
        layers = finished.layers.len(),
        fallback = !has_producers,
        "UI_DUMP_FRAME"
    );
    for (draw, sample) in finished.draws.into_iter().enumerate() {
        let role = if finished.layers.iter().any(|l| l.source == sample.target) {
            "layer"
        } else if sample.over {
            "over"
        } else if !has_producers {
            "candidate"
        } else {
            continue;
        };
        tracing::info!(present = previous, draw, role, state = %sample.text, "UI_DUMP_DRAW");
    }
    if left == 0 {
        DUMP.store(false, Relaxed);
        tracing::info!(last_present = previous, "UI_DUMP_END");
    }
}

#[cfg(test)]
mod tests {
    use super::parse_second;

    #[test]
    fn dump_time_is_whole_seconds() {
        assert_eq!(parse_second(" 40 "), Some(40));
        assert_eq!(parse_second("0"), Some(0));
        for bad in ["", "-1", "4.5", "40s", "18446744073709551616"] {
            assert_eq!(parse_second(bad), None, "{bad}");
        }
    }
}
