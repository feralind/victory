use std::io::{self, Read as _, Write as _};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::WaitForSingleObject;

use super::{CREATE_NO_WINDOW, Cancellation, attach_job};

pub(super) const HELP_TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const CACHE_TIMEOUT: Duration = Duration::from_secs(120);
pub(super) const CHILD_ARG: &str = "--launcher-probe-child";

pub(crate) fn run_child() -> Option<Result<()>> {
    let mut args = std::env::args_os().skip(1);
    if args.next()?.as_os_str() != CHILD_ARG {
        return None;
    }
    // The launcher releases this pipe only after assigning us to its job.
    // If it exits first, EOF prevents us from starting an untracked runtime.
    if !await_start() {
        return Some(Ok(()));
    }
    Some((|| {
        let exe = args
            .next()
            .context("launcher probe executable is missing")?;
        let status = Command::new(exe)
            .args(args)
            .stdin(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .context("running the launcher probe")?;
        std::process::exit(status.code().unwrap_or(1));
    })())
}

fn await_start() -> bool {
    let mut signal = [0];
    io::stdin().read_exact(&mut signal).is_ok() && signal == [1]
}

pub(super) fn output(
    command: &mut Command,
    cancellation: &Cancellation,
    timeout: Duration,
) -> Result<Option<Output>> {
    anyhow::ensure!(!cancellation.requested(), "launcher probe cancelled");
    let started = Instant::now();
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("starting the launcher probe")?;
    let job = attach_job(&mut child, cancellation)?;
    let release = child.stdin.take().unwrap().write_all(&[1]);
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    std::thread::scope(|scope| {
        let out = scope.spawn(move || {
            let mut bytes = Vec::new();
            stdout.read_to_end(&mut bytes)?;
            io::Result::Ok(bytes)
        });
        let err = scope.spawn(move || {
            let mut bytes = Vec::new();
            stderr.read_to_end(&mut bytes)?;
            io::Result::Ok(bytes)
        });
        let completion = release.map(|()| {
            let remaining = timeout.saturating_sub(started.elapsed());
            let millis = remaining.as_millis().min(u128::from(u32::MAX - 1)) as u32;
            // SAFETY: the child owns the process handle throughout this wait.
            unsafe { WaitForSingleObject(child.as_raw_handle(), millis) }
        });
        // A descendant may still own a pipe after the root has exited.
        // Close the job before joining either reader, even on success.
        let completion = completion.and_then(|event| match event {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(io::Error::last_os_error()),
        });
        drop(job);
        let status = child.wait();
        anyhow::ensure!(!cancellation.requested(), "launcher probe cancelled");
        if !completion.context("waiting for the launcher probe")? {
            return Ok(None);
        }
        Ok(Some(Output {
            status: status?,
            stdout: out.join().unwrap()?,
            stderr: err.join().unwrap()?,
        }))
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::windows::io::FromRawHandle;
    use std::thread;

    use windows_sys::Win32::Foundation::ERROR_INVALID_PARAMETER;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};

    use super::*;

    fn fake_command(kind: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "launcher::probe::tests::fake_probe",
                "--nocapture",
            ])
            .env("VICTORY_TEST_LAUNCHER_PROBE", kind)
            .creation_flags(CREATE_NO_WINDOW);
        command
    }

    #[test]
    fn fake_probe() -> Result<()> {
        let Ok(kind) = std::env::var("VICTORY_TEST_LAUNCHER_PROBE") else {
            return Ok(());
        };
        if kind != "descendant" && !await_start() {
            return Ok(());
        }
        match kind.as_str() {
            "noisy" => {
                // The reader must drain stderr even while stdout is quiet.
                io::stderr().write_all(&vec![b'!'; 256 * 1024])?;
                io::stdout().write_all(b"probe result\n")?;
            }
            "tree" | "exit" => {
                let child = fake_command("descendant").stdin(Stdio::null()).spawn()?;
                if kind == "tree" {
                    fs::write(
                        std::env::var_os("VICTORY_TEST_PROBE_PID").unwrap(),
                        child.id().to_string(),
                    )?;
                    thread::sleep(Duration::from_secs(60));
                }
            }
            "descendant" => thread::sleep(Duration::from_secs(60)),
            _ => anyhow::bail!("unknown fake probe kind {kind}"),
        }
        Ok(())
    }

    #[test]
    fn launcher_probe_closes_inherited_pipes_after_success() -> Result<()> {
        let start = Instant::now();
        let result = output(
            &mut fake_command("exit"),
            &Cancellation::new(),
            HELP_TIMEOUT,
        )?
        .context("the probe timed out after leaving a descendant")?;
        assert!(result.status.success());
        assert!(start.elapsed() < HELP_TIMEOUT);
        Ok(())
    }

    #[test]
    fn launcher_probe_drains_stderr_while_waiting_for_stdout() -> Result<()> {
        let result = output(
            &mut fake_command("noisy"),
            &Cancellation::new(),
            HELP_TIMEOUT,
        )?
        .context("the noisy probe timed out")?;
        assert!(result.status.success());
        assert!(String::from_utf8_lossy(&result.stdout).contains("probe result"));
        assert_eq!(result.stderr, vec![b'!'; 256 * 1024]);
        Ok(())
    }

    #[test]
    fn launcher_probe_timeout_kills_descendant_holding_pipes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let pidfile = dir.path().join("descendant-pid");
        let timeout = Duration::from_secs(2);
        let start = Instant::now();
        let result = output(
            fake_command("tree").env("VICTORY_TEST_PROBE_PID", &pidfile),
            &Cancellation::new(),
            timeout,
        )?;
        assert!(result.is_none());
        assert!(start.elapsed() < Duration::from_secs(10));
        let pid: u32 = fs::read_to_string(pidfile)?.parse()?;
        // SAFETY: querying a PID recorded by the fake probe. If the process
        // still has a kernel object, wait for it to be signaled.
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if !handle.is_null() {
            // SAFETY: ownership of the open handle transfers to OwnedHandle.
            let process = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle) };
            assert_eq!(
                unsafe { WaitForSingleObject(process.as_raw_handle(), 1000) },
                WAIT_OBJECT_0
            );
        } else {
            assert_eq!(
                io::Error::last_os_error().raw_os_error(),
                Some(ERROR_INVALID_PARAMETER as i32)
            );
        }
        Ok(())
    }
}
