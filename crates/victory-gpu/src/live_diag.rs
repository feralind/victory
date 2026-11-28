use std::collections::VecDeque;
use std::fmt::{self, Write};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{OnceLock, mpsc};
use std::time::{Duration, Instant};

use crate::host::Host;

macro_rules! metrics {
    (times { $($time:ident => $tname:literal),+ $(,)? }
     counts { $($count:ident => $cname:literal),+ $(,)? }) => {
        #[derive(Clone, Copy)]
        pub(crate) enum Cost { $($time,)+ $($count,)+ End }
        const NAMES: [&str; Cost::End as usize] = [$($tname,)+ $($cname,)+];
        const TIMES: usize = [$(Cost::$time),+].len();
    };
}
metrics! {
    times {
        Pipeline => "pso_wait_ms",
        Shader => "shader_ms",
        Record => "list_record_ms",
        Close => "list_close_ms",
        CloseWait => "list_close_wait_ms",
        HeapScan => "heap_scan_ms",
        Descriptors => "descriptor_wait_ms",
        Flight => "flight_wait_ms",
        SettleSync => "settle_sync_ms",
        SettleRead => "settle_read_ms",
        RelayIdle => "relay_idle_ms",
        RelayFetch => "relay_fetch_ms",
        Readback => "readback_ms",
        Fill => "upload_fill_ms",
        CardSteps => "card_steps_cpu_ms",
        TextureRefresh => "texture_refresh_ms",
        TextureUpload => "texture_upload_cpu_ms",
        Resident => "residency_ms",
        PresentJoin => "present_join_ms",
        Submit => "submit_prepare_ms",
        GpuWait => "gpu_wait_ms",
        FrameGen => "fg_prepare_ms",
    }
    counts {
        Dropped => "skipped",
        PendingDrop => "skipped_pending",
        Settles => "settles",
        FillCount => "upload_fills",
        CardFill => "card_fills",
        CardCopy => "card_copies",
        CardRefused => "card_refused",
        TextureUploads => "texture_uploads",
        ResidentCount => "residency_events",
        VramRefused => "vram_refused",
        BudgetChanged => "vram_budget_changes",
    }
}

const METRICS: usize = NAMES.len();
const BANKS: usize = 32;
const HISTORY: usize = 120;

struct Settings {
    spike_ms: Option<f64>,
    live: bool,
    key: Option<u32>,
    recent_frames: bool,
    fg_requested: bool,
}

fn settings() -> &'static Settings {
    static SETTINGS: OnceLock<Settings> = OnceLock::new();
    SETTINGS.get_or_init(|| {
        // VICTORY_SPIKE_EXPLAIN=<ms>: explain slow real presents. Off when unset.
        let spike_ms = std::env::var("VICTORY_SPIKE_EXPLAIN")
            .ok()
            .and_then(|value| {
                let ms = value
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|x| x.is_finite() && *x > 0.0);
                if ms.is_none() {
                    tracing::warn!("VICTORY_SPIKE_EXPLAIN expects positive milliseconds");
                }
                ms
            });
        // VICTORY_LIVE=1 enables a one-second summary. Defaults to the spike switch.
        let live = std::env::var("VICTORY_LIVE").map_or(spike_ms.is_some(), |v| v.trim() == "1");
        // VICTORY_MARK_KEY=F1 through F24 or off. Defaults to F9 with spikes.
        let key = match std::env::var("VICTORY_MARK_KEY") {
            Ok(value) if value.trim().eq_ignore_ascii_case("off") || value.trim() == "0" => None,
            Ok(value) => {
                let key = value.trim().to_ascii_uppercase();
                let number = key.strip_prefix('F').and_then(|n| n.parse::<u32>().ok());
                if let Some(n @ 1..=24) = number {
                    Some(0x70 + n - 1)
                } else {
                    tracing::warn!("VICTORY_MARK_KEY expects F1 through F24 or off");
                    None
                }
            }
            Err(_) => spike_ms.map(|_| 0x78),
        };
        let recent_frames = cfg!(feature = "diagnostics")
            && key.is_some()
            && std::env::var_os("VICTORY_RECORD").is_some_and(|v| !v.is_empty());
        let fg_requested = cfg!(feature = "diagnostics")
            && matches!(
                std::env::var("VICTORY_FIDELITYFX_FRAMEGEN").as_deref(),
                Ok("1" | "4")
            );
        Settings {
            spike_ms,
            live,
            key,
            recent_frames,
            fg_requested,
        }
    })
}

pub(super) fn mark_key() -> Option<u32> {
    settings().key
}

#[inline]
pub(crate) fn on() -> bool {
    let s = settings();
    s.spike_ms.is_some() || s.live || s.recent_frames
}

#[repr(align(64))]
struct Bank([AtomicU64; METRICS]);

static TOTALS: [Bank; BANKS] = [const { Bank([const { AtomicU64::new(0) }; METRICS]) }; BANKS];
static THREADS: AtomicUsize = AtomicUsize::new(0);
thread_local! {
    static BANK: &'static Bank = &TOTALS[THREADS.fetch_add(1, Relaxed) % BANKS];
}

/// Times are nanoseconds and event counts are integers. Each thread writes
/// to its own bank until the fixed bank count wraps.
#[inline]
pub(crate) fn add(cost: Cost, value: u64) {
    if on() {
        BANK.with(|bank| bank.0[cost as usize].fetch_add(value, Relaxed));
    }
}

#[inline]
pub(crate) fn time(cost: Cost, duration: Duration) {
    add(cost, duration.as_nanos() as u64);
}

pub(crate) struct Timer(Cost, Option<Instant>);

impl Drop for Timer {
    fn drop(&mut self) {
        if let Some(started) = self.1 {
            time(self.0, started.elapsed());
        }
    }
}

#[inline]
pub(crate) fn timer(cost: Cost) -> Timer {
    Timer(cost, on().then(Instant::now))
}

#[derive(Clone, Copy)]
struct Breakdown([u64; METRICS]);

impl Default for Breakdown {
    fn default() -> Self {
        Self([0; METRICS])
    }
}

impl Breakdown {
    fn take() -> Self {
        let mut frame = Self::default();
        for bank in &TOTALS[..THREADS.load(Relaxed).min(BANKS)] {
            for (total, pending) in frame.0.iter_mut().zip(&bank.0) {
                *total += pending.swap(0, Relaxed);
            }
        }
        frame
    }

    fn accumulate(&mut self, frame: Self) {
        for (total, current) in self.0.iter_mut().zip(frame.0) {
            *total += current;
        }
    }

    fn top(&self, frames: usize) -> [String; 3] {
        let mut stages: [usize; TIMES] = std::array::from_fn(|i| i);
        // Equal totals have a stable schema order and empty slots use "-".
        let ranked = |i| {
            // The settle and close subfields are already counted by their
            // parent, and waiting with no relay work is time spent idle.
            if [
                Cost::CloseWait,
                Cost::SettleSync,
                Cost::SettleRead,
                Cost::RelayIdle,
            ]
            .iter()
            .any(|&cost| cost as usize == i)
            {
                0
            } else {
                self.0[i]
            }
        };
        stages.sort_unstable_by_key(|&i| (std::cmp::Reverse(ranked(i)), i));
        std::array::from_fn(|rank| {
            let i = stages[rank];
            if ranked(i) == 0 {
                "-".into()
            } else {
                format!(
                    "{}:{:.3}",
                    NAMES[i],
                    self.0[i] as f64 / (1e6 * frames as f64)
                )
            }
        })
    }
}

#[derive(Clone, Copy)]
pub(super) struct Sample {
    frame: u64,
    interval: Duration,
    breakdown: Breakdown,
    pending_pso: u64,
    fg: &'static str,
    vram: Option<(u64, u64)>,
    camera: Option<[f32; 3]>,
}

impl fmt::Display for Sample {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "frame={} total_ms={:.3}", self.frame, ms(self.interval))?;
        for (i, name) in NAMES.iter().enumerate() {
            let value = self.breakdown.0[i];
            if i < TIMES {
                write!(f, " {name}={:.3}", value as f64 / 1e6)?;
            } else {
                write!(f, " {name}={value}")?;
            }
        }
        write!(f, " pending_pso={} fg={}", self.pending_pso, self.fg)?;
        if let Some((used, budget)) = self.vram {
            write!(f, " vram_used_bytes={used} vram_budget_bytes={budget}")?;
        } else {
            f.write_str(" vram_used_bytes=na vram_budget_bytes=na")?;
        }
        if let Some([x, y, z]) = self.camera.filter(|p| p.iter().all(|v| v.is_finite())) {
            write!(f, " area=na camera={x:.3},{y:.3},{z:.3}")
        } else {
            f.write_str(" area=na camera=na")
        }
    }
}

pub(super) fn write_history(
    file: &mut impl std::io::Write,
    frames: &[Sample],
) -> std::io::Result<()> {
    let mut lines = String::new();
    for sample in frames {
        let _ = writeln!(lines, "FRAME v=1 {sample}");
    }
    file.write_all(lines.as_bytes())
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1e3
}

#[derive(Default)]
struct Window {
    intervals: Vec<Duration>,
    work: Breakdown,
    armed: u64,
}

impl Window {
    fn push(&mut self, interval: Duration, work: Breakdown, armed: bool) {
        self.intervals.push(interval);
        self.work.accumulate(work);
        self.armed += u64::from(armed);
    }

    fn line(&mut self, frame: u64, elapsed: Duration) -> String {
        let n = self.intervals.len();
        let seconds = elapsed.as_secs_f64();
        let p99 = if n == 0 {
            "na".into()
        } else {
            let rank = (n * 99).div_ceil(100) - 1;
            format!("{:.3}", ms(*self.intervals.select_nth_unstable(rank).1))
        };
        let [a, b, c] = self.work.top(n);
        let real = n as f64 / seconds;
        let generated = self.armed as f64 / seconds;
        let line = format!(
            "LIVE v=1 frame={frame} frames={n} seconds={seconds:.3} real_fps={real:.2} gen_fps_est={generated:.2} p99_ms={p99} top1={a} top2={b} top3={c}",
        );
        self.intervals.clear();
        self.work = Breakdown::default();
        self.armed = 0;
        line
    }
}

type LiveSample = (Instant, u64, Duration, Breakdown, bool);

fn live_window(from: mpsc::Receiver<LiveSample>, mut since: Instant, mut frame: u64) {
    victory_core::scheduling::background_worker();
    let mut window = Window::default();
    let mut previous = crate::host::upload_counters();
    let mut report = |window: &mut Window, frame, elapsed| {
        let current = crate::host::upload_counters();
        let [upload, shared, list, hits, resident, resident_us, mapped, mapped_us] =
            std::array::from_fn(|i| current[i] - previous[i]);
        previous = current;
        let frames = window.intervals.len();
        let fills = crate::host::fill_narrow::live_fields(frames);
        let fill_stage = crate::host::fill_stage::live_fields(frames);
        tracing::info!(
            "{} upload_allocs={upload} shared_allocs={shared} list_upload_allocs={list} upload_pool_hits={hits} \
             make_resident_calls={resident} make_resident_ms={:.3} mapped_waits={mapped} mapped_wait_ms={:.3} {fills}{fill_stage}",
            window.line(frame, elapsed),
            resident_us as f64 / 1_000.0,
            mapped_us as f64 / 1_000.0,
        );
    };
    loop {
        let mut now = Instant::now();
        let until = since + Duration::from_secs(1);
        match from.recv_timeout(until.saturating_duration_since(now)) {
            Ok((at, latest, interval, work, armed)) => {
                // Put a present in the window containing its completion,
                // even if the logging thread was briefly behind.
                if at >= until {
                    report(&mut window, frame, at - since);
                    since = at;
                }
                window.push(interval, work, armed);
                frame = latest;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                now = Instant::now();
                report(&mut window, frame, now - since);
                since = now;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

#[derive(Default)]
pub(super) struct Meter {
    last: Option<Instant>,
    live: Option<mpsc::Sender<LiveSample>>,
    recent: VecDeque<Sample>,
}

impl Meter {
    pub(super) fn new() -> Option<Self> {
        on().then(Self::default)
    }

    /// Successful host presents partition work by completion time. Drops,
    /// occluded presents and proxy-generated frames do not cut an interval.
    pub(super) fn present(
        &mut self,
        at: Instant,
        frame: u64,
        host: &Host,
        armed_fg: bool,
        camera: Option<[f32; 3]>,
    ) {
        let s = settings();
        let breakdown = Breakdown::take();
        let Some(last) = self.last.replace(at) else {
            if s.live {
                let (to, from) = mpsc::channel();
                match std::thread::Builder::new()
                    .name("victory-live".into())
                    .spawn(move || live_window(from, at, frame))
                {
                    Ok(_) => self.live = Some(to),
                    Err(error) => tracing::warn!(%error, "could not start LIVE reporting"),
                }
            }
            return;
        };
        let interval = at - last;
        if let Some(to) = &self.live {
            let _ = to.send((at, frame, interval, breakdown, armed_fg));
        }
        let spike = s.spike_ms.is_some_and(|threshold| ms(interval) > threshold);
        let mut sample = Sample {
            frame,
            interval,
            breakdown,
            pending_pso: crate::pipeline::making(),
            fg: if armed_fg {
                "armed"
            } else if s.fg_requested {
                "fallback"
            } else {
                "off"
            },
            vram: None,
            camera,
        };
        if spike {
            sample.vram = host.local_video_memory();
            crate::host::meter_lines(move || {
                tracing::info!("SPIKE v=1 {sample}");
            });
        }
        if s.recent_frames {
            if self.recent.len() == HISTORY {
                self.recent.pop_front();
            }
            self.recent.push_back(sample);
        }
    }

    pub(super) fn history(&self) -> Vec<Sample> {
        self.recent.iter().copied().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breakdown_drains_each_bank_once_and_keeps_nanosecond_precision() {
        let _ = settings();
        let _ = Breakdown::take();
        // Test writes bypass the startup switch so they cannot affect it.
        BANK.with(|bank| {
            bank.0[Cost::Pipeline as usize].fetch_add(750, Relaxed);
            bank.0[Cost::Dropped as usize].fetch_add(2, Relaxed);
        });
        std::thread::spawn(|| {
            BANK.with(|bank| bank.0[Cost::Pipeline as usize].fetch_add(1_500, Relaxed));
        })
        .join()
        .unwrap();
        let frame = Breakdown::take();
        assert_eq!(frame.0[Cost::Pipeline as usize], 2_250);
        assert_eq!(frame.0[Cost::Dropped as usize], 2);
        assert_eq!(Breakdown::take().0, [0; METRICS]);
    }

    #[test]
    fn window_combines_frames_ranks_costs_and_resets() {
        let mut window = Window::default();
        let mut work = Breakdown::default();
        work.0[Cost::Fill as usize] = 9_000_000;
        work.0[Cost::HeapScan as usize] = 4_000_000;
        work.0[Cost::Dropped as usize] = 50_000_000;
        for _ in 0..99 {
            window.push(Duration::from_millis(10), work, true);
        }
        window.push(Duration::from_millis(100), Breakdown::default(), false);
        let line = window.line(42, Duration::from_millis(1090));
        assert!(line.contains(
            "frame=42 frames=100 seconds=1.090 real_fps=91.74 gen_fps_est=90.83 p99_ms=10.000"
        ));
        assert!(line.ends_with("top1=upload_fill_ms:8.910 top2=heap_scan_ms:3.960 top3=-"));
        assert!(window.intervals.is_empty());
        assert_eq!(window.work.0, [0; METRICS]);
        assert_eq!(window.armed, 0);
        let idle = window.line(42, Duration::from_secs(1));
        assert!(idle.ends_with("real_fps=0.00 gen_fps_est=0.00 p99_ms=na top1=- top2=- top3=-"));
    }
}
