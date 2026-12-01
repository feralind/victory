# Valhalla — Port + xmem build

A fork of [SlaktarnVI](https://github.com/slaktarn700/slaktarnvi) (itself a fork of
[VIctory](https://github.com/Marvisak/VIctory)). It is a compatibility layer that runs an Xbox Series title
natively on a PC from files you supply. This branch (`port-xmem`) is tuned and tested on **Windows 11 with an
AMD Radeon RX 9070**. It runs natively, with no Proton or Wine.

**This repository contains no game files, code or assets, and no binaries built from them.**
You need your own legally obtained copy of the title. This project is not affiliated with or endorsed by the
title's developer or publisher, nor by Microsoft or AMD.

## Where it stands (2026-12-01)

Settings: 1920x1080 output, FSR Quality (0.6667 scale), FSR 4 frame generation, the Series S console
profile, ray tracing off.

| | Real frames (frame generation not counted) |
|---|---|
| Scripted opening, 30 s after the world loads (median of 3 runs) | **about 21-22 fps** |
| 1% low | about 7-9 fps |
| Shaders / pipelines | all 25,790 / 83,723 prepared ahead; 0 ms waiting for pipelines in play |

**What this branch adds on top of SlaktarnVI** (each one behind a `VICTORY_*` switch; the launcher turns on the
ones that tested well):

- **Launcher.** A Windows launcher (`valhalla.exe` with no arguments):
  - build and cache selection, with a cache-readiness check;
  - option explanations;
  - live progress for preparing shaders and pipelines;
  - **Overnight**: unattended preparation of the shader and pipeline cache, then optional sleep or shutdown;
  - controller navigation.
- **Controllers without Steam.** XInput pads, plus a direct HID reader for the Sony DualShock 4
  (`VICTORY_DS4`, on unless set to 0).
- **Faster preparation.** Shaders are translated ahead with `valhalla shaders`. Pipelines are warmed on 22
  threads, about 6x faster (`valhalla warm`, and `warm --check` for the cache status).
- **Fixes from other forks**, ported one by one and A/B-tested:
  - from [lobomfz/VIctory-xmem](https://github.com/lobomfz/VIctory-xmem): ambient probe filter, DSP phone
    fix, intro movie skip (`VICTORY_SKIP_BINK`);
  - from [crossducking/RAZDA4A-XEN](https://github.com/crossducking/RAZDA4A-XEN): the `VICTORY_RZ_*` switches;
  - from Marvisak: null constant buffer views (`VICTORY_NULL_CBV`) and the shader cache miss fix;
  - from hle-d3d12-amd: `VICTORY_WC_NO_BACK`;
  - exact scalar condition codes (`VICTORY_SCC_EXACT`);
  - an upload pool (`VICTORY_UPLOAD_POOL`).
- **`VICTORY_PORT_GUARD`**, on in the launcher: about +1 fps, and 3 ms less per frame on the submit thread
  (3-run A/B).
- **Upstream items** from SlaktarnVI: keyboard and mouse, F3 numbers panel, BC7 decode fix, save recovery,
  DSP reverb, FSR version selection.

**Open problems:**

- **Frame rate.** The limit is one thread that prepares every GPU submission (about 42 ms per frame, under
  one lock), so CPU use sits near 50% and GPU use near 30%. The cause is the console's **unified memory**: on
  the Xbox, the CPU and GPU share one memory pool. On a PC, the runtime has to track what the title wrote, copy
  it to the card (about 55 MB, 10.5 ms per frame), copy results back (4.7 ms), and wait for the GPU after each
  submission (about 13.5 ms).
- **Hitches.** These are GPU memory being made resident mid-frame (spikes of 20-210 ms) plus a 5-6 ms wait
  for one GPU-written range on almost every frame.
- **Glass blocks.** Windows show square blocks with ray tracing off. Ray tracing on fixes them at about -33%
  fps.
- **Late textures.** Some textures (one uniform) sometimes load late.

Planned next: fix the waits (`VICTORY_FILL_NARROW`, resident heaps made ahead), copy less (`VICTORY_INPLACE`),
test `VICTORY_LATE_WAIT` (prepare the next submission while the GPU runs the current one), then split the
submit thread.

## Tested system

| | |
|---|---|
| OS | Windows 11 Home, build 26300 |
| CPU | Intel Core i9-12900K (8 P-cores + 8 E-cores, 24 threads) |
| GPU | AMD Radeon RX 9070 (RDNA 4), 16 GB |
| GPU driver | AMD Adrenalin, driver 32.0.32029.2010; Smart Access Memory not yet confirmed |
| RAM | 64 GB |
| Rust | 1.98.1 (`rust-toolchain.toml`), target `x86_64-pc-windows-msvc` |
| Windows settings | power plan High performance, Game Mode on |

Nothing here was tested on NVIDIA, Intel or other AMD cards, or on Linux. The Linux scripts (`linux/`) are
SlaktarnVI's and were not re-tested on this branch.

## What you need

1. **Your own copy of the title** (its folder with the executable).
2. Windows 10 or 11 (x64), a CPU with AVX2, and a Direct3D 12 GPU with shader model 6.6 and mesh shaders.
   For FSR 4 frame generation you need RDNA 4.
3. **Rust** through rustup (the toolchain file picks 1.98.1), plus the Visual Studio Build Tools with the
   "Desktop development with C++" workload.
4. **For FSR and frame generation:** `amd_fidelityfx_upscaler_dx12.dll` and
   `amd_fidelityfx_framegeneration_dx12.dll` from AMD's FidelityFX SDK, in a folder of their own
   (`VICTORY_FIDELITYFX_DIR`).

## Build

Always build with diagnostics. The launcher's progress lines and the benchmark scripts need them.

```powershell
git clone -b port-xmem https://github.com/feralind/victory
cd victory
Copy-Item victory.example.toml victory.toml      # then set your paths in it, outside this folder
cargo build --locked --release -p victory --features diagnostics
```

The program is `target\release\valhalla.exe`.

## Run

Start the launcher:

```powershell
.\target\release\valhalla.exe
```

From there you pick the build, the console profile and the graphics options, and press Play.

Ahead of the first run, use the launcher's shader and pipeline buttons, or **Overnight**. Without the launcher:

```powershell
.\target\release\valhalla.exe shaders "<the title's folder>"   # every shader translated (minutes)
.\target\release\valhalla.exe warm                             # every known pipeline made ahead
.\target\release\valhalla.exe warm --check "<the title's folder>"   # what is still missing
```

The pipeline list is written while you play (`VICTORY_PIPELINE_BOOK=1`). The title registers all of its
roughly 84,000 pipelines while it loads, so after one run and one warm, nothing is left to compile. Run the
warm again after a driver update or a new build.

Keep the AMD shader cache: "Reset Shader Cache" in Adrenalin throws all the compiled pipelines away.

**Controls:**

- **Pad:** an XInput pad or a DualShock 4, with no Steam needed.
- **Keyboard and mouse:** see `docs/keyboard-mouse.md`.
- **F3:** shows the numbers panel.

## Credits and license

GPL-3.0-or-later, as VIctory (see `LICENSE`). This fork builds on VIctory by Marvisak and on SlaktarnVI by
Slaktarn. It takes changes from lobomfz/VIctory-xmem, RAZDA4A-XEN, hle-d3d12-amd, and the forks of fxceless,
DexNom, myokex, avatarmanz, Belobug, ivall and others. Most are noted where they are used in the code.
