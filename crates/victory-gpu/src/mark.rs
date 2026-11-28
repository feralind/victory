use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::*};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows::Win32::Graphics::Direct3D12::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MOD_NOREPEAT, RegisterHotKey};
use windows_sys::Win32::UI::WindowsAndMessaging::{MSG, PM_REMOVE, PeekMessageW, WM_HOTKEY};

use crate::live_diag::Sample;

type Readback = (ID3D12Resource, D3D12_PLACED_SUBRESOURCE_FOOTPRINT);
const BUSY: u64 = u64::MAX;
static REQUEST: AtomicU64 = AtomicU64::new(0);

struct Mark {
    timestamp: u64,
    frame: u64,
    flight: u64,
    image: Option<Readback>,
    history: Vec<Sample>,
    history_folder: Option<PathBuf>,
}

fn worker() -> Option<&'static SyncSender<Mark>> {
    static WORKER: OnceLock<Option<SyncSender<Mark>>> = OnceLock::new();
    WORKER
        .get_or_init(|| {
            let key = crate::live_diag::mark_key()?;
            let (tx, rx) = sync_channel(1);
            match std::thread::Builder::new()
                .name("victory-mark".into())
                .spawn(move || run(key, rx))
            {
                Ok(_) => Some(tx),
                Err(error) => {
                    tracing::warn!(%error, "could not start the mark hotkey worker");
                    None
                }
            }
        })
        .as_ref()
}

pub(super) fn request() -> Option<u64> {
    worker()?;
    let stamp = REQUEST.load(Acquire);
    (stamp != 0 && stamp != BUSY).then_some(stamp)
}

pub(super) fn presented(
    timestamp: u64,
    frame: u64,
    flight: u64,
    image: Option<Readback>,
    meter: Option<&crate::live_diag::Meter>,
) {
    let Some(worker) = worker() else { return };
    if REQUEST
        .compare_exchange(timestamp, BUSY, AcqRel, Acquire)
        .is_err()
    {
        return;
    }
    #[cfg(feature = "diagnostics")]
    let history_folder = crate::replay::record::mark_history_folder();
    #[cfg(not(feature = "diagnostics"))]
    let history_folder: Option<PathBuf> = None;
    let history = if history_folder.is_some() {
        meter.map_or_else(Vec::new, crate::live_diag::Meter::history)
    } else {
        Vec::new()
    };
    if let Err(error) = worker.try_send(Mark {
        timestamp,
        frame,
        flight,
        image,
        history,
        history_folder,
    }) {
        REQUEST.store(0, Release);
        tracing::warn!(%error, frame, timestamp_unix_ms = timestamp, "mark worker could not accept the frame");
    }
}

fn run(key: u32, jobs: Receiver<Mark>) {
    victory_core::scheduling::background_worker();
    let folder = std::env::var_os("LOCALAPPDATA").map_or_else(
        || PathBuf::from("push").join("runs").join("marks"),
        |root| {
            PathBuf::from(root)
                .join("VIctory")
                .join("push")
                .join("runs")
                .join("marks")
        },
    );
    // A null window delivers WM_HOTKEY to this thread, independent of focus.
    // SAFETY: registering a hotkey for the calling thread.
    if unsafe { RegisterHotKey(null_mut(), 1, MOD_NOREPEAT, key) } == 0 {
        let error = std::io::Error::last_os_error();
        tracing::warn!(%error, key, "could not register the mark hotkey");
        return;
    }

    let mut pending = None::<Mark>;
    loop {
        let mut msg = MSG::default();
        // SAFETY: the destination points to a valid MSG for this thread.
        while unsafe { PeekMessageW(&mut msg, null_mut(), WM_HOTKEY, WM_HOTKEY, PM_REMOVE) } != 0 {
            let timestamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
            let _ = REQUEST.fetch_update(AcqRel, Acquire, |old| {
                (old == 0).then_some(timestamp.max(1))
            });
        }

        if let Some(mark) = pending.take() {
            if mark.image.is_none() || crate::host::submissions().1 >= mark.flight {
                save(&folder, mark);
                REQUEST.store(0, Release);
            } else {
                pending = Some(mark);
            }
        }

        if let Ok(mut mark) = jobs.recv_timeout(Duration::from_millis(8)) {
            tracing::info!(
                target: "victory_gpu::live_diag",
                "MARK v=1 frame={} timestamp_unix_ms={} png={} history={}",
                mark.frame,
                mark.timestamp,
                if mark.image.is_some() { "queued" } else { "unavailable" },
                if mark.history_folder.is_some() { "queued" } else { "off" },
            );
            if let Some(folder) = mark.history_folder.take() {
                let result = std::fs::File::create(
                    folder.join(format!("mark-{}.frames.log", mark.timestamp)),
                )
                .and_then(|mut file| crate::live_diag::write_history(&mut file, &mark.history));
                if let Err(error) = result {
                    tracing::warn!(%error, timestamp_unix_ms = mark.timestamp, "mark history dump failed");
                }
            }
            pending = Some(mark);
        }
    }
}

fn save(folder: &std::path::Path, mark: Mark) {
    if let Some((buffer, footprint)) = mark.image {
        let result = (|| -> anyhow::Result<()> {
            // SAFETY: the host signalled completion before this worker was
            // allowed to map the readback. The allocation owns all its rows.
            let mut data = null_mut();
            let rgb = unsafe {
                let bytes = buffer.GetDesc().Width as usize;
                buffer.Map(
                    0,
                    Some(&D3D12_RANGE {
                        Begin: 0,
                        End: bytes,
                    }),
                    Some(&mut data),
                )?;
                let rows = std::slice::from_raw_parts(data.cast::<u8>(), bytes);
                let rgb = crate::capture_image::rgb(
                    footprint.Footprint.Width,
                    footprint.Footprint.Height,
                    footprint.Footprint.RowPitch,
                    footprint.Footprint.Format.0,
                    rows,
                );
                buffer.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
                rgb
            }
            .ok_or_else(|| anyhow::anyhow!("unsupported or incomplete back buffer"))?;
            let png = crate::capture_image::png(
                footprint.Footprint.Width,
                footprint.Footprint.Height,
                &rgb,
            );
            std::fs::create_dir_all(folder)?;
            let path = folder.join(format!("{}.png", mark.timestamp));
            let temporary = path.with_extension("png.tmp");
            let saved =
                std::fs::write(&temporary, png).and_then(|()| std::fs::rename(&temporary, &path));
            if saved.is_err() {
                let _ = std::fs::remove_file(temporary);
            }
            saved?;
            Ok(())
        })();
        if let Err(error) = result {
            tracing::warn!(%error, timestamp_unix_ms = mark.timestamp, "mark screenshot failed");
        }
    }
}
