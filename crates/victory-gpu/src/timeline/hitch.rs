//! Sparse wait timings independent of the full timeline. Off unless
//! VICTORY_HITCH_WAIT=1 in a Windows diagnostics build.

use std::time::Instant;

#[inline]
pub fn enabled() -> bool {
    #[cfg(all(windows, feature = "diagnostics"))]
    {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("VICTORY_HITCH_WAIT").is_some_and(|v| v == "1"))
    }
    #[cfg(not(all(windows, feature = "diagnostics")))]
    false
}

/// Returns the starting time of an observed call, if enabled.
#[inline]
pub fn start() -> Option<Instant> {
    enabled().then(Instant::now)
}

/// Reports one completed slow call. Object IDs are process-local.
/// Detail is call-specific (for example a frame, page count or status index).
#[inline]
pub fn finish(started: Option<Instant>, op: &'static str, object: u64, detail: u64) {
    if let Some(started) = started {
        let elapsed = started.elapsed();
        if elapsed.as_millis() >= 100 {
            report(op, object, detail, elapsed);
        }
    }
}

#[cold]
fn report(op: &'static str, object: u64, detail: u64, elapsed: std::time::Duration) {
    #[cfg(all(windows, feature = "diagnostics"))]
    {
        // SAFETY: a plain query of the calling thread.
        let tid = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
        let thread = std::thread::current();
        let end_unix_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |t| t.as_millis() as u64);
        tracing::warn!(
            tid, thread = thread.name().unwrap_or("-"), op,
            object = format_args!("{object:#x}"), detail, end_unix_ms,
            ms = elapsed.as_secs_f64() * 1000.0, "HITCH_WAIT v=1"
        );
    }
    #[cfg(not(all(windows, feature = "diagnostics")))]
    let _ = (op, object, detail, elapsed);
}

/// For calls with several returns. Declare before dependent lock guards so
/// the report is written after those guards have been released.
pub struct Call(Option<Instant>, &'static str, u64, u64);

impl Call {
    pub fn new(op: &'static str, object: u64, detail: u64) -> Self {
        Self(start(), op, object, detail)
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        finish(self.0, self.1, self.2, self.3);
    }
}

#[cfg(windows)]
pub(crate) fn title_present(queue: usize) {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    if !enabled() {
        return;
    }
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    static LAST: AtomicU64 = AtomicU64::new(0);
    let us = ORIGIN.get_or_init(Instant::now).elapsed().as_micros() as u64 + 1;
    let last = LAST.swap(us, Ordering::Relaxed);
    let gap = us.saturating_sub(last);
    if last != 0 && gap >= 250_000 {
        report("between title Present entries", queue as u64, crate::queue::presented() + 1, Duration::from_micros(gap));
    }
}
