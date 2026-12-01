//! Win32 launcher and headless preparation jobs for Valhalla.
//! Adapted from ReTerryDavis/ReVIctory (925ac0a), GPL-3.0-or-later.
mod cache;
mod choices;
mod status;
pub(crate) use status::report_status;
mod window;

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
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CANCELLED_CODE: u32 = 0xC000_013A;
static BUSY: AtomicBool = AtomicBool::new(false);
static CANCELLED: AtomicBool = AtomicBool::new(false);
static CACHE_ACCESS: Mutex<()> = Mutex::new(());
static ACTIVE_JOB: Mutex<Option<usize>> = Mutex::new(None);

#[derive(Clone, Debug, PartialEq, Eq)]
struct Progress {
    step: usize,
    steps: usize,
    title: String,
    done: usize,
    total: usize,
    detail: String,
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
            })
        }
        _ => None,
    }
}

/// Terminates the active headless build/warm job tree (if any).
fn cancel() {
    CANCELLED.store(true, Ordering::Release);
    if let Ok(guard) = ACTIVE_JOB.lock()
        && let Some(raw) = *guard
    {
        // SAFETY: valid Job Object handle owned while the child runs.
        unsafe { TerminateJobObject(raw as HANDLE, CANCELLED_CODE) };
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
            .creation_flags(CREATE_NO_WINDOW);
        cmd
    }

    fn capabilities(&self) -> Capabilities {
        let help = |args: &[&str]| {
            let out = self
                .runtime_command(&self.exe)
                .args(args)
                .arg("--help")
                .output()
                .ok()?;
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
            warm_check_console: warm.as_ref().is_some_and(|help| help.contains("--console")),
            warm_check_exe: warm.as_ref().is_some_and(|help| help.contains("[EXE]")),
            shader_progress: shaders && help(&["shaders", "--progress"]).is_some(),
            warm_progress: warm.is_some() && help(&["warm", "--progress"]).is_some(),
            status: help(&["launcher-status"]).is_some(),
        }
    }

    fn cache_health(&self, capabilities: Capabilities, cancellable: bool) -> Result<CacheHealth> {
        if capabilities.warm_all {
            let mut command = self.runtime_command(&self.exe);
            command.args(["warm", "--check"]).env("VICTORY_LOG", "warn");
            if capabilities.warm_check_console {
                command.args(["--console", &self.console]);
            }
            if capabilities.warm_check_exe {
                command.arg(&self.game);
            }
            let result = cache_output(&mut command, cancellable)?;
            if result.status.success()
                && let Some(counts) = String::from_utf8_lossy(&result.stdout)
                    .lines()
                    .find_map(CheckedCache::parse)
            {
                return Ok(CacheHealth::Checked(counts));
            }
            anyhow::ensure!(
                !cancellable || !CANCELLED.load(Ordering::Acquire),
                "cache check cancelled"
            );
        }
        self.approximate_counts(capabilities, cancellable)
            .map(CacheHealth::Approximate)
    }

    fn approximate_counts(&self, capabilities: Capabilities, cancellable: bool) -> Result<Counts> {
        let approx = !capabilities.status;
        let own = std::env::current_exe()?;
        let mut cmd = self.runtime_command(if approx { &own } else { &self.exe });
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
        let result = cache_output(&mut cmd, cancellable)?;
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

fn cache_output(command: &mut Command, cancellable: bool) -> Result<std::process::Output> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("starting the cache status check")?;
    let _guard = attach_job(&mut child, cancellable)?;
    Ok(child.wait_with_output()?)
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
    CANCELLED.store(false, Ordering::Release);
    let target = window as usize;
    std::thread::spawn(move || {
        let mut last = Job::Play;
        let result = (|| -> Result<u32> {
            let launch = Launch::new(&c, build_cache(&c)?.dir)?;
            anyhow::ensure!(launch.game.is_file(), "the game's executable was not found");
            fs::create_dir_all(&launch.logs)?;
            let auto = requested.last() == Some(&Job::Play) && c.prepare;
            let capabilities = if auto || requested != [Job::Play] {
                launch.capabilities()
            } else {
                Capabilities::default()
            };
            let jobs = if auto && (capabilities.shaders || capabilities.warm_used) {
                window::status(target as HWND, "Checking the selected build's cache ...");
                window::progress(
                    target as HWND,
                    Some(Progress {
                        step: 1,
                        steps: 1,
                        title: "Checking cache".into(),
                        done: 0,
                        total: 0,
                        detail: "Reading the shader and pipeline inventories...".into(),
                    }),
                );
                let result = launch.cache_health(capabilities, true);
                if CANCELLED.load(Ordering::Acquire) {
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
                if CANCELLED.load(Ordering::Acquire) {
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
                    play(&launch, &c, target as HWND)?
                } else {
                    run_with_progress(
                        job,
                        i + 1,
                        prep_steps,
                        &launch,
                        &prep_log,
                        i > 0,
                        target as HWND,
                        match job {
                            Job::Shaders => capabilities.shader_progress,
                            _ => capabilities.warm_progress,
                        },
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

fn play(launch: &Launch, c: &Choices, window: HWND) -> Result<u32> {
    let out = fs::File::create(launch.logs.join(format!("{}.log", launch.stamp)))?;
    let err = fs::File::create(launch.logs.join(format!("{}.err", launch.stamp)))?;
    let mut child = launch
        .command(Job::Play)
        .arg(&launch.game)
        .args(["--console", c.console.as_str(), "--execute"])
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
        let c = Choices::from_ini(&format!("SELECTED_BUILD={exe}\nBUILD_EXE_00000000={exe}\n"))?;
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
    }
}

/// Guard that binds a spawned child to a kill-on-close Job Object and exposes
/// it in [`ACTIVE_JOB`] so [`cancel`] kills the entire process tree.
struct JobGuard(HANDLE);

impl JobGuard {
    fn attach(process: HANDLE, cancellable: bool) -> Result<Self> {
        // SAFETY: standard Win32 Job Object creation and assignment.
        unsafe {
            let h = CreateJobObjectW(null(), null());
            if h.is_null() {
                return Err(std::io::Error::last_os_error()).context("creating a preparation job");
            }
            let job = Self(h);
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
            if cancellable && let Ok(mut slot) = ACTIVE_JOB.lock() {
                *slot = Some(h as usize);
            }
            Ok(job)
        }
    }
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        if let Ok(mut slot) = ACTIVE_JOB.lock()
            && *slot == Some(self.0 as usize)
        {
            *slot = None;
        }
        // SAFETY: owned handle returned by `CreateJobObjectW`.
        unsafe { CloseHandle(self.0) };
    }
}

fn attach_job(child: &mut std::process::Child, cancellable: bool) -> Result<JobGuard> {
    let guard = match JobGuard::attach(child.as_raw_handle() as HANDLE, cancellable) {
        Ok(job) => job,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    };
    if cancellable && CANCELLED.load(Ordering::Acquire) {
        cancel();
    }
    Ok(guard)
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
    append_log: bool,
    window: HWND,
    supports_progress: bool,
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
    if supports_progress {
        cmd.arg("--progress");
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(append_log)
        .truncate(!append_log)
        .open(log_path)?;
    let mut child = cmd
        .spawn()
        .with_context(|| format!("{} could not be started", job.name()))?;
    let _job_guard = attach_job(&mut child, true)?;

    let log = std::sync::Arc::new(Mutex::new(log_file));
    if let Ok(mut f) = log.lock() {
        let _ = writeln!(f, "=== {} ===", job.name());
    }

    // Drain stderr on a helper thread so the pipe can never deadlock.
    let stderr_handle = child.stderr.take().map(|err| {
        let log = std::sync::Arc::clone(&log);
        std::thread::spawn(move || {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                if let Ok(mut f) = log.lock() {
                    let _ = writeln!(f, "{line}");
                }
            }
        })
    });

    window::progress(
        window,
        Some(Progress {
            step,
            steps,
            title: job.name().to_owned(),
            done: 0,
            total: 0,
            detail: "Starting...".to_owned(),
        }),
    );

    if let Some(out) = child.stdout.take() {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if let Some(p) = parse_progress(&line, job, step, steps) {
                window::progress(window, Some(p));
            } else if let Ok(mut f) = log.lock() {
                let _ = writeln!(f, "{line}");
            }
        }
    }
    if let Some(h) = stderr_handle {
        let _ = h.join();
    }
    let code = child.wait()?.code().unwrap_or(-1) as u32;
    Ok(if CANCELLED.load(Ordering::Acquire) {
        CANCELLED_CODE
    } else {
        code
    })
}
