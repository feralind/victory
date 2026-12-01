//! Line protocol consumed by the launcher for headless jobs.

use std::io::{self, Write};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub(crate) enum Line {
    Shaders {
        files_done: usize,
        files_total: usize,
        shaders_done: usize,
    },
    #[cfg(windows)]
    Warm {
        done: usize,
        total: usize,
        cached: usize,
        compiled: usize,
    },
}

impl Line {
    fn write(self, out: &mut impl Write, elapsed: u64) -> io::Result<()> {
        match self {
            Self::Shaders {
                files_done,
                files_total,
                shaders_done,
            } => {
                writeln!(
                    out,
                    "PROGRESS shaders {files_done} {files_total} {shaders_done} {elapsed}"
                )
            }
            #[cfg(windows)]
            Self::Warm {
                done,
                total,
                cached,
                compiled,
            } => {
                writeln!(
                    out,
                    "PROGRESS warm {done} {total} {cached} {compiled} {elapsed}"
                )
            }
        }
    }
}

pub(crate) struct Progress {
    started: Instant,
    last: Mutex<Instant>,
}

impl Progress {
    pub(crate) fn new(initial: Line) -> Self {
        let started = Instant::now();
        Self::emit(initial, 0);
        Self {
            started,
            last: Mutex::new(started),
        }
    }

    pub(crate) fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    pub(crate) fn update(&self, line: impl FnOnce() -> Line) {
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if now.duration_since(*last) >= Duration::from_millis(250) {
            Self::emit(line(), now.duration_since(self.started).as_secs());
            *last = now;
        }
    }

    pub(crate) fn finish(&self, line: Line) {
        Self::emit(line, self.elapsed().as_secs());
    }

    fn emit(line: Line, elapsed: u64) {
        let mut stdout = io::stdout().lock();
        let _ = line
            .write(&mut stdout, elapsed)
            .and_then(|()| stdout.flush());
    }
}

#[cfg(test)]
mod tests {
    use super::Line;

    #[test]
    fn formats_lines_for_the_launcher() {
        let mut out = Vec::new();
        Line::Shaders {
            files_done: 8,
            files_total: 10,
            shaders_done: 1445,
        }
        .write(&mut out, 3)
        .unwrap();
        assert_eq!(out, b"PROGRESS shaders 8 10 1445 3\n");

        #[cfg(windows)]
        {
            out.clear();
            Line::Warm {
                done: 5,
                total: 20,
                cached: 2,
                compiled: 3,
            }
            .write(&mut out, 65)
            .unwrap();
            assert_eq!(out, b"PROGRESS warm 5 20 2 3 65\n");
        }
    }
}
