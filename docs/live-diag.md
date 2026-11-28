# Live diagnostics log format, v1

On Windows, set VICTORY_SPIKE_EXPLAIN to positive milliseconds. Set VICTORY_LIVE=1 for the periodic line alone. SPIKE, LIVE and MARK are info-level records on the victory_gpu::live_diag target in the launcher's .err file. The tracing prefix may include an optional thread name or ANSI colour codes. Parse from the tag followed by v=1, then split the whitespace-delimited key=value tokens. Numbers use a decimal point. Records can arrive in a different order across worker threads.

## SPIKE

One line for each successful real host present with a preceding successful real present and an interval strictly above the configured threshold. frame is the 1-based title present ID and total_ms measures host Present return to host Present return. Generated frames and unsuccessful presents do not create interval boundaries.

| Fields | Meaning |
| --- | --- |
| pso_wait_ms, pending_pso, skipped, skipped_pending | Pipeline wait time, queued PSOs still in progress at present, dropped draws and dispatches, and the subset observed with a pending pipeline |
| shader_ms, list_record_ms, list_close_ms, list_close_wait_ms | First-use translation and cache lookup, host list record calls, host list close, and waiting at close for the asynchronous heap pass |
| heap_scan_ms, descriptor_wait_ms | Looking at buffer-view heap slots, and waiting for the heap's published descriptor records at submit |
| flight_wait_ms, settles, settle_sync_ms, settle_read_ms | Time and count of waits for flights, with synchronous and title-memory-read subsets |
| relay_idle_ms, relay_fetch_ms, readback_ms | Relay waiting for card work, relay fetch wait, and landing or synchronous copyback |
| upload_fill_ms, upload_fills, card_steps_cpu_ms, card_fills, card_copies, card_refused | CPU upload-fill batches or copies, and CPU preparation and decisions for GPU-side fills and copies |
| texture_refresh_ms, texture_upload_cpu_ms, texture_uploads | Refresh time across threads, recording texture uploads, and upload claims |
| residency_ms, residency_events, vram_refused, vram_budget_changes | MakeResident and mapping probes, texture sweeps without room or allocation refusals, and changes of at least 256 MiB seen by the existing DXGI budget meter |
| submit_prepare_ms, gpu_wait_ms, present_join_ms | Host submission preparation, synchronous submit-to-completion wall time, and waits at the title's queued presents |
| fg_prepare_ms, fg | Time preparing FG and one of armed, fallback or off |
| vram_used_bytes, vram_budget_bytes | Node 0 local DXGI usage and budget for this process in bytes, or na |
| area, camera | Area is na on this base. Camera is x,y,z in title world units when FidelityFX has a matching velocity-pass pose, or na. |

Stage timings use completed measurements observed since the prior present. They can overlap or sum across threads and can exceed total_ms. Work that straddles a boundary is attributed when its measured scope finishes. Pending observations can race pipeline completion.

## LIVE

Example:

    LIVE v=1 frame=1222 frames=19 seconds=1.001 real_fps=18.98 gen_fps_est=17.98 p99_ms=68.420 top1=submit_prepare_ms:27.100 top2=flight_wait_ms:17.110 top3=heap_scan_ms:9.300

Issued about once a second after the first successful present, including during stalls. frame is the latest success ID. frames counts intervals completed in the window. gen_fps_est counts one potential generated frame per armed real frame divided by the window length. p99_ms uses nearest rank. Empty windows report zero rates, p99_ms=na and empty rankings. The top fields give the named SPIKE metric and mean milliseconds per real frame, or -. Close and settle subsets and relay idle are excluded from ranking.

## MARK

Example:

    MARK v=1 frame=1222 timestamp_unix_ms=1795862512345 png=queued history=queued

One global hotkey request is accepted at a time. The next successful real present after the key is sampled supplies the frame. The key receipt timestamp identifies the full-resolution PNG at %LOCALAPPDATA%\VIctory\push\runs\marks\<timestamp_unix_ms>.png. If LOCALAPPDATA is absent, the path starts in the working directory at push\runs\marks. png is queued or unavailable. The worker publishes the PNG after readback and encoding. The image contains the real back buffer including the renderer's panel when enabled.

In the diagnostic profile, VICTORY_RECORD enables a mark history sidecar in the recorder's configured root, mark-<timestamp_unix_ms>.frames.log. It contains up to 120 recent intervals in order, using FRAME v=1 and the SPIKE fields. Non-spike FRAME rows have na for VRAM. history is queued or off. SlaktarnVI's replay recorder starts a forward capture when triggered by go. The hotkey writes the recent diagnostic history without starting that GPU-synchronizing capture.
