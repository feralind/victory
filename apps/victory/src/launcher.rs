//! Win32 launcher and headless preparation jobs for Valhalla.
//! Adapted from ReTerryDavis/ReVIctory (925ac0a), GPL-3.0-or-later.
mod cache;
mod choices;
mod ds4;
mod overnight;
mod pad;
mod probe;
mod status;
mod window;

pub(crate) use probe::run_child as run_probe_child;
pub(crate) use status::report_status;

use std::collections::HashSet;
use std::fs;
use std::io::{BufRead, BufReader, Write as _};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::null;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use cache::{Cache, CacheHealth, CheckedCache, build_id};
use choices::{Choices, Env, expand, game_path, same_path};
use status::Counts;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};

const TITLE: &str = "game_scarlett_master.exe";
const WARM_ALL_NOTE: &str = "The first run can take a long time for tens of thousands of pipelines. Cancel anytime and run Warm All again to resume.";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CANCELLED_CODE: u32 = 0xC000_013A;
static BUSY: AtomicBool = AtomicBool::new(false);
static CACHE_ACCESS: Mutex<()> = Mutex::new(());
static PREPARATION: Cancellation = Cancellation::new();
static CACHE_INSPECTION: Cancellation = Cancellation::new();

#[derive(Clone, Debug, PartialEq, Eq)]
struct Progress {
    step: usize,
    steps: usize,
    title: String,
    done: usize,
    total: usize,
    detail: String,
    since: Option<Instant>,
    note: Option<&'static str>,
    timing: Option<overnight::Timing>,
}

impl Progress {
    fn pending(title: &str, detail: &str, note: Option<&'static str>) -> Self {
        Self {
            step: 1,
            steps: 1,
            title: title.into(),
            done: 0,
            total: 0,
            detail: detail.into(),
            since: Some(Instant::now()),
            note,
            timing: None,
        }
    }

    fn detail_at(&self, now: Instant) -> String {
        match self.since {
            Some(since) => format!(
                "{} elapsed  \u{00b7}  {}",
                fmt_elapsed(now.saturating_duration_since(since).as_secs()),
                self.detail
            ),
            None => self.detail.clone(),
        }
    }
}

fn fmt_num(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        let left = s.len() - i;
        if i > 0 && left.is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn fmt_elapsed(secs: u64) -> String {
    if secs >= 60 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

fn parse_progress(line: &str, job: Job, step: usize, steps: usize) -> Option<Progress> {
    let parts: Vec<&str> = line.strip_prefix("PROGRESS ")?.split_whitespace().collect();
    match parts.as_slice() {
        ["shaders", files_done, files_total, shaders_done, elapsed] => {
            let files_done: usize = files_done.parse().ok()?;
            let files_total: usize = files_total.parse().ok()?;
            let shaders_done: usize = shaders_done.parse().ok()?;
            let elapsed: u64 = elapsed.parse().ok()?;
            let detail = if files_total == 0 {
                "Scanning game files...".to_owned()
            } else {
                format!(
                    "{} shaders cached  \u{00b7}  {} / {} files  \u{00b7}  {}",
                    fmt_num(shaders_done),
                    fmt_num(files_done),
                    fmt_num(files_total),
                    fmt_elapsed(elapsed)
                )
            };
            Some(Progress {
                step,
                steps,
                title: job.name().to_owned(),
                done: files_done,
                total: files_total,
                detail,
                since: None,
                note: job.note(),
                timing: None,
            })
        }
        ["warm", done, total, cached, compiled, elapsed] => {
            let done: usize = done.parse().ok()?;
            let total: usize = total.parse().ok()?;
            let cached: usize = cached.parse().ok()?;
            let compiled: usize = compiled.parse().ok()?;
            let elapsed: u64 = elapsed.parse().ok()?;
            let detail = if total == 0 {
                "No pipelines to warm".to_owned()
            } else {
                format!(
                    "{} / {} attempted  \u{00b7}  {} ready  \u{00b7}  {}",
                    fmt_num(done),
                    fmt_num(total),
                    fmt_num(cached + compiled),
                    fmt_elapsed(elapsed)
                )
            };
            Some(Progress {
                step,
                steps,
                title: job.name().to_owned(),
                done,
                total,
                detail,
                since: None,
                note: job.note(),
                timing: None,
            })
        }
        _ => None,
    }
}

/// Terminates the active headless build/warm job tree (if any).
fn cancel() {
    PREPARATION.cancel();
}

struct Cancellation {
    requested: AtomicBool,
    active: Mutex<Option<usize>>,
}

impl Cancellation {
    const fn new() -> Self {
        Self {
            requested: AtomicBool::new(false),
            active: Mutex::new(None),
        }
    }

    fn reset(&self) {
        self.requested.store(false, Ordering::Release);
    }

    fn requested(&self) -> bool {
        self.requested.load(Ordering::Acquire)
    }

    fn cancel(&self) {
        self.requested.store(true, Ordering::Release);
        if let Ok(guard) = self.active.lock()
            && let Some(raw) = *guard
        {
            // SAFETY: the lock protects the handle while the child runs.
            unsafe { TerminateJobObject(raw as HANDLE, CANCELLED_CODE) };
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Job {
    Shaders,
    Warm,
    WarmAll,
    Play,
}

impl Job {
    fn note(self) -> Option<&'static str> {
        (self == Self::WarmAll).then_some(WARM_ALL_NOTE)
    }

    fn name(self) -> &'static str {
        match self {
            Job::Shaders => "Translating shaders",
            Job::Warm => "Warming the pipelines you have used",
            Job::WarmAll => "Warming every known pipeline",
            Job::Play => "The game",
        }
    }

    fn arguments(self) -> &'static [&'static str] {
        match self {
            Job::Shaders => &["shaders"],
            Job::Warm => &["warm", "--used"],
            Job::WarmAll => &["warm"],
            Job::Play => &["run"],
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Capabilities {
    shaders: bool,
    warm_used: bool,
    warm_all: bool,
    warm_check: bool,
    warm_check_console: bool,
    warm_check_exe: bool,
    shader_progress: bool,
    warm_progress: bool,
    status: bool,
}

impl Capabilities {
    fn supports(self, job: Job) -> bool {
        match job {
            Job::Shaders => self.shaders,
            Job::Warm => self.warm_used,
            Job::WarmAll => self.warm_all,
            Job::Play => true,
        }
    }
}

fn build_root(exe: &Path) -> PathBuf {
    let beside = exe.parent().unwrap_or(Path::new("."));
    if let Some(target) = beside.parent().filter(|p| {
        p.file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("target"))
    }) && let Some(root) = target.parent()
    {
        return root.to_owned();
    }
    beside
        .ancestors()
        .find(|p| p.join(".victory-root").is_file())
        .unwrap_or(beside)
        .to_owned()
}

fn build_cache(c: &Choices) -> Result<Cache> {
    let _guard = CACHE_ACCESS.lock().unwrap_or_else(|e| e.into_inner());
    let build = c.build().context("choose a Valhalla build")?;
    let exe = PathBuf::from(&build.exe);
    let id = build_id(&exe)?;
    let override_dir = PathBuf::from(expand(&build.cache));
    if !build.cache.is_empty() && override_dir.is_dir() {
        return Cache::existing(std::path::absolute(override_dir)?, id);
    }
    let mut listed = HashSet::from([id.clone()]);
    let mut keep = c.keep_old;
    let home = home()?;
    let canonical_home = home.canonicalize()?;
    // A status worker can hold an older selection while the user saves a
    // change. Protect both the worker's list and the latest persisted list.
    let saved = fs::read_to_string(home.join("launcher.txt"))
        .ok()
        .and_then(|text| Choices::from_ini(&text).ok());
    keep |= saved.as_ref().is_some_and(|choices| choices.keep_old);
    let mut visited = HashSet::new();
    for other in c
        .builds
        .iter()
        .chain(saved.iter().flat_map(|choices| &choices.builds))
    {
        if !visited.insert((&other.exe, &other.cache)) {
            continue;
        }
        if !same_path(&build.exe, &other.exe) {
            match build_id(Path::new(&other.exe)) {
                Ok(id) => {
                    listed.insert(id);
                }
                // Keep caches if an executable cannot be identified reliably.
                Err(e)
                    if e.downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) => {}
                Err(_) => keep = true,
            }
        }
        if !other.cache.is_empty()
            && let Ok(path) = PathBuf::from(expand(&other.cache)).canonicalize()
            && path.parent().is_some_and(|parent| parent == canonical_home)
            && let Some(id) = path
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_prefix("cache-build-"))
        {
            listed.insert(id.to_owned());
        }
    }
    let legacy = c
        .environment()
        .get("VICTORY_CACHE_DIR")
        .map(|dir| PathBuf::from(expand(dir)));
    Cache::open(&home, id, keep, legacy.as_deref(), &listed)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn home() -> Result<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is missing")?;
    let home = PathBuf::from(local).join("VIctory");
    victory_core::ensure_outside_repo(&home)?;
    fs::create_dir_all(&home)?;
    Ok(home)
}

fn home_lock(home: &Path) -> Result<fs::File> {
    // Held until the launcher (including the game it owns) closes. Windows
    // releases the handle on exit, so an interrupted run leaves no stale lock.
    fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .share_mode(0)
        .open(home.join("launcher.lock"))
        .context("opening the launcher lock (another Valhalla launcher may be running)")
}

fn keep(c: &Choices) -> Result<()> {
    let _guard = CACHE_ACCESS.lock().unwrap_or_else(|e| e.into_inner());
    let home = home()?;
    let temp = home.join(format!("launcher-{}.tmp", std::process::id()));
    fs::write(&temp, c.saved())?;
    fs::rename(temp, home.join("launcher.txt"))?;
    Ok(())
}

pub(crate) fn import(path: &Path) -> Result<()> {
    let mut c = Choices::from_ini(
        &fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?,
    )?;
    let home = home()?;
    let _lock = home_lock(&home)?;
    let exe = std::env::current_exe()?;
    let old = kept(&home, &exe)?;
    c.builds = old.builds;
    c.selected_build = old.selected_build;
    if !c.root.is_empty() {
        let imported = PathBuf::from(expand(&c.root)).join(r"target\diag\valhalla.exe");
        if imported.is_file() {
            c.selected_build = std::path::absolute(imported)?
                .to_string_lossy()
                .into_owned();
            if c.build().is_none() {
                c.builds.push(choices::Build {
                    exe: c.selected_build.clone(),
                    cache: String::new(),
                });
            }
        }
    }
    keep(&c)?;
    println!("Imported {}", path.display());
    Ok(())
}

fn kept(home: &Path, exe: &Path) -> Result<Choices> {
    let mut c = match fs::read_to_string(home.join("launcher.txt")) {
        Ok(text) => Choices::from_ini(&text)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Choices::default(),
        Err(e) => return Err(e).context("reading launcher.txt"),
    };
    c.discover_builds(&exe.to_string_lossy());
    if game_path(&c).is_file() {
        return Ok(c);
    }
    let beside = exe.with_file_name(TITLE);
    let configured = victory_core::Config::load()
        .ok()
        .and_then(|cfg| cfg.game_dir)
        .map(|dir| dir.join(TITLE));
    let profile = c
        .environment()
        .get("VICTORY_GAME_DIR")
        .map(|dir| PathBuf::from(expand(dir)).join(TITLE));
    let candidates = [Some(beside), configured, profile];
    if let Some(found) = candidates.into_iter().flatten().find(|p| p.is_file()) {
        c.exe = found.to_string_lossy().into_owned();
    }
    Ok(c)
}

struct Launch {
    exe: PathBuf,
    cwd: PathBuf,
    game: PathBuf,
    console: String,
    env: Env,
    logs: PathBuf,
    stamp: String,
    cache: PathBuf,
    old_build: bool,
    priority: u32,
}

impl Launch {
    fn new(c: &Choices, cache: PathBuf) -> Result<Self> {
        let build = c.build().context("choose a Valhalla build")?;
        let exe = std::path::absolute(&build.exe)?;
        let game = std::path::absolute(game_path(c))?;
        let dir = game.parent().context("the game directory was not found")?;
        let cwd = build_root(&exe);
        let stamp = format!(
            "valhalla-{}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_millis(),
            std::process::id()
        );
        let logs = std::path::absolute(c.logs())?;
        let env = job_env(c, dir, &cache, &stamp);
        Ok(Self {
            exe,
            cwd,
            game,
            console: c.console.clone(),
            env,
            logs,
            stamp,
            cache,
            old_build: build.is_old(),
            priority: 0,
        })
    }

    fn command(&self, job: Job) -> Command {
        let mut cmd = self.runtime_command(&self.exe);
        cmd.args(job.arguments());
        cmd
    }

    fn runtime_command(&self, exe: &Path) -> Command {
        let mut cmd = Command::new(exe);
        for (key, _) in std::env::vars_os() {
            if key
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("VICTORY_")
            {
                cmd.env_remove(key);
            }
        }
        cmd.envs(&self.env)
            .current_dir(&self.cwd)
            .stdin(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW | self.priority);
        cmd
    }

    fn probe_command(&self, exe: &Path) -> Result<Command> {
        let mut command = self.runtime_command(&std::env::current_exe()?);
        command.arg(probe::CHILD_ARG).arg(exe);
        Ok(command)
    }

    fn probe_output(
        &self,
        command: &mut Command,
        cancellation: &Cancellation,
        timeout: Duration,
    ) -> Result<Option<std::process::Output>> {
        let output = probe::output(command, cancellation, timeout)?;
        if output.is_none() {
            let args: Vec<_> = command.get_args().skip(1).collect();
            let message = format!(
                "Launcher probe timed out after {} s: {args:?}",
                timeout.as_secs()
            );
            tracing::warn!("{message}");
            if let Ok(()) = fs::create_dir_all(&self.logs)
                && let Ok(mut log) = fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(self.logs.join("launcher-probes.log"))
            {
                let _ = writeln!(log, "{} {message}", self.stamp);
            }
        }
        Ok(output)
    }

    fn probe_capabilities(&self, cancellation: &Cancellation) -> Capabilities {
        let help = |args: &[&str]| {
            let mut command = self.probe_command(&self.exe).ok()?;
            command.args(args).arg("--help");
            let out = self
                .probe_output(&mut command, cancellation, probe::HELP_TIMEOUT)
                .ok()??;
            out.status
                .success()
                .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
        };
        let shaders = help(&["shaders"]).is_some();
        let warm = help(&["warm"]);
        Capabilities {
            shaders,
            warm_used: warm.as_ref().is_some_and(|help| help.contains("--used")),
            warm_all: warm.is_some(),
            warm_check: warm.as_ref().is_some_and(|help| help.contains("--check")),
            warm_check_console: warm.as_ref().is_some_and(|help| help.contains("--console")),
            warm_check_exe: warm.as_ref().is_some_and(|help| help.contains("[EXE]")),
            shader_progress: shaders && help(&["shaders", "--progress"]).is_some(),
            warm_progress: warm.is_some() && help(&["warm", "--progress"]).is_some(),
            status: help(&["launcher-status"]).is_some(),
        }
    }

    fn cache_health(
        &self,
        capabilities: Capabilities,
        cancellation: &Cancellation,
    ) -> Result<CacheHealth> {
        self.cache_status(capabilities, cancellation)
            .map(|(health, _)| health)
    }

    fn cache_status(
        &self,
        capabilities: Capabilities,
        cancellation: &Cancellation,
    ) -> Result<(CacheHealth, String)> {
        if capabilities.warm_check {
            let mut command = self.probe_command(&self.exe)?;
            command.args(["warm", "--check"]).env("VICTORY_LOG", "warn");
            if capabilities.warm_check_console {
                command.args(["--console", &self.console]);
            }
            if capabilities.warm_check_exe {
                command.arg(&self.game);
            }
            if let Some(result) =
                self.probe_output(&mut command, cancellation, probe::CACHE_TIMEOUT)?
                && result.status.success()
                && let Some((counts, line)) = String::from_utf8_lossy(&result.stdout)
                    .lines()
                    .find_map(|line| Some((CheckedCache::parse(line)?, line.to_owned())))
            {
                return Ok((CacheHealth::Checked(counts), line));
            }
        }
        let counts = self.approximate_counts(capabilities, cancellation)?;
        Ok((CacheHealth::Approximate(counts), counts.line()))
    }

    fn approximate_counts(
        &self,
        capabilities: Capabilities,
        cancellation: &Cancellation,
    ) -> Result<Counts> {
        let approx = !capabilities.status;
        let own = std::env::current_exe()?;
        let mut cmd = self.probe_command(if approx { &own } else { &self.exe })?;
        cmd.arg("launcher-status")
            .arg(
                self.game
                    .parent()
                    .context("the game directory was not found")?,
            )
            .arg(&self.cache);
        if approx {
            cmd.arg("--approx");
            // The Old build predates the Port's opt-in translator switch.
            if self.old_build {
                cmd.env_remove("VICTORY_PARTICLE_KNEE");
            }
        }
        let result = self
            .probe_output(&mut cmd, cancellation, probe::CACHE_TIMEOUT)?
            .context("Cache status is unknown because launcher-status timed out")?;
        anyhow::ensure!(
            result.status.success(),
            "Cache status check failed: {}",
            String::from_utf8_lossy(&result.stderr).trim()
        );
        String::from_utf8_lossy(&result.stdout)
            .lines()
            .find_map(Counts::parse)
            .context("the build did not report its cache status")
    }
}

fn job_env(c: &Choices, game_dir: &Path, cache: &Path, stamp: &str) -> Env {
    let mut env = c.environment();
    for value in env.values_mut() {
        *value = expand(value).replace("{STAMP}", stamp);
    }
    // These two values are owned by the launcher. A legacy CACHE_DIR is a
    // migration input only; selecting a game always selects its archives.
    env.insert(
        "VICTORY_CACHE_DIR".into(),
        cache.to_string_lossy().into_owned(),
    );
    env.insert(
        "VICTORY_GAME_DIR".into(),
        game_dir.to_string_lossy().into_owned(),
    );
    env
}

/// Does the requested jobs one after the other, up to the first failure.
fn start(window: HWND, requested: Vec<Job>, c: Choices) {
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    PREPARATION.reset();
    if let Some(&job) = requested.first().filter(|&&job| job != Job::Play) {
        window::progress(
            window,
            Some(Progress::pending(
                job.name(),
                "Checking the selected build...",
                job.note(),
            )),
        );
    }
    let target = window as usize;
    std::thread::spawn(move || {
        let mut last = requested.first().copied().unwrap_or(Job::Play);
        let result = (|| -> Result<u32> {
            let launch = Launch::new(&c, build_cache(&c)?.dir)?;
            anyhow::ensure!(launch.game.is_file(), "the game's executable was not found");
            fs::create_dir_all(&launch.logs)?;
            let auto = requested.last() == Some(&Job::Play) && c.prepare;
            let capabilities = if auto || requested != [Job::Play] {
                launch.probe_capabilities(&PREPARATION)
            } else {
                Capabilities::default()
            };
            let jobs = if auto && (capabilities.shaders || capabilities.warm_used) {
                window::status(target as HWND, "Checking the selected build's cache ...");
                window::progress(
                    target as HWND,
                    Some(Progress::pending(
                        "Checking cache",
                        "Reading the shader and pipeline inventories...",
                        None,
                    )),
                );
                let result = launch.cache_health(capabilities, &PREPARATION);
                if PREPARATION.requested() {
                    return Ok(CANCELLED_CODE);
                }
                let counts = result?;
                let mut jobs = Vec::new();
                if capabilities.shaders && counts.needs_translate() {
                    jobs.push(Job::Shaders);
                }
                if capabilities.warm_used && counts.used().missing > 0 {
                    jobs.push(Job::Warm);
                }
                jobs.push(Job::Play);
                jobs
            } else {
                requested
            };
            let prep_steps = jobs.iter().filter(|j| **j != Job::Play).count();
            let prep_log = launch.logs.join("launcher-output.txt");
            for (i, job) in jobs.into_iter().enumerate() {
                if PREPARATION.requested() {
                    return Ok(CANCELLED_CODE);
                }
                anyhow::ensure!(
                    capabilities.supports(job),
                    "the selected build does not support {}",
                    job.arguments().join(" ")
                );
                last = job;
                window::status(target as HWND, &format!("{} ...", job.name()));
                let failed = if job == Job::Play {
                    window::progress(target as HWND, None);
                    play(&launch, target as HWND)?
                } else {
                    run_with_progress(
                        job,
                        i + 1,
                        prep_steps,
                        &launch,
                        &prep_log,
                        RunOptions {
                            append_log: i > 0,
                            supports_progress: match job {
                                Job::Shaders => capabilities.shader_progress,
                                _ => capabilities.warm_progress,
                            },
                            ..RunOptions::default()
                        },
                        |p| window::progress(target as HWND, Some(p)),
                    )?
                };
                if failed != 0 {
                    return Ok(failed);
                }
            }
            Ok(0)
        })();
        window::progress(target as HWND, None);
        let code = match result {
            Ok(code) => code,
            Err(e) => {
                window::say(target as HWND, &format!("{e:#}"));
                u32::MAX
            }
        };
        window::done(target as HWND, code, last);
    });
}

fn play_command(launch: &Launch) -> Command {
    let mut command = launch.command(Job::Play);
    command
        .arg(&launch.game)
        .args(["--console", launch.console.as_str(), "--execute"]);
    command
}

fn play(launch: &Launch, window: HWND) -> Result<u32> {
    let out = fs::File::create(launch.logs.join(format!("{}.log", launch.stamp)))?;
    let err = fs::File::create(launch.logs.join(format!("{}.err", launch.stamp)))?;
    let mut child = play_command(launch)
        .stdout(out)
        .stderr(err)
        .spawn()
        .context("starting Valhalla")?;
    window::hide(window);
    Ok(child.wait()?.code().unwrap_or(-1) as u32)
}

pub(crate) fn run() -> Result<()> {
    let result = (|| {
        let home = home()?;
        let _lock = home_lock(&home)?;
        let exe = std::env::current_exe()?;
        let choices = kept(&home, &exe)?;
        window::run(choices, exe.to_string_lossy().into_owned())
    })();
    if let Err(ref error) = result {
        window::say(std::ptr::null_mut(), &format!("{error:#}"));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launched_environment_uses_the_selected_archives_and_build_cache() {
        let mut c = Choices::default();
        c.extra = "VICTORY_CACHE_DIR=elsewhere; VICTORY_DSTORAGE_LOG={STAMP}.log".into();
        let env = job_env(
            &c,
            Path::new("archives"),
            Path::new("cache-build-test"),
            "run-stamp",
        );
        assert_eq!(env["VICTORY_CACHE_DIR"], "cache-build-test");
        assert_eq!(env["VICTORY_GAME_DIR"], "archives");
        assert_eq!(env["VICTORY_DSTORAGE_LOG"], "run-stamp.log");
        assert_eq!(env["VICTORY_FIDELITYFX_FRAMEGEN"], "4");
    }

    #[test]
    fn commands_use_the_selected_build_and_tree() -> Result<()> {
        let exe = r"H:\Runtime Copies\custom\target\diag\valhalla.exe";
        let c = Choices::from_ini(&format!(
            "CONSOLE=series-x\nSELECTED_BUILD={exe}\nBUILD_EXE_00000000={exe}\n"
        ))?;
        let launch = Launch::new(&c, PathBuf::from("cache"))?;
        for (job, args) in [
            (Job::Play, &["run"][..]),
            (Job::Shaders, &["shaders"][..]),
            (Job::Warm, &["warm", "--used"][..]),
            (Job::WarmAll, &["warm"][..]),
        ] {
            let cmd = launch.command(job);
            assert_eq!(cmd.get_program(), exe);
            assert_eq!(
                cmd.get_current_dir(),
                Some(Path::new(r"H:\Runtime Copies\custom"))
            );
            assert_eq!(cmd.get_args().collect::<Vec<_>>(), args);
        }
        let cmd = play_command(&launch);
        assert_eq!(cmd.get_program(), exe);
        assert_eq!(cmd.get_current_dir(), Some(launch.cwd.as_path()));
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            [
                std::ffi::OsStr::new("run"),
                launch.game.as_os_str(),
                std::ffi::OsStr::new("--console"),
                std::ffi::OsStr::new("series-x"),
                std::ffi::OsStr::new("--execute"),
            ],
        );
        let explicit = cmd
            .get_envs()
            .filter_map(|(key, value)| {
                Some((key.to_str()?.to_owned(), value?.to_str()?.to_owned()))
            })
            .collect::<Env>();
        assert_eq!(explicit, launch.env);
        assert_eq!(
            explicit["VICTORY_GAME_DIR"],
            launch.game.parent().unwrap().to_str().unwrap()
        );
        assert_eq!(explicit["VICTORY_CACHE_DIR"], "cache");
        Ok(())
    }

    #[test]
    fn reads_shader_and_pipeline_progress() {
        let p = parse_progress("PROGRESS shaders 8 10 1445 3", Job::Shaders, 1, 2).unwrap();
        assert_eq!((p.done, p.total, p.step, p.steps), (8, 10, 1, 2));
        assert!(p.detail.contains("1,445"));
        let p = parse_progress("PROGRESS warm 5 20 0 5 65", Job::Warm, 2, 2).unwrap();
        assert_eq!((p.done, p.total, p.step, p.steps), (5, 20, 2, 2));
        assert!(p.detail.contains("1m 05s"));
        assert!(p.since.is_none());
    }

    #[test]
    fn fallback_reports_elapsed_output_and_read_only_cache_activity() -> Result<()> {
        let cache = tempfile::tempdir()?;
        let pipelines = cache.path().join("pipelines");
        fs::create_dir(&pipelines)?;
        let done = pipelines.join("warm-done.txt");
        let log = pipelines.join("warm-log.txt");
        fs::write(&done, "prior run\n")?;
        fs::write(&log, "prior log\n")?;

        let mut activity = Activity::new(Job::WarmAll, 2, 3, cache.path(), false);
        let p = activity.sample(cache.path()).unwrap();
        let since = p.since.unwrap();
        assert_eq!((p.step, p.steps, p.total), (2, 3, 0));
        assert!(p.note.unwrap().contains("resume"));
        assert!(p.detail_at(since).contains("0s elapsed"));
        assert!(
            p.detail_at(since + Duration::from_secs(61))
                .contains("1m 01s elapsed")
        );
        assert_eq!(p.detail, "Waiting for runtime output...");

        activity.line(&"a".repeat(200));
        activity.line("   ");
        let line = activity.sample(cache.path()).unwrap().detail;
        assert_eq!(line.chars().count(), 101);
        assert!(line.ends_with('…'));

        fs::write(&log, "prior log\nnew log\n")?;
        assert!(
            activity
                .sample(cache.path())
                .unwrap()
                .detail
                .contains("warm log")
        );
        fs::write(&done, "prior run\nnew result\n")?;
        assert!(
            activity
                .sample(cache.path())
                .unwrap()
                .detail
                .contains("results")
        );
        assert_eq!(fs::read_to_string(done)?, "prior run\nnew result\n");
        assert_eq!(fs::read_to_string(log)?, "prior log\nnew log\n");
        Ok(())
    }

    #[test]
    fn cancelling_an_inspection_leaves_preparation_running() -> Result<()> {
        let prepare = Cancellation::new();
        let inspect = Cancellation::new();
        let start = || {
            Command::new("ping.exe")
                .args(["-n", "8", "127.0.0.1"])
                .stdout(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
        };
        let mut prep_child = start()?;
        let _prep_job = attach_job(&mut prep_child, &prepare)?;
        let mut inspect_child = start()?;
        let _inspect_job = attach_job(&mut inspect_child, &inspect)?;

        inspect.cancel();
        assert_eq!(inspect_child.wait()?.code(), Some(CANCELLED_CODE as i32));
        assert!(prep_child.try_wait()?.is_none());
        prepare.cancel();
        assert_eq!(prep_child.wait()?.code(), Some(CANCELLED_CODE as i32));
        Ok(())
    }
}

/// Binds a spawned child to a kill-on-close Job Object so cancellation
/// terminates the entire process tree.
struct JobGuard<'a> {
    handle: HANDLE,
    cancellation: &'a Cancellation,
}

impl<'a> JobGuard<'a> {
    fn attach(process: HANDLE, cancellation: &'a Cancellation) -> Result<Self> {
        // SAFETY: standard Win32 Job Object creation and assignment.
        unsafe {
            let h = CreateJobObjectW(null(), null());
            if h.is_null() {
                return Err(std::io::Error::last_os_error()).context("creating a preparation job");
            }
            let job = Self {
                handle: h,
                cancellation,
            };
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == 0
            {
                return Err(std::io::Error::last_os_error())
                    .context("configuring the preparation job");
            }
            if AssignProcessToJobObject(h, process) == 0 {
                return Err(std::io::Error::last_os_error())
                    .context("attaching the preparation process");
            }
            if let Ok(mut slot) = cancellation.active.lock() {
                *slot = Some(h as usize);
            }
            Ok(job)
        }
    }
}

impl Drop for JobGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.cancellation.active.lock()
            && *slot == Some(self.handle as usize)
        {
            *slot = None;
        }
        // SAFETY: owned handle returned by `CreateJobObjectW`.
        unsafe { CloseHandle(self.handle) };
    }
}

fn attach_job<'a>(
    child: &mut std::process::Child,
    cancellation: &'a Cancellation,
) -> Result<JobGuard<'a>> {
    let guard = match JobGuard::attach(child.as_raw_handle() as HANDLE, cancellation) {
        Ok(job) => job,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    };
    if cancellation.requested() {
        cancellation.cancel();
    }
    Ok(guard)
}

struct Activity {
    fallback: Option<Progress>,
    warm_lengths: Option<[u64; 2]>,
    journal: Option<overnight::Journal>,
}

impl Activity {
    fn new(job: Job, step: usize, steps: usize, cache: &Path, overnight: bool) -> Self {
        let mut progress =
            Progress::pending(job.name(), "Waiting for runtime output...", job.note());
        progress.step = step;
        progress.steps = steps;
        Self {
            fallback: Some(progress),
            warm_lengths: matches!(job, Job::Warm | Job::WarmAll).then(|| warm_lengths(cache)),
            journal: (overnight && matches!(job, Job::Warm | Job::WarmAll))
                .then(|| overnight::Journal::new(cache)),
        }
    }

    fn line(&mut self, line: &str) {
        let line = line.trim();
        if let Some(progress) = &mut self.fallback
            && !line.is_empty()
        {
            let mut chars = line.chars().filter(|ch| !ch.is_control());
            let mut detail: String = chars.by_ref().take(100).collect();
            if chars.next().is_some() {
                detail.push('…');
            }
            if !detail.is_empty() {
                progress.detail = detail;
            }
            if self.journal.is_some()
                && let Some(total) = overnight::warm_total(line)
            {
                progress.total = total;
            }
        }
    }

    fn sample(&mut self, cache: &Path) -> Option<Progress> {
        let progress = self.fallback.as_mut()?;
        if let Some(journal) = &mut self.journal {
            progress.done += journal.records().count();
            if progress.total > 0 || progress.done > 0 {
                progress.detail = if progress.total > 0 {
                    format!(
                        "{} / {} attempted",
                        fmt_num(progress.done),
                        fmt_num(progress.total)
                    )
                } else {
                    format!("{} attempts recorded", fmt_num(progress.done))
                };
                return Some(progress.clone());
            }
        }
        if let Some(previous) = &mut self.warm_lengths {
            let lengths = warm_lengths(cache);
            if lengths[0] > previous[0] {
                progress.detail = "Pipeline results are being recorded".into();
            } else if lengths[1] > previous[1] {
                progress.detail = "Pipeline workers are writing to the warm log".into();
            }
            *previous = lengths;
        }
        Some(progress.clone())
    }
}

#[derive(Default)]
struct RunOptions {
    append_log: bool,
    supports_progress: bool,
    overnight: bool,
}

fn warm_lengths(cache: &Path) -> [u64; 2] {
    ["warm-done.txt", "warm-log.txt"].map(|file| {
        fs::metadata(cache.join("pipelines").join(file)).map_or(0, |metadata| metadata.len())
    })
}

/// Runs a headless shader-translation or pipeline-warming child process with
/// piped output, streaming live `PROGRESS` lines into the launcher UI while
/// mirroring normal output into `launcher-output.txt`.
fn run_with_progress(
    job: Job,
    step: usize,
    steps: usize,
    launch: &Launch,
    log_path: &Path,
    options: RunOptions,
    publish: impl Fn(Progress) + Sync,
) -> Result<u32> {
    let mut cmd = launch.command(job);
    if job == Job::Shaders {
        cmd.arg(
            launch
                .game
                .parent()
                .context("the game directory was not found")?,
        );
    }
    if options.supports_progress {
        cmd.arg("--progress");
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(options.append_log)
        .truncate(!options.append_log)
        .open(log_path)?;
    let mut activity = Activity::new(job, step, steps, &launch.cache, options.overnight);
    publish(activity.sample(&launch.cache).unwrap());
    let mut child = cmd
        .spawn()
        .with_context(|| format!("{} could not be started", job.name()))?;
    let job_guard = attach_job(&mut child, &PREPARATION)?;
    let mut log_file = log_file;
    let _ = writeln!(log_file, "=== {} ===", job.name());
    let log = Mutex::new(log_file);
    let activity = Mutex::new(activity);

    let read = |pipe: &mut dyn std::io::Read, stdout: bool| {
        for bytes in BufReader::new(pipe).split(b'\n').map_while(Result::ok) {
            let line = String::from_utf8_lossy(&bytes);
            let line = line.trim_end_matches('\r');
            {
                let mut activity = activity.lock().unwrap_or_else(|e| e.into_inner());
                if stdout && let Some(p) = parse_progress(line, job, step, steps) {
                    activity.fallback = None;
                    publish(p);
                    continue;
                }
                activity.line(line);
            }
            if let Ok(mut f) = log.lock() {
                let _ = writeln!(f, "{line}");
            }
        }
    };
    // Drain both pipes independently so elapsed time and cache activity can be
    // shown even when the runtime has nothing to log or writes only to stderr.
    let code = std::thread::scope(|scope| {
        let read = &read;
        if let Some(mut out) = child.stdout.take() {
            scope.spawn(move || read(&mut out, true));
        }
        if let Some(mut err) = child.stderr.take() {
            scope.spawn(move || read(&mut err, false));
        }
        let mut next_sample = Instant::now() + Duration::from_secs(2);
        let result = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status.code().unwrap_or(-1) as u32),
                Err(error) => break Err(error),
                Ok(None) => {}
            }
            let now = Instant::now();
            if now >= next_sample {
                let mut activity = activity.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(progress) = activity.sample(&launch.cache) {
                    publish(progress);
                }
                next_sample = now + Duration::from_secs(2);
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        // Close the job before joining the readers in case a descendant still
        // holds a pipe open after the parent exits.
        drop(job_guard);
        result
    })?;
    Ok(if PREPARATION.requested() {
        CANCELLED_CODE
    } else {
        code
    })
}
