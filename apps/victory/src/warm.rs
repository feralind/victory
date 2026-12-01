//! `victory warm`: host pipelines made ahead of a run (`known_pipelines`), in
//! processes of their own: a compiler that crashes or hangs costs one pipeline.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use victory_hle::known_pipelines as known;

use crate::progress::{Line, Progress};

/// Pipelines a process makes before another takes its place: the compiler's
/// and the translations' memory goes with it.
const AT_ONCE: usize = 40;
/// A pipeline that takes longer is taken for one the compiler hangs on.
const LONGEST: Duration = Duration::from_secs(180);

/// As the runs count one that takes long.
const SLOW_MS: f64 = 1000.0;
/// As in the reference warmer, a quick attempt is treated as a cache hit.
const CACHED_MS: f64 = 100.0;

fn prepare_empty_cache() -> bool {
    std::env::var_os("VICTORY_UP_PREPARE_EMPTY_CACHE").is_some_and(|v| v == "1")
}

fn folder() -> Result<PathBuf> {
    let cfg = victory_core::Config::load()?;
    let shaders = cfg.cache_subdir("shaders")?;
    if prepare_empty_cache() {
        return cfg.cache_subdir("pipelines");
    }
    Ok(shaders.with_file_name("pipelines"))
}

#[derive(Default)]
struct CacheStatus {
    shaders_fresh: bool,
    shaders_any: bool,
    shaders_count: usize,
    used_total: usize,
    used_missing: usize,
    known_total: usize,
    known_missing: usize,
}

impl CacheStatus {
    fn count_pipelines(
        &mut self,
        keys: &[String],
        early: &str,
        history: &str,
        fingerprint: Option<&str>,
        has_library: bool,
    ) {
        let early: HashSet<_> = early.lines().collect();
        let durable = fingerprint.map(|fp| format!("library-{fp}"));
        let present: HashSet<_> = history.lines().filter_map(|line| {
            let mut fields = line.split_ascii_whitespace();
            let (scope, outcome, key) = (fields.next()?, fields.next()?, fields.next()?);
            let driver = fingerprint == Some(scope);
            let library = durable.as_deref() == Some(scope);
            // Only explicit outcomes have an unambiguous meaning. Refusals
            // count as handled, even when no compiled checkpoint exists.
            match (outcome, fields.next()) {
                ("made", None) if driver || library && has_library => Some(key),
                ("refused", None) if driver || library => Some(key),
                _ => None,
            }
        }).collect();
        for key in keys.iter().map(String::as_str).filter(|key| !key.is_empty()).collect::<HashSet<_>>() {
            let missing = !present.contains(key);
            self.known_total += 1;
            self.known_missing += usize::from(missing);
            if early.contains(key) {
                self.used_total += 1;
                self.used_missing += usize::from(missing);
            }
        }
    }

    fn line(&self, fingerprint: Option<&str>) -> String {
        format!(
            "CACHE_STATUS shaders_fresh={} shaders_any={} shaders_count={} used_total={} used_missing={} known_total={} known_missing={} fp={}",
            u8::from(self.shaders_fresh),
            u8::from(self.shaders_any),
            self.shaders_count,
            self.used_total,
            self.used_missing,
            self.known_total,
            self.known_missing,
            fingerprint.unwrap_or("none")
        )
    }
}

pub fn check(exe: Option<PathBuf>, console: Option<crate::Console>) -> Result<()> {
    let cfg = victory_core::Config::load()?;
    let shaders = cfg.cache_dir.join("shaders");
    let pipelines = cfg.cache_dir.join("pipelines");
    victory_core::ensure_outside_repo(&shaders)?;
    victory_core::ensure_outside_repo(&pipelines)?;
    let exe = exe.or_else(|| cfg.game_dir.map(|dir| dir.join("game_scarlett_master.exe")));
    victory_hle::console::set(match console.unwrap_or(crate::Console::SeriesX) {
        crate::Console::SeriesX => victory_hle::console::Console::SeriesX,
        crate::Console::SeriesS => victory_hle::console::Console::SeriesS,
    });

    let mut status = CacheStatus {
        shaders_any: known::shader_cache_probe::has_entries(&shaders),
        ..Default::default()
    };
    let keys = known::keys(&pipelines);
    let read_list = |name| {
        let path = pipelines.join(name);
        match std::fs::read_to_string(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            result => result.with_context(|| format!("reading {}", path.display())),
        }
    };
    let early = read_list("early-pipelines.txt")?;
    let history = read_list("warm-done.txt")?;
    // The exact keys include host capabilities and the driver version. A
    // cold cache has no records to match and needs no D3D12 device.
    let fingerprint = (status.shaders_any || !history.is_empty())
        .then(known::cache_probe)
        .flatten();
    if fingerprint.is_some() && status.shaders_any {
        let (count, fresh) = check_shaders(exe.as_deref(), &shaders, &pipelines)?;
        status.shaders_count = count;
        status.shaders_fresh = fresh;
    }
    let fingerprint = fingerprint.as_deref();
    status.count_pipelines(
        &keys,
        &early,
        &history,
        fingerprint,
        known::has_host_library(&pipelines),
    );
    println!("{}", status.line(fingerprint));
    Ok(())
}

/// Check the title's shader sources understood by the offline scanner and
/// any extra containers the runtime recorded. A cache directory by itself
/// cannot establish coverage: it can contain other titles or settings.
fn check_shaders(
    exe: Option<&Path>,
    dir: &Path,
    pipelines: &Path,
) -> Result<(usize, bool)> {
    let seen = Mutex::new(HashSet::new());
    let found = AtomicUsize::new(0);
    let all_current = AtomicBool::new(true);
    let check = |bytes: &[u8]| {
        if lock(&seen).insert(blake3::hash(bytes)) {
            let hit = known::shader_cache_probe::find(dir, bytes);
            found.fetch_add(usize::from(hit.is_some()), Ordering::Relaxed);
            if hit != Some(true) {
                all_current.store(false, Ordering::Relaxed);
            }
        }
    };

    if let Some(exe) = exe {
        let archive = exe.with_file_name("shaders.rpf");
        for path in std::iter::once(exe).chain(archive.is_file().then_some(archive.as_path())) {
            let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
            let sources = crate::shader::sources(&bytes);
            let threads = std::thread::available_parallelism().map_or(1, usize::from);
            std::thread::scope(|scope| {
                for batch in sources.chunks(sources.len().div_ceil(threads).max(1)) {
                    let check = &check;
                    let all_current = &all_current;
                    scope.spawn(move || {
                        for source in batch {
                            if let Some(bytes) = source.bytes() {
                                check(&bytes);
                            } else {
                                all_current.store(false, Ordering::Relaxed);
                            }
                        }
                    });
                }
            });
        }
    }
    let title_covered = !lock(&seen).is_empty();
    known::visit_shaders(pipelines, check)?;
    Ok((found.into_inner(), title_covered && all_current.into_inner()))
}

#[derive(Default)]
struct WarmProgress {
    attempted: HashSet<usize>,
    cached: usize,
    compiled: usize,
}

impl WarmProgress {
    fn record(&mut self, pipeline: usize, ms: Option<f64>) {
        // A library worker may repeat a prefix after a failed checkpoint.
        if self.attempted.insert(pipeline) && let Some(ms) = ms {
            self.cached += usize::from(ms < CACHED_MS);
            self.compiled += usize::from(ms >= CACHED_MS);
        }
    }

    fn line(&self, total: usize) -> Line {
        Line::Warm { done: self.attempted.len(), total, cached: self.cached, compiled: self.compiled }
    }
}

pub fn run(jobs: Option<usize>, limit: Option<usize>, again: bool, used: bool, these: Option<String>) -> Result<()> {
    if let Some(these) = these {
        return make(&folder()?, &these);
    }
    let progress = Progress::new(WarmProgress::default().line(0));
    let dir = folder()?;
    known::use_translations(dir.with_file_name("shaders"));
    warm(&progress, &dir, &known::fingerprint(), jobs, limit, again, used, start_worker)
}

fn warm(
    progress: &Progress,
    dir: &Path,
    fingerprint: &str,
    jobs: Option<usize>,
    limit: Option<usize>,
    again: bool,
    used: bool,
    start_worker: impl Fn(&[usize], &std::fs::File) -> Result<Child> + Sync,
) -> Result<()> {
    if prepare_empty_cache() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let durable = known::warm_library();
    let fingerprint = if durable { format!("library-{fingerprint}") } else { fingerprint.to_owned() };
    let done_file = dir.join("warm-done.txt");
    let bad_file = dir.join("warm-bad.txt");
    let keys = known::keys(dir);
    let listed = std::fs::read_to_string(&done_file).unwrap_or_default();
    // Old "<fingerprint> <key>" records included refusals. Only explicit
    // outcomes count, and a later --again attempt supersedes an earlier one.
    let mut history = HashMap::new();
    for (attempt, line) in listed.lines().enumerate() {
        let mut fields = line.split(' ');
        if fields.next() == Some(fingerprint.as_str())
            && let (Some(status @ ("made" | "refused")), Some(key), None) =
                (fields.next(), fields.next(), fields.next())
        {
            history.insert(key, (status == "made", attempt));
        }
    }
    let bad = std::fs::read_to_string(&bad_file).unwrap_or_default();
    let bad: HashSet<&str> = bad.lines().filter_map(|l| l.split(' ').next()).collect();
    let early = std::fs::read_to_string(dir.join("early-pipelines.txt")).unwrap_or_default();
    let early: HashSet<&str> = early.lines().collect();
    let mut all: Vec<usize> = (0..keys.len())
        .filter(|&n| {
            let key = keys[n].as_str();
            (durable || again || !matches!(history.get(key), Some((true, _))))
                && !bad.contains(key) && (!used || early.contains(key))
        })
        .collect();
    // Untried keys first (used ones first among those), then the oldest
    // attempts. Even repeated --limit 1 runs reach every persistent refusal.
    all.sort_by_key(|&n| {
        let key = keys[n].as_str();
        (history.get(key).map(|&(_, attempt)| attempt), !early.contains(key), key)
    });
    all.truncate(limit.unwrap_or(usize::MAX));
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    // A durable worker opens the preceding worker's checkpoint before adding to it.
    let jobs = if durable { 1 } else { jobs.unwrap_or(cores * 2 / 3).max(1) };
    if durable {
        println!("warming the host pipeline library (one writer)");
    }
    println!(
        "{} pipelines known, {} made before ({fingerprint}), {} bad; {} to make, {jobs} processes",
        keys.len(),
        history.values().filter(|(made, _)| *made).count(),
        bad.len(),
        all.len()
    );
    if prepare_empty_cache() && keys.is_empty() {
        println!("no pipelines recorded yet: play once, then Prepare again");
    }
    let reports = Mutex::new(WarmProgress::default());
    progress.update(|| lock(&reports).line(all.len()));
    let state = Mutex::new((Vec::<f64>::new(), 0usize, 0usize));
    let done_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&done_file)?);
    // (Read back by the runs: these are made beside the others, not before.)
    let slow_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(dir.join("slow-pipelines.txt"))?);
    let bad_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&bad_file)?);
    // What the workers log (why a pipeline has no host pipeline: the host's or the translator's
    // error), the newest at the end.
    let log_file = dir.join("warm-log.txt");
    let log = std::fs::OpenOptions::new().create(true).append(true).open(&log_file)?;
    let result = run_batches(
        &all,
        jobs,
        durable,
        |these| start_worker(these, &log),
        |n, ms| {
            let mut reports = lock(&reports);
            reports.record(n, ms);
            progress.update(|| reports.line(all.len()));
        },
        |n, ms, there| {
            if ms >= SLOW_MS {
                let _ = writeln!(lock(&slow_out), "\n{} {ms:.0}", keys[n]);
            }
            let mut state = lock(&state);
            state.0.push(ms);
            if !there {
                if state.1 == 0 {
                    println!("pipeline {n} {} has no host pipeline. Rerun `victory warm --these {n}` for worker diagnostics.", keys[n]);
                }
                state.1 += 1;
            }
            let count = state.0.len();
            if count.is_multiple_of(1000) {
                println!("{count} of {}, {:.0} s", all.len(), progress.elapsed().as_secs_f64());
            }
            drop(state);
            let status = if there { "made" } else { "refused" };
            let _ = writeln!(lock(&done_out), "{fingerprint} {status} {}", keys[n]);
        },
        |n, why| {
            println!("pipeline {n} {}: {why}", keys[n]);
            let _ = writeln!(lock(&bad_out), "{} {why}", keys[n]);
            lock(&state).2 += 1;
        },
    );
    let reports = reports.into_inner().unwrap_or_else(|e| e.into_inner());
    progress.finish(reports.line(all.len()));
    result?;
    let (mut times, refused, crashed) = state.into_inner().unwrap_or_else(|e| e.into_inner());
    times.sort_by(f64::total_cmp);
    let at = |q: f64| times.get((times.len() as f64 * q) as usize).copied().unwrap_or(0.0);
    println!(
        "{} made in {:.0} s, {refused} have no host pipeline, {crashed} ended their process; ms per reported attempt: median {:.1}, p90 {:.1}, p99 {:.1}, most {:.0}, sum {:.0} s",
        times.len() - refused,
        progress.elapsed().as_secs_f64(),
        at(0.5),
        at(0.9),
        at(0.99),
        times.last().copied().unwrap_or(0.0),
        times.iter().sum::<f64>() / 1e3
    );
    if refused > 0 {
        println!("why: {}", log_file.display());
    }
    Ok(())
}

fn run_batches(
    all: &[usize],
    jobs: usize,
    durable: bool,
    start: impl Fn(&[usize]) -> Result<Child> + Sync,
    report: impl Fn(usize, Option<f64>) + Sync,
    each: impl Fn(usize, f64, bool) + Sync,
    bad: impl Fn(usize, String) + Sync,
) -> Result<()> {
    let chunks: Vec<&[usize]> = all.chunks(AT_ONCE).collect();
    let next = AtomicUsize::new(0);
    // Stop launching workers after a setup failure. In-flight workers can still report.
    let failure = OnceLock::new();
    std::thread::scope(|s| {
        for _ in 0..jobs.min(chunks.len()) {
            s.spawn(|| {
                while let Some(&chunk) = chunks.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let mut rest = chunk.to_vec();
                    while !rest.is_empty() {
                        if failure.get().is_some() {
                            return;
                        }
                        let outcome = start(&rest)
                            .context("could not start warm worker")
                            .and_then(|process| child(process, durable, &report, &each));
                        match outcome {
                            Ok(Some((made, why))) => {
                                if made >= rest.len() {
                                    if durable {
                                        let _ = failure.set(anyhow::anyhow!("warm worker stopped during checkpoint: {why}"));
                                        return;
                                    }
                                    break;
                                }
                                report(rest[made], None);
                                bad(rest[made], why);
                                if durable {
                                    // The worker lost its uncheckpointed prefix. Retry it.
                                    rest.remove(made);
                                } else {
                                    rest.drain(..=made);
                                }
                            }
                            Ok(None) => break,
                            Err(error) => {
                                let _ = failure.set(error);
                                return;
                            }
                        }
                    }
                }
            });
        }
    });
    failure.into_inner().map_or(Ok(()), Err)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A worker for `these`; what it logs goes to the end of `log`.
fn start_worker(these: &[usize], log: &std::fs::File) -> Result<Child> {
    use std::os::windows::process::CommandExt;
    const IDLE_PRIORITY_CLASS: u32 = 0x40;
    let exe = std::env::current_exe().context("could not locate the warm worker executable")?;
    let list: Vec<String> = these.iter().map(usize::to_string).collect();
    let mut command = Command::new(&exe);
    // Warnings only (every pipeline made is an info line), unless asked for more.
    if std::env::var_os("VICTORY_LOG").is_none() {
        command.env("VICTORY_LOG", "warn");
    }
    command
        .args(["warm", "--these", &list.join(",")])
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(log.try_clone().context("could not share the warm log")?)
        .creation_flags(IDLE_PRIORITY_CLASS)
        .spawn()
        .with_context(|| format!("could not spawn {}", exe.display()))
}

/// On abnormal exit, return the number of reports before the failure and the exit reason.
fn child(
    mut process: Child,
    durable: bool,
    mut report: impl FnMut(usize, Option<f64>),
    mut each: impl FnMut(usize, f64, bool),
) -> Result<Option<(usize, String)>> {
    let Some(out) = process.stdout.take() else {
        let _ = process.kill();
        process.wait().context("warm worker stdout unavailable, failed to reap worker")?;
        anyhow::bail!("warm worker stdout unavailable");
    };
    let process = Mutex::new(process);
    let (heard, over) = (Mutex::new(Instant::now()), AtomicBool::new(false));
    let hung = AtomicBool::new(false);
    let mut made = 0;
    let mut pending = Vec::new();
    std::thread::scope(|s| {
        s.spawn(|| {
            while !over.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(500));
                if lock(&heard).elapsed() > LONGEST {
                    hung.store(true, Ordering::Relaxed);
                    let _ = lock(&process).kill();
                    return;
                }
            }
        });
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            *lock(&heard) = Instant::now();
            let mut words = line.split(' ');
            if words.next() == Some("made")
                && let (Some(n), Some(ms), Some(there)) = (words.next(), words.next(), words.next())
                && let (Ok(n), Ok(ms)) = (n.parse(), ms.parse())
            {
                made += 1;
                // The parent can show attempts while the library is still being built.
                report(n, Some(ms));
                if durable {
                    pending.push((n, ms, there == "1"));
                } else {
                    each(n, ms, there == "1");
                }
            }
        }
        over.store(true, Ordering::Relaxed);
    });
    let status = lock(&process).wait();
    let well = status.as_ref().is_ok_and(|s| s.success());
    if well {
        for (n, ms, there) in pending {
            each(n, ms, there);
        }
        return Ok(None);
    }
    let timed_out = hung.load(Ordering::Relaxed);
    if durable && !timed_out && status.as_ref().ok().and_then(|s| s.code()) == Some(1) {
        anyhow::bail!("warm library worker setup or checkpoint failed, see warm-log.txt");
    }
    let why = if timed_out {
        format!("hung for {} s", LONGEST.as_secs())
    } else {
        status.map_or_else(|e| e.to_string(), |s| format!("{s}"))
    };
    Ok(Some((made, why)))
}

/// What such a process does.
fn make(dir: &Path, these: &str) -> Result<()> {
    let these: Vec<usize> = these.split(',').map(|n| n.parse().context("--these")).collect::<Result<_>>()?;
    // `VICTORY_STACKS=<seconds>`: every thread's stack then, to see where a
    // pipeline that never comes is stuck (six hang under Proton).
    #[cfg(feature = "diagnostics")]
    victory_loader::dump_stacks_on_schedule();
    // On a thread with a stack as large as the runtime's pipeline workers
    // have: the main thread's 1 MiB ended in a stack overflow under Proton
    // for the title's largest shaders (`victory_gpu`'s `PIPELINE_STACK`).
    const STACK: usize = 64 << 20;
    std::thread::scope(|scope| {
        let worker = std::thread::Builder::new().name("victory-warm".into()).stack_size(STACK).spawn_scoped(scope, || -> Result<()> {
        let cfg = victory_core::Config::load()?;
        victory_hle::known_pipelines::use_translations(cfg.cache_subdir("shaders")?);
        let writer = known::warm_library().then(|| known::open_warm_library(dir.to_path_buf())).transpose()?;
        let mut out = std::io::stdout();
        let mut reported = 0;
        known::make(dir, &these, |n, came| {
            reported += usize::from(came.is_some());
            if let Some((_, false)) = came {
                // (In the warm log, after what the host or the translator said of it.)
                tracing::warn!(pipeline = n, "no host pipeline made");
            }
            let told = match came {
                None => writeln!(out, "at {n}"),
                Some((ms, there)) => writeln!(out, "made {n} {ms:.2} {}", u8::from(there)),
            };
            if told.and_then(|()| out.flush()).is_err() {
                // Whoever asked is gone.
                std::process::exit(1);
            }
        });
        if let Some(_writer) = writer {
            anyhow::ensure!(reported == these.len(), "warm pipeline book is missing requested entries");
            known::save_warm_library()?;
        }
        // Without waiting for the host's threads.
        let _ = out.flush();
        std::process::exit(0)
    })?;
        worker.join().map_err(|_| anyhow::anyhow!("the warm thread panicked"))?
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;

    fn fake_child(script: &str, stdout: Stdio) -> Result<Child> {
        let cmd = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\cmd.exe");
        Ok(Command::new(cmd)
            .args(["/d", "/c"])
            .raw_arg(script)
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(Stdio::null())
            .spawn()?)
    }

    #[test]
    fn cache_status_counts_current_outcomes_and_formats_one_line() {
        let keys = ["made", "library", "refused", "old", "unused", "legacy", "made"]
            .map(str::to_owned);
        let early = "made\r\nlibrary\nrefused\nold\nunknown\nmade\n";
        let history = "fp made made\nlibrary-fp made library\nlibrary-fp refused refused\nother made old\nfp legacy\n";
        let mut status = CacheStatus { shaders_any: true, shaders_count: 4, ..Default::default() };
        status.count_pipelines(&keys, early, history, Some("fp"), true);
        assert_eq!(
            status.line(Some("fp")),
            "CACHE_STATUS shaders_fresh=0 shaders_any=1 shaders_count=4 used_total=4 used_missing=1 known_total=6 known_missing=3 fp=fp",
        );

        let mut status = CacheStatus::default();
        status.count_pipelines(&keys, early, history, Some("fp"), false);
        assert_eq!((status.used_missing, status.known_missing), (2, 4));
    }

    #[test]
    fn used_refusals_are_retried_until_a_host_pipeline_is_made() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        let entries: Vec<u8> = [0x11, 0x22, 0x33].into_iter()
            .flat_map(|byte| 16u32.to_le_bytes().into_iter().chain([byte; 16]))
            .collect();
        std::fs::write(dir.join("known-pipelines.bin"), entries)?;
        let keys = known::keys(dir);
        std::fs::write(dir.join("early-pipelines.txt"), keys[..2].join("\n"))?;
        std::fs::write(dir.join("warm-done.txt"), format!("fp {}\nother made {}\n", keys[0], keys[1]))?;

        let progress = Progress::new(WarmProgress::default().line(0));
        // Both keys refuse at first. A second refusal of key 0 must still
        // give key 1 its turn, and once key 1 succeeds only key 0 remains.
        for (key, made) in [(0, 0), (1, 0), (0, 0), (1, 1), (0, 1)] {
            warm(&progress, dir, "fp", Some(1), Some(1), false, true, |batch, _log| {
                assert_eq!(batch, [key]);
                fake_child(&format!("echo made {key} 1 {made}"), Stdio::piped())
            })?;
        }
        let records = std::fs::read_to_string(dir.join("warm-done.txt"))?;
        assert_eq!(records.lines().filter(|l| l.starts_with("fp made ")).count(), 2);
        warm(&progress, dir, "fp", Some(1), None, false, true, |_, _| panic!("both used pipelines were made"))
    }

    #[test]
    fn missing_executable_leaves_the_batch_pending() {
        let missing = std::env::temp_dir().join(format!("victory-missing-worker-{}.exe", std::process::id()));
        assert!(!missing.try_exists().unwrap());
        let starts = AtomicUsize::new(0);
        let done = Mutex::new(Vec::new());
        let bad = Mutex::new(Vec::new());
        let result = run_batches(
            &[7, 8, 9],
            1,
            false,
            |_| {
                starts.fetch_add(1, Ordering::Relaxed);
                Ok(Command::new(&missing).spawn()?)
            },
            |_, _| {},
            |n, _, _| lock(&done).push(n),
            |n, _| lock(&bad).push(n),
        );
        assert_eq!(starts.load(Ordering::Relaxed), 1);
        assert!(lock(&done).is_empty());
        assert!(lock(&bad).is_empty());
        let error = result.unwrap_err();
        assert!(error.to_string().contains("start warm worker"));
        assert_eq!(error.downcast_ref::<std::io::Error>().unwrap().kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn missing_stdout_is_a_startup_failure() {
        let error = run_batches(
            &[1, 2],
            1,
            false,
            |_| fake_child("exit /b 0", Stdio::null()),
            |_, _| {},
            |_, _, _| panic!("unexpected completion"),
            |_, _| panic!("unexpected bad pipeline"),
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("stdout"));
    }

    #[test]
    fn worker_exit_records_the_failed_pipeline_and_resumes() {
        let done = Mutex::new(Vec::new());
        let bad = Mutex::new(Vec::new());
        run_batches(
            &[7, 8, 9],
            1,
            false,
            |rest| match rest {
                [7, 8, 9] => fake_child("echo made 7 3.5 1&exit /b 7", Stdio::piped()),
                [9] => fake_child("echo made 9 2.0 0", Stdio::piped()),
                _ => panic!("unexpected batch {rest:?}"),
            },
            |_, _| {},
            |n, ms, there| lock(&done).push((n, ms, there)),
            |n, why| lock(&bad).push((n, why)),
        )
        .unwrap();
        assert_eq!(*lock(&done), [(7, 3.5, true), (9, 2.0, false)]);
        let bad = lock(&bad);
        assert_eq!(bad.len(), 1);
        assert_eq!(bad[0].0, 8);
        assert!(!bad[0].1.is_empty());
    }

    #[test]
    fn durable_batch_retries_an_uncheckpointed_prefix() {
        let live = Mutex::new(Vec::new());
        let done = Mutex::new(Vec::new());
        let bad = Mutex::new(Vec::new());
        run_batches(
            &[7, 8, 9],
            1,
            true,
            |rest| match rest {
                [7, 8, 9] => fake_child("echo made 7 3.5 1&exit /b 7", Stdio::piped()),
                [7, 9] => fake_child("echo made 7 2.0 1&echo made 9 2.0 1", Stdio::piped()),
                _ => panic!("unexpected batch {rest:?}"),
            },
            |n, ms| {
                assert!(lock(&done).is_empty());
                lock(&live).push((n, ms));
            },
            |n, ms, kept| lock(&done).push((n, ms, kept)),
            |n, _| lock(&bad).push(n),
        ).unwrap();
        assert_eq!(*lock(&live), [(7, Some(3.5)), (8, None), (7, Some(2.0)), (9, Some(2.0))]);
        assert_eq!(*lock(&done), [(7, 2.0, true), (9, 2.0, true)]);
        assert_eq!(*lock(&bad), [8]);
    }

    #[test]
    fn checkpoint_failure_records_no_success_or_bad_key() {
        let error = run_batches(
            &[7, 8],
            1,
            true,
            |_| fake_child("echo made 7 2.0 1&exit /b 1", Stdio::piped()),
            |_, _| {},
            |_, _, _| panic!("uncheckpointed pipeline reported as saved"),
            |_, _| panic!("checkpoint failure marked a pipeline bad"),
        ).unwrap_err();
        assert!(format!("{error:#}").contains("setup or checkpoint failed"));
    }

    #[test]
    fn startup_failure_preserves_another_workers_completion() {
        // Hold the failed start until its peer has reported the only key in its chunk.
        let keys: Vec<_> = (0..=AT_ONCE).collect();
        let (confirmed, received) = std::sync::mpsc::channel();
        let received = Mutex::new(received);
        let error = run_batches(
            &keys,
            2,
            false,
            |chunk| {
                if chunk[0] == 0 {
                    assert_eq!(lock(&received).recv_timeout(Duration::from_secs(5)).unwrap(), AT_ONCE);
                    anyhow::bail!("worker unavailable")
                }
                fake_child(&format!("echo made {AT_ONCE} 1 1"), Stdio::piped())
            },
            |_, _| {},
            |n, _, _| confirmed.send(n).unwrap(),
            |_, _| panic!("unexpected bad pipeline"),
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("worker unavailable"));
    }
}
