//! Unattended cache preparation using the launcher's normal child jobs.

use std::io::{Read, Seek, SeekFrom};

use windows_sys::Win32::System::Power::{
    ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetSuspendState, SetThreadExecutionState,
};
use windows_sys::Win32::System::SystemInformation::GetSystemTime;
use windows_sys::Win32::System::Threading::{BELOW_NORMAL_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS};

use super::choices::WhenFinished;
use super::*;

const STAGES: usize = 3;
const RESTART_LIMIT: usize = 20;
const STALL_LIMIT: usize = 3;
const RETRY_DELAY: Duration = Duration::from_secs(4);
const COUNTDOWN: Duration = Duration::from_secs(60);
const HELP: &str = "The PC stays awake. Warm jobs resume after a crash.";

struct Awake(bool);

impl Awake {
    fn acquire() -> Result<Self> {
        // SAFETY: changes the execution state of this worker thread only.
        let previous = unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
        anyhow::ensure!(previous != 0, "Windows refused to keep the PC awake");
        Ok(Self(true))
    }

    fn release(mut self) -> Result<u32> {
        // SAFETY: this is the same worker thread that acquired the request.
        let previous = unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
        anyhow::ensure!(
            previous != 0,
            "Windows could not clear the keep-awake request"
        );
        self.0 = false;
        Ok(previous)
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        // SAFETY: clear the thread-local request on every early return.
        if self.0 {
            unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Timing {
    pub(super) began: Instant,
    pub(super) attempt: Instant,
    pub(super) units: &'static str,
}

impl Timing {
    pub(super) fn line(&self, now: Instant, done: usize, total: usize) -> String {
        let elapsed = fmt_elapsed(now.saturating_duration_since(self.began).as_secs());
        let Some((rate, eta)) = estimate(done, total, now.saturating_duration_since(self.attempt))
        else {
            return format!("{elapsed} elapsed  ·  Measuring rate and ETA");
        };
        let eta = eta.map_or_else(
            || "ETA pending".into(),
            |s| format!("ETA {}", fmt_elapsed(s)),
        );
        format!(
            "{elapsed} elapsed  ·  {} {}/min  ·  {eta}",
            fmt_num(rate),
            self.units
        )
    }
}

fn estimate(done: usize, total: usize, elapsed: Duration) -> Option<(usize, Option<u64>)> {
    if done == 0 || elapsed.is_zero() {
        return None;
    }
    let per_second = done as f64 / elapsed.as_secs_f64();
    let eta = (total != 0).then(|| (total.saturating_sub(done) as f64 / per_second).ceil() as u64);
    Some(((per_second * 60.0).round() as usize, eta))
}

pub(super) fn warm_total(line: &str) -> Option<usize> {
    let before = line.split_once(" to make,")?.0;
    before.split_whitespace().next_back()?.parse().ok()
}

/// Read new, complete checkpoint records without rescanning the old history.
pub(super) struct Journal {
    files: [(PathBuf, u64); 2],
}

impl Journal {
    pub(super) fn new(cache: &Path) -> Self {
        Self {
            files: ["warm-done.txt", "warm-bad.txt"].map(|name| {
                let path = cache.join("pipelines").join(name);
                let len = fs::metadata(&path).map_or(0, |meta| meta.len());
                (path, len)
            }),
        }
    }

    pub(super) fn records(&mut self) -> impl Iterator<Item = String> + '_ {
        self.files
            .iter_mut()
            .enumerate()
            .flat_map(|(index, (path, offset))| {
                let mut added = String::new();
                if let Ok(mut file) = fs::File::open(path) {
                    if file.metadata().is_ok_and(|meta| meta.len() < *offset) {
                        *offset = 0;
                    }
                    if file.seek(SeekFrom::Start(*offset)).is_ok() {
                        let _ = file.read_to_string(&mut added);
                    }
                }
                let complete = added.rfind('\n').map_or(0, |i| i + 1);
                *offset += complete as u64;
                added[..complete]
                    .lines()
                    .filter_map(|line| {
                        let mut fields = line.split_whitespace();
                        let first = fields.next()?;
                        if index == 1 {
                            return Some(first.to_owned());
                        }
                        match (fields.next()?, fields.next(), fields.next()) {
                            ("made" | "refused", Some(key), None) => Some(key.to_owned()),
                            (key, None, None) => Some(key.to_owned()),
                            _ => None,
                        }
                    })
                    .collect::<Vec<_>>()
            })
    }
}

fn prepare(needs_translate: bool, mut execute: impl FnMut(usize, Job) -> Result<()>) -> Result<()> {
    if needs_translate {
        execute(1, Job::Shaders)?;
    }
    execute(2, Job::Warm)?;
    execute(3, Job::WarmAll)
}

struct Attempt {
    code: u32,
    progressed: bool,
}

fn retry(
    restarts: &mut usize,
    mut run: impl FnMut() -> Result<Attempt>,
    mut pause: impl FnMut(usize, u32) -> Result<()>,
) -> Result<()> {
    let mut stalls = 0;
    let mut restarted = false;
    loop {
        let attempt = run()?;
        if attempt.code == 0 {
            return Ok(());
        }
        if attempt.progressed {
            stalls = 0;
        } else if restarted {
            stalls += 1;
        }
        anyhow::ensure!(
            stalls < STALL_LIMIT,
            "no checkpoint progress across {STALL_LIMIT} consecutive restarts (exit {:#010X})",
            attempt.code
        );
        anyhow::ensure!(
            *restarts < RESTART_LIMIT,
            "reached the limit of {RESTART_LIMIT} restarts (exit {:#010X})",
            attempt.code
        );
        pause(*restarts + 1, attempt.code)?;
        *restarts += 1;
        restarted = true;
    }
}

fn wait_until(deadline: Instant, mut tick: impl FnMut(Duration)) -> bool {
    let mut last = None;
    while !PREPARATION.requested() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return true;
        }
        let seconds = remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0);
        if last != Some(seconds) {
            last = Some(seconds);
            tick(Duration::from_secs(seconds));
        }
        std::thread::sleep(remaining.min(Duration::from_millis(100)));
    }
    false
}

fn power_action(action: WhenFinished, dry_run: bool) -> Result<()> {
    if dry_run {
        return Ok(());
    }
    match action {
        WhenFinished::Nothing => Ok(()),
        WhenFinished::Sleep => {
            // SAFETY: the user selected Sleep and the cancellation period expired.
            anyhow::ensure!(
                unsafe { SetSuspendState(false, false, false) },
                "Windows could not put the PC to sleep"
            );
            Ok(())
        }
        WhenFinished::Shutdown => {
            let system = std::env::var_os("SystemRoot").context("Windows directory not found")?;
            let result = Command::new(PathBuf::from(system).join(r"System32\shutdown.exe"))
                .args(["/s", "/t", "0"])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .context("requesting Windows shutdown")?;
            anyhow::ensure!(
                result.status.success(),
                "Windows could not shut down: {}",
                String::from_utf8_lossy(&result.stderr).trim()
            );
            Ok(())
        }
    }
}

fn timestamp() -> String {
    let mut time = Default::default();
    // SAFETY: a writable SYSTEMTIME structure.
    unsafe { GetSystemTime(&mut time) };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
        time.wYear, time.wMonth, time.wDay, time.wHour, time.wMinute, time.wSecond
    )
}

fn stage_progress(step: usize, title: &str, detail: &str, began: Instant) -> Progress {
    let mut p = Progress::pending(title, detail, Some(HELP));
    p.step = step;
    p.steps = STAGES;
    p.since = Some(began);
    p
}

fn ready(health: CacheHealth) -> usize {
    let counts = health.known().unwrap_or_else(|| health.used());
    counts.total.saturating_sub(counts.missing)
}

fn made(cache: &Path, cache_status: &str) -> HashSet<String> {
    let scope = cache_status
        .split_whitespace()
        .find_map(|item| item.strip_prefix("fp="));
    let records =
        fs::read_to_string(cache.join("pipelines").join("warm-done.txt")).unwrap_or_default();
    let mut outcomes = std::collections::HashMap::new();
    for line in records.lines() {
        let mut fields = line.split_whitespace();
        if let (Some(fp), Some(outcome @ ("made" | "refused")), Some(key), None) =
            (fields.next(), fields.next(), fields.next(), fields.next())
            && scope.is_none_or(|scope| fp == scope || fp.strip_prefix("library-") == Some(scope))
        {
            outcomes.insert((fp, key), outcome);
        }
    }
    outcomes
        .into_iter()
        .filter(|(_, outcome)| *outcome == "made")
        .map(|((_, key), _)| key.to_owned())
        .collect()
}

struct Report {
    message: String,
    action: WhenFinished,
    summary: PathBuf,
    log: PathBuf,
}

fn run(window: HWND, c: &Choices, began: Instant) -> Result<Report> {
    let target = window as usize;
    let start_time = timestamp();
    CACHE_INSPECTION.cancel();
    let mut launch = Launch::new(c, build_cache(c)?.dir)?;
    launch.priority = if c.use_pc {
        BELOW_NORMAL_PRIORITY_CLASS
    } else {
        NORMAL_PRIORITY_CLASS
    };
    anyhow::ensure!(launch.game.is_file(), "the game's executable was not found");
    fs::create_dir_all(&launch.logs)?;
    let stamp = launch
        .stamp
        .strip_prefix("valhalla-")
        .unwrap_or(&launch.stamp);
    let summary = launch.logs.join(format!("overnight-{stamp}.txt"));
    let log = launch.logs.join("launcher-output.txt");
    fs::write(&log, format!("=== Overnight started {start_time} ===\n"))?;
    let caps = launch.probe_capabilities(Some(&PREPARATION));
    let mut restarts = 0;
    let mut initial_made = None;
    let initial = launch.cache_status(caps, &PREPARATION);
    let outcome = (|| {
        let (health, line) = initial
            .as_ref()
            .map_err(|error| anyhow::anyhow!("{error:#}"))?;
        initial_made = Some(made(&launch.cache, line));
        if !health.needs_translate() {
            log_line(&log, "Stage 1/3 skipped: the shader cache is up to date")?;
        }
        prepare(health.needs_translate(), |step, job| {
            anyhow::ensure!(
                caps.supports(job),
                "the selected build does not support {}",
                job.arguments().join(" ")
            );
            let mut observed = HashSet::new();
            let mut attempt = || -> Result<Attempt> {
                anyhow::ensure!(!PREPARATION.requested(), "cancelled");
                let timing = Timing {
                    began,
                    attempt: Instant::now(),
                    units: if job == Job::Shaders {
                        "files"
                    } else {
                        "pipelines"
                    },
                };
                window::status(
                    window,
                    &format!("Overnight {step}/{STAGES} · {}", job.name()),
                );
                let mut journal = Journal::new(&launch.cache);
                let code = run_with_progress(
                    job,
                    step,
                    STAGES,
                    &launch,
                    &log,
                    RunOptions {
                        append_log: true,
                        supports_progress: if job == Job::Shaders {
                            caps.shader_progress
                        } else {
                            caps.warm_progress
                        },
                        overnight: true,
                    },
                    |mut p| {
                        if p.since.is_none()
                            && let Some((detail, _elapsed)) = p.detail.rsplit_once("  ·  ")
                        {
                            p.detail.truncate(detail.len());
                        }
                        p.timing = Some(timing.clone());
                        p.since = None;
                        p.note = None;
                        window::progress(target as HWND, Some(p));
                    },
                )?;
                anyhow::ensure!(!PREPARATION.requested(), "cancelled");
                let before = observed.len();
                if job != Job::Shaders {
                    observed.extend(journal.records());
                }
                Ok(Attempt {
                    code,
                    progressed: observed.len() > before,
                })
            };
            if job == Job::Shaders {
                let code = attempt()?.code;
                anyhow::ensure!(code == 0, "shader translation exited with {code:#010X}");
            } else {
                retry(&mut restarts, attempt, |number, code| {
                    let message = format!(
                        "Restart {number}/{RESTART_LIMIT}: {} exited with {code:#010X}",
                        job.name()
                    );
                    anyhow::ensure!(
                        wait_until(Instant::now() + RETRY_DELAY, |remaining| {
                            window::progress(
                                window,
                                Some(stage_progress(
                                    step,
                                    "Retrying Overnight",
                                    &format!(
                                        "Restart {number}/{RESTART_LIMIT} in {} seconds…",
                                        remaining.as_secs()
                                    ),
                                    began,
                                )),
                            );
                        }),
                        "cancelled"
                    );
                    log_line(&log, &message)?;
                    Ok(())
                })
                .with_context(|| job.name())?;
            }
            Ok(())
        })
    })();
    if !PREPARATION.requested() {
        window::progress(
            window,
            Some(stage_progress(
                STAGES,
                "Checking the cache",
                "Reading the final shader and pipeline inventories…",
                began,
            )),
        );
    }
    let final_status = if PREPARATION.requested() {
        None
    } else {
        Some(launch.cache_status(caps, &PREPARATION))
    };
    let line = final_status
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .map(|(_, line)| line);
    let scope = line.or_else(|| initial.as_ref().ok().map(|(_, line)| line));
    let final_made = scope.map(|line| made(&launch.cache, line));
    let pipelines_made = initial_made
        .zip(final_made.as_ref())
        .map_or(0, |(before, after)| after.difference(&before).count());
    let cancelled = PREPARATION.requested();
    let end_time = timestamp();
    let mut detail = if cancelled {
        "Cancelled".to_owned()
    } else if let Err(error) = &outcome {
        format!("Failed: {error:#}")
    } else {
        "Completed".to_owned()
    };
    if let Some(Err(error)) = &final_status
        && !cancelled
    {
        detail.push_str(&format!("\nFinal cache check failed: {error:#}"));
    }
    fs::write(
        &summary,
        format!(
            "Start: {start_time}\nEnd: {end_time}\nResult: {detail}\nPipelines made: {pipelines_made}\nRestarts: {restarts}\n{}\n",
            line.map_or("CACHE_STATUS unavailable", String::as_str)
        ),
    )?;
    let mut action = WhenFinished::Nothing;
    let message = if cancelled {
        format!(
            "Overnight cancelled · {} pipelines made, {}",
            fmt_num(pipelines_made),
            restart_count(restarts)
        )
    } else if let Err(error) = outcome {
        format!("Overnight failed · {error:#}")
    } else if let Some(Ok((health, line))) = final_status {
        action = c.when_finished;
        let mut pipelines_ready = ready(health);
        // The Port's check also counts recorded refusals as handled.
        if line
            .split_whitespace()
            .any(|field| field.starts_with("fp="))
            && let Some(made) = final_made
        {
            pipelines_ready = pipelines_ready.min(made.len());
        }
        format!(
            "Overnight done: {} pipelines ready, {}",
            fmt_num(pipelines_ready),
            restart_count(restarts)
        )
    } else {
        format!(
            "Overnight finished · cache check unavailable, {}",
            restart_count(restarts)
        )
    };
    Ok(Report {
        message,
        action,
        summary,
        log,
    })
}

fn restart_count(count: usize) -> String {
    format!("{count} restart{}", if count == 1 { "" } else { "s" })
}

fn log_line(path: &Path, message: &str) -> Result<()> {
    writeln!(fs::OpenOptions::new().append(true).open(path)?, "{message}")?;
    Ok(())
}

pub(super) fn start(window: HWND, c: Choices) {
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    PREPARATION.reset();
    let began = Instant::now();
    window::status(window, "Checking the selected build's cache…");
    window::progress(
        window,
        Some(stage_progress(
            1,
            "Overnight",
            "Checking whether shaders need translation…",
            began,
        )),
    );
    let target = window as usize;
    std::thread::spawn(move || {
        let window = target as HWND;
        let result = (|| -> Result<String> {
            let awake = Awake::acquire()?;
            let report = run(window, &c, began)?;
            window::status(window, &report.message);
            let action = report.action;
            let title = match action {
                WhenFinished::Nothing => "",
                WhenFinished::Sleep => "Overnight done · Sleep PC",
                WhenFinished::Shutdown => "Overnight done · Shut down PC",
            };
            let proceed = action != WhenFinished::Nothing
                && wait_until(Instant::now() + COUNTDOWN, |remaining| {
                    let mut p = Progress::pending(
                        title,
                        &format!("Automatic power action in {} seconds", remaining.as_secs()),
                        None,
                    );
                    p.since = None;
                    p.done = (COUNTDOWN - remaining).as_secs() as usize;
                    p.total = COUNTDOWN.as_secs() as usize;
                    window::progress(window, Some(p));
                });
            let previous = awake.release()?;
            log_line(
                &report.log,
                &format!(
                    "Overnight keep-awake request cleared (previous execution state {previous:#010X})"
                ),
            )?;
            if proceed && !PREPARATION.requested() {
                let dry_run = std::env::var("VICTORY_OVERNIGHT_DRY_RUN").is_ok_and(|v| v == "1");
                if dry_run {
                    log_line(&report.summary, &format!("Dry run: {}", action.value()))?;
                }
                power_action(action, dry_run)?;
            }
            Ok(report.message)
        })();
        window::progress(window, None);
        window::status(
            window,
            &result.unwrap_or_else(|error| format!("Overnight failed · {error:#}")),
        );
        window::done_overnight(window);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_order_keeps_three_slots_and_only_skips_fresh_translation() -> Result<()> {
        for (needs_translation, expected) in [
            (
                true,
                vec![(1, Job::Shaders), (2, Job::Warm), (3, Job::WarmAll)],
            ),
            (false, vec![(2, Job::Warm), (3, Job::WarmAll)]),
        ] {
            let mut executed = Vec::new();
            prepare(needs_translation, |stage, job| {
                executed.push((stage, job));
                Ok(())
            })?;
            assert!(executed == expected);
        }
        let mut attempted = Vec::new();
        let result = prepare(true, |stage, _| {
            attempted.push(stage);
            anyhow::ensure!(stage != 2, "mock warm failure");
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(attempted, [1, 2]);
        Ok(())
    }

    fn simulate(codes: &[(u32, bool)], restarts: &mut usize) -> Result<()> {
        let mut attempts = codes.iter();
        retry(
            restarts,
            || {
                let &(code, progressed) = attempts.next().expect("unexpected attempt");
                Ok(Attempt { code, progressed })
            },
            |_, _| Ok(()),
        )
    }

    #[test]
    fn retries_reset_the_stall_counter_when_checkpoint_progresses() -> Result<()> {
        let mut restarts = 0;
        simulate(
            &[
                (1, true),
                (1, false),
                (1, false),
                (1, true),
                (1, false),
                (1, false),
                (0, true),
            ],
            &mut restarts,
        )?;
        assert_eq!(restarts, 6);
        Ok(())
    }

    #[test]
    fn retries_stop_after_three_stalls_or_at_the_run_limit() {
        let mut restarts = 0;
        let error = simulate(&[(1, false); 4], &mut restarts).unwrap_err();
        assert!(error.to_string().contains("3 consecutive restarts"));
        assert_eq!(restarts, 3);

        let mut restarts = 19;
        let error = simulate(&[(1, true); 2], &mut restarts).unwrap_err();
        assert!(error.to_string().contains("limit of 20 restarts"));
        assert_eq!(restarts, 20);
    }

    #[test]
    fn cancellation_never_schedules_a_restart() {
        let mut restarts = 0;
        let result = retry(
            &mut restarts,
            || anyhow::bail!("cancelled"),
            |_, _| panic!("cancelled attempt was retried"),
        );
        assert!(result.is_err());
        assert_eq!(restarts, 0);
    }

    #[test]
    fn eta_uses_observed_attempt_rate_and_remaining_work() {
        let minute = Duration::from_secs(60);
        assert_eq!(estimate(800, 80_000, minute), Some((800, Some(5_940))));
        assert_eq!(estimate(800, 800, minute), Some((800, Some(0))));
        assert_eq!(estimate(400, 0, minute), Some((400, None)));
        assert_eq!(estimate(0, 80_000, minute), None);
        assert_eq!(estimate(2, 10, Duration::ZERO), None);
        assert_eq!(estimate(3, 8, Duration::from_secs(2)), Some((90, Some(4))));
    }

    #[test]
    fn fallback_counts_completed_records_and_preserves_partial_writes() -> Result<()> {
        let cache = tempfile::tempdir()?;
        let pipelines = cache.path().join("pipelines");
        fs::create_dir(&pipelines)?;
        let done = pipelines.join("warm-done.txt");
        fs::write(&done, "fp made old\n")?;
        let mut activity = Activity::new(Job::WarmAll, 3, 3, cache.path(), true);
        activity
            .line("82000 pipelines known, 100 made before (fp), 0 bad; 81900 to make, 1 processes");

        let mut file = fs::OpenOptions::new().append(true).open(&done)?;
        write!(file, "fp made a\nfp made ")?;
        let first = activity.sample(cache.path()).unwrap();
        assert_eq!((first.done, first.total), (1, 81_900));
        writeln!(file, "b")?;
        fs::write(pipelines.join("warm-bad.txt"), "c crashed\n")?;
        let next = activity.sample(cache.path()).unwrap();
        assert_eq!((next.done, next.total), (3, 81_900));
        Ok(())
    }

    #[test]
    fn sleep_and_shutdown_can_both_use_the_dry_run_hook() -> Result<()> {
        power_action(WhenFinished::Sleep, true)?;
        power_action(WhenFinished::Shutdown, true)?;
        Ok(())
    }

    #[test]
    fn awake_guard_acquires_and_clears_the_thread_request() -> Result<()> {
        let awake = Awake::acquire()?;
        assert_ne!(awake.release()? & ES_SYSTEM_REQUIRED, 0);
        // SAFETY: clears and returns the previous state of this test thread.
        let previous = unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
        assert_ne!(previous, 0);
        assert_eq!(previous & ES_SYSTEM_REQUIRED, 0);
        Ok(())
    }
}
