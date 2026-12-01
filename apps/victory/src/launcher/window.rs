//! Adapted from ReTerryDavis/ReVIctory (925ac0a), GPL-3.0-or-later.
//! The launcher's window, drawn by us (GDI+ for artwork, translucent dusk-plum
//! layers, and vector shapes; GDI for ClearType text). Home shows the Valhalla
//! wordmark and an original waterfront illustration over the persistent launch dock.

#[cfg(test)]
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use anyhow::Result;
use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Graphics::GdiPlus::*;
use windows_sys::Win32::System::Console::{FreeConsole, GetConsoleProcessList};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OPENFILENAMEW,
};
use windows_sys::Win32::UI::Controls::EM_SETCUEBANNER;
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_SYSTEM_AWARE, GetDpiForSystem, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, ReleaseCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE,
    VK_RETURN,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::choices::{
    AMBIENT_FILTER, Build, CARD_AWAKE, COPIES, CPU_SETS, Choices, DESCRIPTORS, DSP_PHONE_FIX,
    DSTORAGE_LOG_PATH, Env, FG_SENT_AHEAD, FILL_GPU_STAGE_VERIFY, LIGHT_LOG, MEMORY, NO_ECOQOS,
    PIPELINES, SAFE_GROUPS, SKIP_BINK, SUBMISSIONS, SUBMIT_SPLIT, Switches, TEXTURE_NO_WAIT,
    TEXTURES, THIN, TITLE_PRIORITIES, WhenFinished, extra, game_path, same_path,
};
use super::{
    BUSY, CACHE_INSPECTION, CANCELLED_CODE, Cache, CacheHealth, Capabilities, Job, Launch,
    Progress, TITLE, WARM_ALL_NOTE, build_cache, cancel, fmt_num, keep, overnight, start, wide,
};

/// A job is over: its exit code, and what it was.
pub(super) const DONE: u32 = WM_APP + 1;
const UPDATE_PROGRESS: u32 = WM_APP + 2;
const HIDE_MAIN: u32 = WM_APP + 3;
const CACHE_UPDATED: u32 = WM_APP + 4;
const OVERNIGHT_DONE: LPARAM = -1;
const CACHE_TIMER: usize = 1;
const PROGRESS_TIMER: usize = 2;
/// Polls a controller ([super::pad]) for the launcher's own screens.
const PAD_TIMER: usize = 3;
const BUILD_HELP: &str = "Choose the Valhalla executable used to play and prepare the cache.";
const OLD_BUILD_HELP: &str = "F1, keyboard and mouse, and fixes work on Port and newer builds.";
const MOUSE_LEAVE: u32 = 0x2a3;
const EXE: i32 = 100;
const EXTRA: i32 = 101;
const EXISTING_CACHE: i32 = 102;

const WIDTH: i32 = 1152;
const HEIGHT: i32 = 648;
const TOP_H: i32 = 52;
const BOTTOM_Y: i32 = 560;
const BOTTOM_H: i32 = HEIGHT - BOTTOM_Y;

// GTA VI dusk violet-plum palette (matched to the in-game F1 overlay & GTA VI menus).
// 0xRRGGBB for GDI text; 0xAARRGGBB for GDI+ alpha-blended fills & gradients.
const NIGHT_RGB: u32 = 0x161022;
const FIELD_RGB: u32 = 0x231736;
const INK: u32 = 0xf6f2fa;
const SUBTEXT: u32 = 0xd0c4de;
const DIM: u32 = 0xb0a2c2;
const FAINT: u32 = 0x8b7ca1;
const INK_DARK: u32 = 0x181020;

const ROSE: u32 = 0xf68ab2;
const ROSE_TOGGLE: u32 = 0xf898b6;
const ROSE_BRIGHT: u32 = 0xff72a8;
const ROSE_HOT: u32 = 0xff8bbd;
const ORANGE: u32 = 0xff9e5c;
const ORANGE_HOT: u32 = 0xffb77d;
const TEAL: u32 = 0x44daca;
const AMBER: u32 = 0xffc660;
const CLOSE_HOT: u32 = 0xd9385e;

const TOP_BAR_ARGB: u32 = 0xd8171124;
const BOTTOM_BAR_ARGB: u32 = 0xe8140d20;
const SHELL_TOP_ARGB: u32 = 0xe02c1840;
const SHELL_BOT_ARGB: u32 = 0xde642c60;
const HAIRLINE_ARGB: u32 = 0x2cffffff;
const HAIRLINE_SOFT_ARGB: u32 = 0x1effffff;
const BORDER_CRISP_ARGB: u32 = 0x44ffffff;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tab {
    Home,
    Graphics,
    Performance,
    Fixes,
    Controls,
    Tools,
}

impl Tab {
    const ALL: [Tab; 6] = [
        Tab::Home,
        Tab::Graphics,
        Tab::Performance,
        Tab::Fixes,
        Tab::Controls,
        Tab::Tools,
    ];

    fn prev(self) -> Tab {
        let i = Self::ALL.iter().position(|&t| t == self).unwrap_or(0);
        Self::ALL[(i + Self::ALL.len() - 1) % Self::ALL.len()]
    }

    fn next(self) -> Tab {
        let i = Self::ALL.iter().position(|&t| t == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Scope {
    Global,
    Tab(Tab),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum What {
    Tab(Tab),
    Minimize,
    Close,
    HomeSummary,
    Build,
    ApplyCache,
    Fsr,
    FsrVersion,
    Framegen,
    Output,
    Cap,
    Console,
    AmbientFilter,
    SkipBink,
    Deadzone,
    MarkKey,
    Spike,
    LogLevel,
    Dred,
    StorageLog,
    TextureBudget,
    PipelineWait,
    ThinBake,
    ImmediateUploads,
    AmbientStrength,
    AmbientReflect,
    GlassReflect,
    ParticleKnee,
    UiFit,
    Toggle(Switches),
    Safe,
    Defaults,
    Browse,
    Prepare,
    KeepOld,
    Shaders,
    Warm,
    WarmAll,
    Overnight,
    WhenFinished,
    UsePc,
    ToolsLogs,
    StatusArea,
    Play,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Tab,
    WinBtn,
    HomePill,
    BuildPicker,
    /// A GTA VI flat row with `< Value >` stepping.
    Step,
    /// A GTA VI flat row with a rose-pink pill switch.
    Switch,
    Button,
    BottomLink,
}

struct Widget {
    what: What,
    scope: Scope,
    kind: Kind,
    label: &'static str,
    help: &'static str,
    at: [i32; 4],
}

const fn row(
    what: What,
    tab: Tab,
    kind: Kind,
    label: &'static str,
    y: i32,
    h: i32,
    help: &'static str,
) -> Widget {
    Widget {
        what,
        scope: Scope::Tab(tab),
        kind,
        label,
        help,
        at: [42, y, 640, h],
    }
}

const fn button(
    what: What,
    scope: Scope,
    label: &'static str,
    at: [i32; 4],
    help: &'static str,
) -> Widget {
    Widget {
        what,
        scope,
        kind: Kind::Button,
        label,
        help,
        at,
    }
}

const WIDGETS: &[Widget] = &[
    Widget {
        what: What::Tab(Tab::Home),
        scope: Scope::Global,
        kind: Kind::Tab,
        label: "HOME",
        help: "Launcher home screen.",
        at: [233, 12, 86, 28],
    },
    Widget {
        what: What::Tab(Tab::Graphics),
        scope: Scope::Global,
        kind: Kind::Tab,
        label: "PICTURE",
        help: "Upscaling, frame generation and display settings.",
        at: [321, 12, 102, 28],
    },
    Widget {
        what: What::Tab(Tab::Performance),
        scope: Scope::Global,
        kind: Kind::Tab,
        label: "PERFORMANCE",
        help: "Renderer and streaming settings and presets.",
        at: [425, 12, 137, 28],
    },
    Widget {
        what: What::Tab(Tab::Fixes),
        scope: Scope::Global,
        kind: Kind::Tab,
        label: "PICTURE FIXES",
        help: "Adjust individual picture fixes.",
        at: [564, 12, 124, 28],
    },
    Widget {
        what: What::Tab(Tab::Controls),
        scope: Scope::Global,
        kind: Kind::Tab,
        label: "CONTROLS & DEBUG",
        help: "Input, diagnostics and More overrides.",
        at: [690, 12, 146, 28],
    },
    Widget {
        what: What::Tab(Tab::Tools),
        scope: Scope::Global,
        kind: Kind::Tab,
        label: "GAME & TOOLS",
        help: "Game executable, cache preparation and logs.",
        at: [838, 12, 130, 28],
    },
    Widget {
        what: What::Minimize,
        scope: Scope::Global,
        kind: Kind::WinBtn,
        label: "\u{2014}",
        help: "Minimize launcher.",
        at: [1068, 12, 34, 28],
    },
    Widget {
        what: What::Close,
        scope: Scope::Global,
        kind: Kind::WinBtn,
        label: "\u{2715}",
        help: "Save settings and close launcher.",
        at: [1106, 12, 34, 28],
    },
    Widget {
        what: What::HomeSummary,
        scope: Scope::Tab(Tab::Home),
        kind: Kind::HomePill,
        label: "Profile",
        help: "Click to configure picture settings.",
        at: [266, 359, 620, 36],
    },
    Widget {
        what: What::Build,
        scope: Scope::Tab(Tab::Home),
        kind: Kind::BuildPicker,
        label: "Build",
        help: BUILD_HELP,
        at: [266, 403, 620, 40],
    },
    Widget {
        what: What::Build,
        scope: Scope::Tab(Tab::Tools),
        kind: Kind::BuildPicker,
        label: "Build",
        help: BUILD_HELP,
        at: [42, 154, 640, 38],
    },
    row(
        What::Fsr,
        Tab::Graphics,
        Kind::Step,
        "Upscaler",
        104,
        38,
        "Use the game's own upscaler or AMD FidelityFX at one of four input scales.",
    ),
    row(
        What::FsrVersion,
        Tab::Graphics,
        Kind::Step,
        "FSR version",
        146,
        38,
        "Auto selects the latest supported version. FSR 3.1 and 4 request that version from the host DLL.",
    ),
    row(
        What::Framegen,
        Tab::Graphics,
        Kind::Step,
        "Frame generation",
        188,
        38,
        "Choose Off, FSR 3.1 or FSR 4. Availability depends on the AMD SDK and GPU.",
    ),
    row(
        What::Output,
        Tab::Graphics,
        Kind::Step,
        "Output resolution",
        298,
        38,
        "Set the title output resolution. Use More for a custom width and height.",
    ),
    row(
        What::Cap,
        Tab::Graphics,
        Kind::Step,
        "Frame interval",
        340,
        38,
        "Time between real frames, in milliseconds. Generated frames are additional.",
    ),
    row(
        What::Console,
        Tab::Graphics,
        Kind::Step,
        "Console",
        382,
        38,
        "The console model reported to the game, affecting its resolution and memory choices.",
    ),
    row(
        What::Toggle(BORDERLESS),
        Tab::Graphics,
        Kind::Switch,
        "Borderless full screen",
        424,
        38,
        "Cover the screen without a window frame and disable DXGI Alt+Enter.",
    ),
    row(
        What::Toggle(RAY_TRACING),
        Tab::Graphics,
        Kind::Switch,
        "Ray-traced lighting",
        466,
        38,
        "Allow the game to build ray-tracing geometry. Turn off Skip ray checks without ray tracing in Picture Fixes before enabling this.",
    ),
    row(
        What::Cap,
        Tab::Performance,
        Kind::Step,
        "Frame interval",
        87,
        23,
        "Sets the target time between real game frames. A longer interval caps FPS lower and can give the CPU and GPU more breathing room. Generated frames are extra, and a higher cap cannot make a slow scene run faster.",
    ),
    row(
        What::Toggle(CPU_SETS),
        Tab::Performance,
        Kind::Switch,
        "Use faster CPU cores for play",
        110,
        23,
        "On CPUs with fast and efficiency cores, keeps the game, streaming and GPU submission work on the fast cores and gives background tasks the efficiency cores. It may help uneven frame times. Scheduling results vary by CPU.",
    ),
    row(
        What::Toggle(NO_ECOQOS),
        Tab::Performance,
        Kind::Switch,
        "Favor speed over CPU power saving",
        133,
        23,
        "Asks Windows for HighQoS for the game and timing-sensitive workers. It can reduce power-saving delays while playing and may use more power.",
    ),
    row(
        What::Toggle(TITLE_PRIORITIES),
        Tab::Performance,
        Kind::Switch,
        "Normal streaming priority",
        156,
        23,
        "Raises below-normal game threads to normal Windows priority. Textures such as police uniforms can arrive sooner under load. Streaming can compete with other game work for CPU time.",
    ),
    row(
        What::Toggle(FG_SENT_AHEAD),
        Tab::Performance,
        Kind::Switch,
        "Frame generation send-ahead",
        179,
        23,
        "Lets supported frame generation present without waiting for all earlier GPU work to finish. It can reduce waits with frame generation on. Switch it off if frame generation is unstable on your setup.",
    ),
    row(
        What::Toggle(SUBMIT_SPLIT),
        Tab::Performance,
        Kind::Switch,
        "Split GPU submission",
        202,
        23,
        "Uses a separate thread to send prepared work to the GPU while the next batch is prepared. This can reduce gaps in rendering and uses another worker. It needs the relay and its copy queue.",
    ),
    row(
        What::Toggle(THIN),
        Tab::Performance,
        Kind::Switch,
        "Threaded rendering commands",
        225,
        23,
        "Records the game's draw commands for worker threads to translate. Joining submissions can reduce CPU work between draws. This changes work order, so the decoration bake fix can matter if you see noisy clothing.\n\nIncludes thin command lists and a limit of 8 joined submission parts.",
    ),
    row(
        What::Toggle(SUBMISSIONS),
        Tab::Performance,
        Kind::Switch,
        "Submission and indirect batches",
        248,
        23,
        "Overlaps GPU readbacks and batches related draw work to reduce CPU waits. Timing gains vary by scene and a change affects several paths at once.\n\nIncludes relay stage 2, wider readbacks, indirect draw windows, indirect batch mode 2, and descriptor sync at submit.",
    ),
    row(
        What::Toggle(CARD_AWAKE),
        Tab::Performance,
        Kind::Switch,
        "Keep GPU clocks up",
        271,
        23,
        "Runs a small compute job in gaps between submissions to keep the GPU from downclocking. This can help GPU work start faster. It can raise reported GPU use, power draw and heat, including in menus.",
    ),
    row(
        What::Toggle(COPIES),
        Tab::Performance,
        Kind::Switch,
        "Copies and uploads",
        294,
        23,
        "Groups transfers and uses the GPU or background workers for some copies and uploads. This can reduce stalls while scenery loads, with more overlap and extra temporary memory in some paths.\n\nIncludes joined copies, relay copy queue, card steps mode 2 and learning, joined rehash ranges, single-thread page mapping, upload-ahead and the 64 KiB card buffer threshold.",
    ),
    row(
        What::Toggle(TEXTURE_NO_WAIT),
        Tab::Performance,
        Kind::Switch,
        "Avoid waiting for texture memory",
        317,
        23,
        "If the game is remapping memory, texture refreshes try a Windows read instead of stalling on the lock. This can cut streaming hitches. That read costs more per byte, and a texture may update a frame later if a page is missing.",
    ),
    row(
        What::Toggle(TEXTURES),
        Tab::Performance,
        Kind::Switch,
        "Texture streaming optimizations",
        340,
        23,
        "Uses faster page checks and tells the renderer when texture data has been copied or streamed. This can reduce refresh work and help updates reach the screen. The speed difference varies with what the game streams.\n\nIncludes fast page queries, GPU copy source notices, and DirectStorage completion notices.",
    ),
    row(
        What::Toggle(DESCRIPTORS),
        Tab::Performance,
        Kind::Switch,
        "GPU resource lookup optimizations",
        363,
        23,
        "Tracks changed resource slots and reads some game buffers in place instead of copying them. This can reduce CPU work, with results depending on the driver. Changing buffer translation can require fresh shaders.\n\nIncludes descriptor tracking, in-place constants, Wine-only private memory and raw constant-buffer views.",
    ),
    row(
        What::Toggle(PIPELINES),
        Tab::Performance,
        Kind::Switch,
        "Record and save rendering pipelines",
        386,
        23,
        "Records pipelines seen during play and saves the host pipeline library during warming. Warming can reduce first-use hitches on later runs. Recording and saving use disk space and write files.\n\nIncludes the pipeline book and warm library checkpoints.",
    ),
    row(
        What::PipelineWait,
        Tab::Performance,
        Kind::Step,
        "Pipeline wait budget",
        409,
        23,
        "Sets how long all threads together may wait for new rendering pipelines per real frame. A shorter wait can reduce hitches, but some effects or objects may be skipped until their pipeline finishes. Warming helps avoid that trade-off.",
    ),
    row(
        What::Toggle(MEMORY),
        Tab::Performance,
        Kind::Switch,
        "Video memory safeguards",
        432,
        23,
        "Limits optional GPU work when video memory is tight and splits the game's memory backing into smaller sections. It can ease memory pressure and mapping stalls. The effect depends on your system.\n\nIncludes the live VRAM budget guard and 16 MiB memory sections.",
    ),
    row(
        What::TextureBudget,
        Tab::Performance,
        Kind::Step,
        "Texture memory budget",
        455,
        23,
        "Sets the share of the GPU's current memory budget available to streamed texture copies. A higher percentage leaves fewer textures waiting and less room for other GPU resources. A lower value can help when video memory is crowded.",
    ),
    row(
        What::ThinBake,
        Tab::Fixes,
        Kind::Step,
        "Decoration bake order",
        87,
        25,
        "Keeps textures in the right order when clothing details are baked with threaded rendering on. Mode 1 waits for the current list and mode 2 also waits for earlier lists. This can prevent blocks of colored noise on clothes, at the cost of some parallel work. Mode 2 is available if you see that glitch.",
    ),
    row(
        What::Toggle(RENDER_XOR),
        Tab::Fixes,
        Kind::Switch,
        "Ocean height map fix",
        112,
        25,
        "Corrects how the ocean height map is reconstructed from GPU data. This targets water rendering errors. The runtime does not give a measured FPS cost.",
    ),
    row(
        What::ImmediateUploads,
        Tab::Fixes,
        Kind::Step,
        "Early upload size limit",
        137,
        25,
        "Creates small textures as soon as their graphics view is written. They can be ready for draws that would otherwise see late texture data. Raising the limit does more upload work up front.",
    ),
    row(
        What::Toggle(UP_SHORE),
        Tab::Fixes,
        Kind::Switch,
        "Shore and terrain mesh fix",
        162,
        25,
        "Accepts the game's one-dimensional terrain mesh commands even when two unused dimensions are zero. Affected shore or terrain geometry can draw again. The runtime does not give a measured FPS cost.",
    ),
    row(
        What::Toggle(TEXTURE_BASELINE),
        Tab::Fixes,
        Kind::Switch,
        "Texture upload comparison fix",
        187,
        25,
        "Compares texture memory to the bytes staged for upload so later changes can be detected. That helps prevent stale textures. It adds upload tracking, and the runtime does not give a measured FPS cost.",
    ),
    row(
        What::Toggle(TEXTURE_UNSENT),
        Tab::Fixes,
        Kind::Switch,
        "Retry textures from queued draws",
        212,
        25,
        "Rechecks a texture upload if a decoration bake got ahead of the draw list that was meant to upload it. This helps prevent stale textures in baked details and can add a retry.",
    ),
    row(
        What::Toggle(TEXTURE_COPIES),
        Tab::Fixes,
        Kind::Switch,
        "Protect textures copied by GPU",
        237,
        25,
        "Keeps a later game-memory upload from overwriting a texture the GPU already updated. This can prevent an older texture from returning. The runtime does not give a measured FPS cost.",
    ),
    row(
        What::Toggle(RAW_TWIN_BOUNDS),
        Tab::Fixes,
        Kind::Switch,
        "Shader buffer bounds fix",
        262,
        25,
        "Keeps raw shader views inside their buffers and aligned for Windows. It guards against invalid buffer reads. The runtime does not identify a specific on-screen symptom or FPS cost for this check.",
    ),
    row(
        What::Toggle(RAW_VIEW_FIX),
        Tab::Fixes,
        Kind::Switch,
        "Disappearing trees fix",
        287,
        25,
        "Lets Windows patch temporary shader buffer views before the GPU uses them. This prevents a known case of trees blinking out when the game checks which trees to draw. The runtime does not give a measured FPS cost.",
    ),
    row(
        What::AmbientFilter,
        Tab::Fixes,
        Kind::Step,
        "Ambient light color filter",
        312,
        25,
        "Filters unusually colored light probes. Green + magenta removes those color casts and the third option also filters blue. Stronger filtering can remove some deliberate blue lighting.",
    ),
    row(
        What::AmbientStrength,
        Tab::Fixes,
        Kind::Step,
        "Ambient light strength",
        337,
        25,
        "With ray tracing off, blends in an estimate of indirect light from visible surfaces. Higher values strengthen that light in dark areas. The estimate uses GPU work, and changing the strength can change the look of a scene.",
    ),
    row(
        What::AmbientReflect,
        Tab::Fixes,
        Kind::Step,
        "Surface reflection brightness",
        362,
        25,
        "Caps reflections on surfaces such as glossy floors and eyes relative to the ambient light estimate. This can tame overly bright indoor reflections. Lower values darken them more. The cap uses a GPU pass and applies with ambient lighting on and ray tracing off.",
    ),
    row(
        What::GlassReflect,
        Tab::Fixes,
        Kind::Step,
        "Glass reflection brightness",
        387,
        25,
        "Optionally caps glass reflections relative to the ambient light estimate. It can dim bright reflections in windows, including outdoors, and uses extra GPU work when active. It applies with ambient lighting on and ray tracing off.",
    ),
    row(
        What::Toggle(BVH_MISS),
        Tab::Fixes,
        Kind::Switch,
        "Skip ray checks without ray tracing",
        412,
        25,
        "Makes ray checks immediately miss without reading scene geometry. That saves work with ray tracing off. Turn it off if you enable ray-traced lighting. Changing it needs a new shader translation.",
    ),
    row(
        What::ParticleKnee,
        Tab::Fixes,
        Kind::Step,
        "Soften bright indoor dust",
        437,
        25,
        "Softens bright dust particles above the chosen light level. A lower threshold softens more dust and changes the console look more. Changing this option needs a new shader translation.",
    ),
    row(
        What::UiFit,
        Tab::Fixes,
        Kind::Step,
        "Series X menu and HUD fit",
        462,
        25,
        "Uses a 4K offscreen menu and HUD canvas on Series X at lower output resolutions. It can improve how the interface fits, with larger GPU targets. Series S does not use this override.",
    ),
    row(
        What::Toggle(PHONE_AUDIO),
        Tab::Fixes,
        Kind::Switch,
        "Phone call audio",
        487,
        25,
        "Makes short audio effects pass the caller's voice through with extra gain. This can restore otherwise silent calls. It bypasses the original effect on those sounds and loud peaks can clip.",
    ),
    row(
        What::SkipBink,
        Tab::Fixes,
        Kind::Step,
        "Skip Bink movies",
        512,
        25,
        "Skips decoding unlooped movies, such as logos and intros. All also skips looping menu backgrounds. This can save startup time. Any skipped clips, including ones you wanted to see, will be missed.",
    ),
    row(
        What::Toggle(KBM),
        Tab::Controls,
        Kind::Switch,
        "Keyboard + mouse (F1 menu)",
        87,
        29,
        "Enables keyboard and mouse input and the in-game F1 settings menu on supported builds.",
    ),
    row(
        What::Deadzone,
        Tab::Controls,
        Kind::Step,
        "Controller deadzone",
        117,
        29,
        "Adds a deadzone to the sticks. Raise it if the camera drifts. A larger value reduces fine control near the center.",
    ),
    row(
        What::Toggle(PANEL),
        Tab::Controls,
        Kind::Switch,
        "On-screen performance numbers",
        147,
        29,
        "Shows the in-game performance panel. Turn it off for a clean view.",
    ),
    row(
        What::MarkKey,
        Tab::Controls,
        Kind::Step,
        "Mark key",
        177,
        29,
        "Press this key to record a moment and queue a screenshot in diagnostics builds. The Light log filter keeps the F9 marker line with minimal routine logging.",
    ),
    row(
        What::Toggle(LIVE),
        Tab::Controls,
        Kind::Switch,
        "Log live performance statistics",
        207,
        29,
        "Collects timings and writes a summary about once a second. It adds timing work and periodic log writes while playing.",
    ),
    row(
        What::Spike,
        Tab::Controls,
        Kind::Step,
        "Explain frame spikes",
        237,
        29,
        "Records detailed timings and checks video memory after a frame exceeds the selected threshold. This adds profiling and log work, especially with frequent slow frames.",
    ),
    row(
        What::LogLevel,
        Tab::Controls,
        Kind::Step,
        "Log detail",
        267,
        29,
        "Light keeps warnings and errors plus the F9 mark and any enabled frame diagnostics. Info, Debug and Trace can produce many more CPU and disk writes. Debug and Trace need a diagnostics build.",
    ),
    row(
        What::Dred,
        Tab::Controls,
        Kind::Step,
        "GPU crash diagnostics (DRED)",
        297,
        29,
        "Off is cheapest for play. Faults tracks GPU page fault data. Light also tracks which lists stopped, and Full can add per-command tracking. Crash detail can cost frame time.",
    ),
    row(
        What::StorageLog,
        Tab::Controls,
        Kind::Step,
        "DirectStorage request log",
        327,
        29,
        "Writes a separate log of streaming requests and completions. It adds logging work and disk writes while the game streams data.",
    ),
    row(
        What::Toggle(FILL_VERIFY),
        Tab::Controls,
        Kind::Switch,
        "Check GPU fill staging (debug)",
        357,
        29,
        "Compares normal GPU fill data with an extra staged readback, even when fill staging is off. This adds CPU and GPU work and can reduce FPS.",
    ),
    row(
        What::Toggle(NARROW_VERIFY),
        Tab::Controls,
        Kind::Switch,
        "Check narrow fill waits (debug)",
        387,
        29,
        "With narrow fill waits enabled, compares their data after a full wait. This can reintroduce long waits and reduce FPS.",
    ),
    button(
        What::Safe,
        Scope::Tab(Tab::Performance),
        "SAFE SETTINGS",
        [42, 495, 312, 38],
        "Disable experimental render and scheduling paths for troubleshooting. It may lower performance. Use Restore Defaults to return to recommended play settings.",
    ),
    button(
        What::Defaults,
        Scope::Tab(Tab::Performance),
        "RESTORE DEFAULTS",
        [370, 495, 312, 38],
        "Restore recommended values for play. Keeps the selected build, game and log locations, and the old-cache preference.",
    ),
    button(
        What::Browse,
        Scope::Tab(Tab::Tools),
        "BROWSE",
        [572, 106, 110, 40],
        "Select the game's executable. Looks beside Valhalla and in configured game folders.",
    ),
    button(
        What::ApplyCache,
        Scope::Tab(Tab::Tools),
        "APPLY",
        [572, 220, 110, 34],
        "Set an existing cache folder for this build. Clear the field and apply to use its automatic cache.",
    ),
    row(
        What::Prepare,
        Tab::Tools,
        Kind::Switch,
        "Translate and warm before playing",
        260,
        26,
        "Translate the game archives and warm used pipelines when the current build or settings need it.",
    ),
    row(
        What::KeepOld,
        Tab::Tools,
        Kind::Switch,
        "Keep old build caches",
        288,
        26,
        "Keep caches whose builds are no longer listed, including caches from before a rebuild.",
    ),
    row(
        What::WhenFinished,
        Tab::Tools,
        Kind::Step,
        "When finished",
        316,
        26,
        "Choose what Overnight does when all stages finish. Sleep and shut down give you 60 seconds to cancel.",
    ),
    row(
        What::UsePc,
        Tab::Tools,
        Kind::Switch,
        "Use PC while it runs",
        344,
        26,
        "Run Overnight jobs at below-normal priority to keep the PC responsive.",
    ),
    button(
        What::Shaders,
        Scope::Tab(Tab::Tools),
        "TRANSLATE",
        [42, 430, 204, 33],
        "Translate game shaders ahead of play.",
    ),
    button(
        What::Warm,
        Scope::Tab(Tab::Tools),
        "WARM USED",
        [260, 430, 204, 33],
        "Prepare pipelines seen in play.",
    ),
    button(
        What::WarmAll,
        Scope::Tab(Tab::Tools),
        "WARM ALL",
        [478, 430, 204, 33],
        "The first run can take a while.",
    ),
    button(
        What::Overnight,
        Scope::Tab(Tab::Tools),
        "OVERNIGHT",
        [42, 496, 204, 38],
        "Prepares everything while you sleep: translate, warm used, warm all. Keeps the PC awake, restarts itself if it crashes, can sleep or shut down the PC when finished.",
    ),
    button(
        What::ToolsLogs,
        Scope::Tab(Tab::Tools),
        "OPEN LOGS FOLDER",
        [260, 496, 176, 38],
        "Open the folder containing launcher and game logs.",
    ),
    Widget {
        what: What::StatusArea,
        scope: Scope::Global,
        kind: Kind::BottomLink,
        label: "System status",
        help: "Click to open Game & Tools or locate the game executable.",
        at: [28, 572, 850, 64],
    },
    button(
        What::Play,
        Scope::Global,
        "PLAY",
        [896, 578, 228, 52],
        "Start the game. Valhalla returns here with its exit code.",
    ),
];

const BORDERLESS: Switches = &[("VICTORY_FULLSCREEN", "borderless", "")];
const RAY_TRACING: Switches = &[("VICTORY_BVH_BUILDER", "1", "0")];
const RENDER_XOR: Switches = &[("VICTORY_RENDER_XOR", "1", "")];
const UP_SHORE: Switches = &[("VICTORY_UP_SHORE", "1", "")];
const TEXTURE_BASELINE: Switches = &[("VICTORY_UP_TEXTURE_WRITE_BASELINE", "1", "")];
const TEXTURE_UNSENT: Switches = &[("VICTORY_UP_TEXTURE_UNSENT", "1", "")];
const TEXTURE_COPIES: Switches = &[("VICTORY_UP_TEXTURE_CARD_COPIES", "1", "")];
const RAW_TWIN_BOUNDS: Switches = &[("VICTORY_UP_RAW_TWIN_BOUNDS", "1", "")];
const RAW_VIEW_FIX: Switches = &[("VICTORY_RAW_VIEW_FIX", "1", "0")];
const BVH_MISS: Switches = &[("VICTORY_BVH_MISS", "1", "0")];
const FILL_VERIFY: Switches = &[(FILL_GPU_STAGE_VERIFY, "1", "0")];
const NARROW_VERIFY: Switches = &[("VICTORY_FILL_NARROW_VERIFY", "1", "0")];
const PHONE_AUDIO: Switches = &[(DSP_PHONE_FIX, "1", "0")];
const KBM: Switches = &[("VICTORY_KBM", "1", "0")];
const LIVE: Switches = &[("VICTORY_LIVE", "1", "0")];
const PANEL: Switches = &[("VICTORY_PANEL", "1", "0")];

struct State {
    choices: Choices,
    tab: Tab,
    hot: Option<usize>,
    /// Last focused/hovered setting on the active settings tab (drives both the
    /// GTA VI white selection bar and the right-hand contextual inspector).
    selected: Option<usize>,
    status: String,
    current: String,
    cache: Option<Cache>,
    capabilities: Option<Capabilities>,
    health: Option<CacheHealth>,
    cache_error: Option<String>,
    cache_revision: usize,
    checking_cache: bool,
    progress_window: usize,
    progress: Option<Progress>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static DPI: AtomicU32 = AtomicU32::new(96);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
        .map(f)
}

fn px(v: i32) -> i32 {
    v * DPI.load(Ordering::Relaxed) as i32 / 96
}

fn colour(rgb: u32) -> COLORREF {
    (rgb & 0xff) << 16 | rgb & 0xff00 | rgb >> 16
}

fn first_inspectable(tab: Tab) -> Option<usize> {
    WIDGETS.iter().position(|w| {
        w.scope == Scope::Tab(tab) && matches!(w.kind, Kind::Step | Kind::Switch | Kind::Button)
    })
}

const UPSCALER: &str = "VICTORY_UPSCALER";
const SCALE: &str = "VICTORY_FFX_SCALE";

const UPSCALERS: &[(&str, &str)] = &[
    ("", "Game default"),
    ("0.7692", "FidelityFX Ultra Quality (77%)"),
    ("0.6667", "FidelityFX Quality (67%)"),
    ("0.5882", "FidelityFX Balanced (59%)"),
    ("0.5000", "FidelityFX Performance (50%)"),
];

const CAPS: &[(&str, &str)] = &[
    ("", "Game default"),
    ("33.333", "33.333 ms (30 fps)"),
    ("25", "25 ms (40 fps)"),
    ("20", "20 ms (50 fps)"),
    ("16.667", "16.667 ms (60 fps)"),
    ("8.333", "8.333 ms (120 fps)"),
    ("0", "Uncapped"),
];

const OUTPUTS: &[(&str, &str)] = &[
    ("", "Game default"),
    ("1280x720", "1280 \u{00d7} 720"),
    ("1920x1080", "1920 \u{00d7} 1080"),
    ("2560x1440", "2560 \u{00d7} 1440"),
    ("3840x2160", "3840 \u{00d7} 2160"),
];

const MARKS: &[(&str, &str)] = &[
    ("", "Auto"),
    ("off", "Off"),
    ("F8", "F8"),
    ("F9", "F9"),
    ("F10", "F10"),
];

fn step_options(what: What) -> (&'static str, &'static [(&'static str, &'static str)]) {
    match what {
        What::Fsr => (SCALE, UPSCALERS),
        What::FsrVersion => (
            "VICTORY_FSR_VERSION",
            &[("", "Auto"), ("3", "FSR 3.1"), ("4", "FSR 4")],
        ),
        What::Framegen => (
            "VICTORY_FIDELITYFX_FRAMEGEN",
            &[("0", "Off"), ("1", "FSR 3.1"), ("4", "FSR 4")],
        ),
        What::Output => ("VICTORY_OUTPUT", OUTPUTS),
        What::Cap => ("VICTORY_FRAME_INTERVAL_MS", CAPS),
        What::TextureBudget => (
            "VICTORY_TEXTURE_ROOM_PERCENT",
            &[
                ("", "Runtime default (90%)"),
                ("70", "70%"),
                ("80", "80%"),
                ("90", "90%"),
                ("94", "94%"),
                ("97", "97%"),
            ],
        ),
        What::PipelineWait => (
            "VICTORY_PIPELINE_WAIT_MS",
            &[
                ("", "Runtime default (500 ms)"),
                ("0", "No waiting"),
                ("10", "10 ms"),
                ("20", "20 ms"),
                ("30", "30 ms"),
                ("50", "50 ms"),
                ("100", "100 ms"),
            ],
        ),
        What::ThinBake => (
            "VICTORY_THIN_BAKE",
            &[
                ("0", "Off"),
                ("1", "1 · Current list"),
                ("2", "2 · Include earlier lists"),
            ],
        ),
        What::ImmediateUploads => (
            "VICTORY_UNORDERED_NOW_KB",
            &[
                ("0", "Off"),
                ("256", "256 KiB"),
                ("512", "512 KiB"),
                ("1024", "1024 KiB"),
                ("2048", "2048 KiB"),
            ],
        ),
        What::AmbientStrength => (
            "VICTORY_AMBIENT",
            &[
                ("0", "Off"),
                ("0.4", "40%"),
                ("0.6", "60%"),
                ("0.8", "80%"),
                ("1", "100%"),
            ],
        ),
        What::AmbientReflect => (
            "VICTORY_AMBIENT_REFLECT",
            &[
                ("off", "Off"),
                ("0.5", "0.5× ambient light"),
                ("1", "1× ambient light"),
                ("1.5", "1.5× ambient light"),
                ("2", "2× ambient light"),
            ],
        ),
        What::GlassReflect => (
            "VICTORY_REFLECT_GLASS",
            &[
                ("off", "Off"),
                ("", "Match surface reflections"),
                ("0.5", "0.5× ambient light"),
                ("1", "1× ambient light"),
                ("2", "2× ambient light"),
            ],
        ),
        What::ParticleKnee => (
            "VICTORY_PARTICLE_KNEE",
            &[
                ("", "Off"),
                ("0.01", "0.01"),
                ("0.05", "0.05"),
                ("0.1", "0.10"),
                ("0.25", "0.25"),
                ("0.5", "0.50"),
                ("1", "1.00"),
            ],
        ),
        What::UiFit => ("VICTORY_UI_FIT", &[("0", "Off"), ("4", "4K UI canvas")]),
        What::Console => (
            "",
            &[("series-x", "Xbox Series X"), ("series-s", "Xbox Series S")],
        ),
        What::WhenFinished => ("", WhenFinished::OPTIONS),
        What::AmbientFilter => (
            AMBIENT_FILTER,
            &[
                ("0", "Off"),
                ("1", "Green+magenta"),
                ("2", "Green+magenta+blue"),
            ],
        ),
        What::SkipBink => (
            SKIP_BINK,
            &[("0", "Off"), ("1", "Intro movies"), ("all", "All")],
        ),
        What::Deadzone => (
            "VICTORY_PAD_DEADZONE",
            &[
                ("", "Game default"),
                ("0.05", "5%"),
                ("0.10", "10%"),
                ("0.15", "15%"),
                ("0.20", "20%"),
                ("0.25", "25%"),
            ],
        ),
        What::MarkKey => ("VICTORY_MARK_KEY", MARKS),
        What::Spike => (
            "VICTORY_SPIKE_EXPLAIN",
            &[
                ("", "Off"),
                ("33", "33 ms"),
                ("50", "50 ms"),
                ("75", "75 ms"),
                ("100", "100 ms"),
            ],
        ),
        What::LogLevel => (
            "VICTORY_LOG",
            &[
                ("", "Runtime default"),
                (LIGHT_LOG, "Light"),
                (
                    "warn,victory_gpu=info,victory_hle::modules::fidelityfx=info",
                    "Slaktarn-Port filter",
                ),
                ("error", "Error"),
                ("warn", "Warn"),
                ("info", "Info"),
                ("debug", "Debug"),
                ("trace", "Trace"),
                ("off", "Off"),
            ],
        ),
        What::Dred => (
            "VICTORY_D3D12_DRED",
            &[
                ("0", "Off"),
                ("faults", "Page faults"),
                ("light", "Light"),
                ("1", "Full"),
            ],
        ),
        What::StorageLog => (
            "VICTORY_DSTORAGE_LOG",
            &[("", "Off"), (DSTORAGE_LOG_PATH, "Per-run log")],
        ),
        _ => ("", &[]),
    }
}

fn step_value(what: What, value: &str) -> &str {
    match (what, value) {
        (
            What::ThinBake
            | What::ImmediateUploads
            | What::UiFit
            | What::AmbientStrength
            | What::Dred,
            "",
        ) => "0",
        (What::AmbientStrength, "off") => "0",
        (What::AmbientReflect, "") => "1",
        (What::AmbientReflect | What::GlassReflect, "0") => "off",
        _ => value,
    }
}

fn step_index(options: &[(&str, &str)], value: &str) -> Option<usize> {
    let number = value.parse::<f64>().ok();
    options.iter().position(|&(key, _)| {
        key == value || number.is_some_and(|n| key.parse::<f64>().ok() == Some(n))
    })
}

fn values(what: What, c: &Choices) -> (Vec<String>, usize) {
    let (key, options) = step_options(what);
    let current = match what {
        What::WhenFinished => c.when_finished.value(),
        What::Console => c.console.as_str(),
        What::Fsr if c.get(UPSCALER).is_empty() => "",
        What::Fsr if c.get(UPSCALER) != "7" => {
            let mut values = options
                .iter()
                .map(|&(_, label)| label.to_owned())
                .collect::<Vec<_>>();
            values.push(format!("Upscaler {}", c.get(UPSCALER)));
            return (values, options.len());
        }
        What::Fsr if c.get(SCALE).is_empty() => "0.6667",
        What::Framegen | What::AmbientFilter | What::SkipBink if c.get(key).is_empty() => "0",
        _ => step_value(what, c.get(key)),
    };
    let mut values = options
        .iter()
        .map(|&(_, label)| label.to_owned())
        .collect::<Vec<_>>();
    if let Some(i) = step_index(options, current) {
        (values, i)
    } else {
        values.push(current.to_owned());
        (values, options.len())
    }
}

fn choose(what: What, at: usize, c: &mut Choices) {
    let (key, options) = step_options(what);
    let Some(&(value, _)) = options.get(at) else {
        return;
    };
    match what {
        What::WhenFinished => c.when_finished = WhenFinished::from_value(value),
        What::Console => c.console = value.to_owned(),
        What::Fsr => {
            c.set(UPSCALER, if value.is_empty() { "" } else { "7" });
            c.set(SCALE, value);
        }
        _ => c.set(key, value),
    }
}

fn is_on(what: What, c: &Choices) -> bool {
    match what {
        What::Toggle(group) => c.on(group),
        What::Prepare => c.prepare,
        What::KeepOld => c.keep_old,
        What::UsePc => c.use_pc,
        _ => false,
    }
}

fn recommendation(w: &Widget, c: &Choices) -> Option<(&'static str, bool)> {
    if !matches!(
        w.scope,
        Scope::Tab(Tab::Performance | Tab::Fixes | Tab::Controls)
    ) {
        return None;
    }
    if let What::Toggle(group) = w.what {
        let recommended_on = group
            .iter()
            .all(|&(key, on, _)| Choices::recommended(key) == on);
        let matches = group
            .iter()
            .all(|&(key, _, _)| c.get(key) == Choices::recommended(key));
        return Some((if recommended_on { "On" } else { "Off" }, matches));
    }
    let (key, options) = step_options(w.what);
    let recommended = step_value(w.what, Choices::recommended(key));
    let index = step_index(options, recommended)?;
    let current = step_value(w.what, c.get(key));
    Some((
        options[index].1,
        step_index(options, current) == Some(index),
    ))
}

fn row_keys(what: What) -> Vec<&'static str> {
    match what {
        What::Toggle(group) => group.iter().map(|&(key, _, _)| key).collect(),
        What::Fsr => vec![SCALE, UPSCALER],
        _ => {
            let key = step_options(what).0;
            if key.is_empty() {
                Vec::new()
            } else {
                vec![key]
            }
        }
    }
}

fn usable(what: What, s: &State) -> bool {
    let idle = !BUSY.load(Ordering::Acquire);
    match what {
        what if !step_options(what).1.is_empty() => idle,
        What::Play => idle || s.progress.is_some(),
        What::Shaders | What::Warm | What::WarmAll => {
            idle && s.capabilities.is_some_and(|caps| {
                caps.supports(match what {
                    What::Shaders => Job::Shaders,
                    What::Warm => Job::Warm,
                    _ => Job::WarmAll,
                })
            })
        }
        What::Overnight => {
            idle && s.capabilities.is_some_and(|caps| {
                caps.warm_used
                    && caps.warm_all
                    && (caps.shaders || s.health.is_some_and(|health| !health.needs_translate()))
            })
        }
        What::Build
        | What::ApplyCache
        | What::Safe
        | What::Defaults
        | What::Browse
        | What::Toggle(_)
        | What::Prepare
        | What::UsePc
        | What::KeepOld => idle,
        _ => true,
    }
}

fn widget_help(w: &Widget, s: &State) -> &'static str {
    match w.what {
        What::Build | What::Toggle(KBM) | What::Toggle(PANEL)
            if s.choices.build().is_some_and(Build::is_old) =>
        {
            OLD_BUILD_HELP
        }
        What::Shaders if s.capabilities.is_some_and(|caps| !caps.shaders) => {
            "This build does not support the shaders command."
        }
        What::Warm if s.capabilities.is_some_and(|caps| !caps.warm_used) => {
            "This build does not support warm --used."
        }
        What::WarmAll if s.capabilities.is_some_and(|caps| !caps.warm_all) => {
            "This build does not support the warm command."
        }
        What::Shaders | What::Warm | What::WarmAll if s.capabilities.is_none() => {
            "Checking which preparation commands this build supports."
        }
        What::WarmAll => WARM_ALL_NOTE,
        _ => w.help,
    }
}

fn cache_summary(s: &State) -> String {
    let Some(cache) = &s.cache else {
        return s
            .cache_error
            .clone()
            .unwrap_or_else(|| "Checking build cache...".into());
    };
    let mut summary = format!(
        "Build {}  \u{00b7}  {:.1} MiB freed",
        cache.id,
        cache.freed as f64 / (1024.0 * 1024.0)
    );
    if cache.prune_failures > 0 {
        summary.push_str(&format!(
            "  \u{00b7}  {} old caches could not be removed",
            cache.prune_failures
        ));
    }
    summary
}

fn short_profile_summary(c: &Choices) -> String {
    [What::Console, What::Fsr, What::Framegen, What::Cap]
        .iter()
        .filter_map(|&what| {
            let (values, at) = values(what, c);
            values.into_iter().nth(at)
        })
        .collect::<Vec<_>>()
        .join("  \u{00b7}  ")
        .to_uppercase()
}

struct Canvas {
    graphics: *mut GpGraphics,
    dc: HDC,
}

impl Canvas {
    fn path(&self, at: [i32; 4], radius: i32, f: impl FnOnce(*mut GpPath)) {
        let [x, y, w, h] = at.map(|v| px(v) as f32);
        let r = (px(radius) as f32).min(w / 2.0).min(h / 2.0);
        let mut path = null_mut();
        // SAFETY: a path of ours, closed, used and released.
        unsafe {
            GdipCreatePath(FillModeAlternate, &mut path);
            if r <= 0.5 {
                let rect = RectF {
                    X: x,
                    Y: y,
                    Width: w,
                    Height: h,
                };
                GdipAddPathRectangle(path, rect.X, rect.Y, rect.Width, rect.Height);
            } else {
                let d = r * 2.0;
                GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
                GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
                GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
                GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
                GdipClosePathFigure(path);
            }
            f(path);
            GdipDeletePath(path);
        }
    }

    fn fill_rect_argb(&self, at: [i32; 4], argb: u32) {
        let [x, y, w, h] = at.map(|v| px(v) as f32);
        let mut brush = null_mut();
        // SAFETY: a brush of ours on a live canvas.
        unsafe {
            GdipCreateSolidFill(argb, &mut brush);
            GdipFillRectangle(self.graphics, brush.cast(), x, y, w, h);
            GdipDeleteBrush(brush.cast());
        }
    }

    fn round_argb(&self, at: [i32; 4], radius: i32, argb: u32) {
        self.path(at, radius, |path| {
            let mut brush = null_mut();
            // SAFETY: a brush of ours on a live canvas.
            unsafe {
                GdipCreateSolidFill(argb, &mut brush);
                GdipFillPath(self.graphics, brush.cast(), path);
                GdipDeleteBrush(brush.cast());
            }
        });
    }

    fn stroke_round_argb(&self, at: [i32; 4], radius: i32, width: f32, argb: u32) {
        self.path(at, radius, |path| {
            let mut pen = null_mut();
            // SAFETY: a pen of ours on a live canvas.
            unsafe {
                GdipCreatePen1(
                    argb,
                    width * DPI.load(Ordering::Relaxed) as f32 / 96.0,
                    UnitPixel,
                    &mut pen,
                );
                GdipDrawPath(self.graphics, pen, path);
                GdipDeletePen(pen);
            }
        });
    }

    fn line_argb(&self, x1: i32, y1: i32, x2: i32, y2: i32, width: f32, argb: u32) {
        let mut pen = null_mut();
        // SAFETY: a pen of ours on a live canvas.
        unsafe {
            GdipCreatePen1(
                argb,
                width * DPI.load(Ordering::Relaxed) as f32 / 96.0,
                UnitPixel,
                &mut pen,
            );
            GdipDrawLine(
                self.graphics,
                pen,
                px(x1) as f32,
                px(y1) as f32,
                px(x2) as f32,
                px(y2) as f32,
            );
            GdipDeletePen(pen);
        }
    }

    fn gradient_h_argb(&self, at: [i32; 4], radius: i32, left: u32, right: u32) {
        self.path(at, radius, |path| {
            let [x, y, w, _] = at.map(|v| px(v) as f32);
            let (from, to) = (
                PointF { X: x - 0.5, Y: y },
                PointF {
                    X: x + w + 0.5,
                    Y: y,
                },
            );
            let mut brush = null_mut();
            // SAFETY: a brush of ours on a live canvas.
            unsafe {
                GdipCreateLineBrush(&from, &to, left, right, WrapModeTileFlipXY, &mut brush);
                GdipFillPath(self.graphics, brush.cast(), path);
                GdipDeleteBrush(brush.cast());
            }
        });
    }

    fn gradient_v_argb(&self, at: [i32; 4], top: u32, bottom: u32) {
        let [x, y, w, h] = at.map(|v| px(v) as f32);
        let (from, to) = (
            PointF { X: x, Y: y - 0.5 },
            PointF {
                X: x,
                Y: y + h + 0.5,
            },
        );
        let mut brush = null_mut();
        // SAFETY: a brush of ours on a live canvas.
        unsafe {
            GdipCreateLineBrush(&from, &to, top, bottom, WrapModeTileFlipXY, &mut brush);
            GdipFillRectangle(self.graphics, brush.cast(), x, y, w, h);
            GdipDeleteBrush(brush.cast());
        }
    }

    fn gradient_diag_argb(&self, at: [i32; 4], tl: u32, br: u32) {
        let [x, y, w, h] = at.map(|v| px(v) as f32);
        let (from, to) = (PointF { X: x, Y: y }, PointF { X: x + w, Y: y + h });
        let mut brush = null_mut();
        // SAFETY: a brush of ours on a live canvas.
        unsafe {
            GdipCreateLineBrush(&from, &to, tl, br, WrapModeTileFlipXY, &mut brush);
            GdipFillRectangle(self.graphics, brush.cast(), x, y, w, h);
            GdipDeleteBrush(brush.cast());
        }
    }

    /// Signature GTA VI 4-stop white-to-lavender horizontal highlight bar.
    fn selection_bar(&self, at: [i32; 4]) {
        let [x, y, w, h] = at.map(|v| px(v) as f32);
        let (from, to) = (
            PointF { X: x - 0.5, Y: y },
            PointF {
                X: x + w + 0.5,
                Y: y,
            },
        );
        let stops: [u32; 4] = [0xfcffffff, 0xf8ffffff, 0xa8eee0f2, 0x7cdec6e4];
        let pos: [f32; 4] = [0.0, 0.56, 0.78, 1.0];
        let mut brush = null_mut();
        // SAFETY: valid 4-stop preset blend on a live GDI+ linear gradient brush.
        unsafe {
            GdipCreateLineBrush(
                &from,
                &to,
                stops[0],
                stops[3],
                WrapModeTileFlipXY,
                &mut brush,
            );
            GdipSetLinePresetBlend(brush, stops.as_ptr(), pos.as_ptr(), stops.len() as i32);
            GdipFillRectangle(self.graphics, brush.cast(), x, y, w, h);
            GdipDeleteBrush(brush.cast());
        }
        self.stroke_round_argb(at, 0, 1.0, 0x70ffffff);
    }

    /// Soft radial dusk-plum backdrop glow behind the centered logo on Home.
    fn radial_glow(&self, cx: i32, cy: i32, rx: i32, ry: i32, center_argb: u32) {
        let (cx, cy, rx, ry) = (px(cx) as f32, px(cy) as f32, px(rx) as f32, px(ry) as f32);
        let mut path = null_mut();
        let mut brush = null_mut();
        // SAFETY: path + path-gradient brush created, drawn, and deleted here.
        unsafe {
            GdipCreatePath(FillModeAlternate, &mut path);
            GdipAddPathEllipse(path, cx - rx, cy - ry, rx * 2.0, ry * 2.0);
            if GdipCreatePathGradientFromPath(path, &mut brush) == Ok && !brush.is_null() {
                GdipSetPathGradientCenterColor(brush, center_argb);
                let surround = [0x00180e28u32];
                let mut count = 1i32;
                GdipSetPathGradientSurroundColorsWithCount(brush, surround.as_ptr(), &mut count);
                GdipFillPath(self.graphics, brush.cast(), path);
                GdipDeleteBrush(brush.cast());
            }
            GdipDeletePath(path);
        }
    }

    fn circle_argb(&self, cx: i32, cy: i32, r: i32, argb: u32) {
        let (cx, cy, r) = (px(cx) as f32, px(cy) as f32, px(r) as f32);
        let mut brush = null_mut();
        // SAFETY: a brush of ours on a live canvas.
        unsafe {
            GdipCreateSolidFill(argb, &mut brush);
            GdipFillEllipse(
                self.graphics,
                brush.cast(),
                cx - r,
                cy - r,
                r * 2.0,
                r * 2.0,
            );
            GdipDeleteBrush(brush.cast());
        }
    }

    fn triangle_argb(&self, pts: [(f32, f32); 3], argb: u32) {
        let scale = DPI.load(Ordering::Relaxed) as f32 / 96.0;
        let poly = pts.map(|(x, y)| PointF {
            X: x * scale,
            Y: y * scale,
        });
        let mut brush = null_mut();
        // SAFETY: 3-point polygon on a live canvas.
        unsafe {
            GdipCreateSolidFill(argb, &mut brush);
            GdipFillPolygon(
                self.graphics,
                brush.cast(),
                poly.as_ptr(),
                3,
                FillModeAlternate,
            );
            GdipDeleteBrush(brush.cast());
        }
    }

    /// Draws the signature GTA VI hollow rose-pink `VI` monogram in the top-left.
    fn draw_vi_monogram(&self, x: f32, y: f32, h: f32, argb: u32) {
        let s = DPI.load(Ordering::Relaxed) as f32 / 96.0;
        let p = |dx: f32, dy: f32| PointF {
            X: (x + dx * h) * s,
            Y: (y + dy * h) * s,
        };
        let v_pts = [
            p(0.00, 0.00),
            p(0.28, 0.00),
            p(0.47, 0.56),
            p(0.66, 0.00),
            p(0.94, 0.00),
            p(0.56, 1.00),
            p(0.38, 1.00),
        ];
        let i_pts = [p(1.04, 0.00), p(1.30, 0.00), p(1.30, 1.00), p(1.04, 1.00)];
        let mut pen = null_mut();
        // SAFETY: vector polygon outlines drawn and released here.
        unsafe {
            GdipCreatePen1(argb, 1.35 * s, UnitPixel, &mut pen);
            GdipDrawPolygon(self.graphics, pen, v_pts.as_ptr(), v_pts.len() as i32);
            GdipDrawPolygon(self.graphics, pen, i_pts.as_ptr(), i_pts.len() as i32);
            GdipDeletePen(pen);
        }
    }

    fn text(
        &self,
        text: &str,
        at: [i32; 4],
        size: i32,
        weight: i32,
        rgb: u32,
        format: DRAW_TEXT_FORMAT,
    ) {
        let [x, y, w, h] = at.map(px);
        let mut rect = RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        };
        let mut line = wide(text);
        line.pop();
        // SAFETY: a font of ours, restored and deleted; `line` has `line.len()` UTF-16 units.
        unsafe {
            let font = CreateFontW(
                -px(size),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                wide("Segoe UI").as_ptr(),
            );
            let old = SelectObject(self.dc, font);
            SetTextColor(self.dc, colour(rgb));
            DrawTextW(
                self.dc,
                line.as_mut_ptr(),
                line.len() as i32,
                &mut rect,
                format | DT_NOPREFIX,
            );
            SelectObject(self.dc, old);
            DeleteObject(font);
        }
    }
}

const LINE: DRAW_TEXT_FORMAT = DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS;

fn tab_of(what: What) -> Option<Tab> {
    match what {
        What::Tab(tab) => Some(tab),
        _ => None,
    }
}

fn draw_top_bar(c: &Canvas, s: &State) {
    c.fill_rect_argb([0, 0, WIDTH, TOP_H], TOP_BAR_ARGB);
    c.line_argb(0, TOP_H, WIDTH, TOP_H, 1.0, HAIRLINE_ARGB);

    // Top-left signature hollow rose-pink VI monogram + wordmark.
    c.draw_vi_monogram(22.0, 15.0, 22.0, 0xee00_0000 | ROSE);
    c.text("Valhalla", [62, 12, 78, 28], 15, 700, INK, LINE);
    c.text(
        concat!("v", env!("CARGO_PKG_VERSION")),
        [140, 14, 60, 26],
        11,
        400,
        FAINT,
        LINE,
    );

    // Top-bar widgets (GTA VI tab strip and window controls).
    for (n, w) in WIDGETS.iter().enumerate() {
        if w.scope != Scope::Global || w.at[1] >= TOP_H {
            continue;
        }
        let hot = s.hot == Some(n);
        match w.kind {
            Kind::Tab => {
                let selected = tab_of(w.what) == Some(s.tab);
                if selected {
                    c.round_argb(w.at, 2, 0xffffffff);
                    c.text(w.label, w.at, 12, 700, INK_DARK, LINE | DT_CENTER);
                } else {
                    c.fill_rect_argb(w.at, if hot { 0x34ffffff } else { 0x16ffffff });
                    c.text(
                        w.label,
                        w.at,
                        12,
                        600,
                        if hot { 0xffffff } else { SUBTEXT },
                        LINE | DT_CENTER,
                    );
                }
            }
            Kind::WinBtn => {
                let bg = if !hot {
                    0x00000000
                } else if w.what == What::Close {
                    0xe800_0000 | CLOSE_HOT
                } else {
                    0x28ffffff
                };
                if bg != 0 {
                    c.round_argb(w.at, 3, bg);
                }
                c.text(
                    w.label,
                    w.at,
                    13,
                    600,
                    if hot { 0xffffff } else { SUBTEXT },
                    LINE | DT_CENTER,
                );
            }
            _ => {}
        }
    }
}

/// Draws a sunset waterfront using launcher-owned vector artwork.
fn draw_waterfront(c: &Canvas) {
    c.gradient_v_argb([0, 0, WIDTH, 396], 0xff32214d, 0xffd87888);
    c.radial_glow(714, 228, 491, 256, 0xbfffb98a);
    c.circle_argb(854, 283, 57, 0xfff6ac89);

    c.gradient_v_argb([0, 375, WIDTH, HEIGHT - 375], 0xff80567e, 0xff231738);
    for i in 0..30 {
        let y = 382 + i * 6;
        let x = (i * 163 + 43) % WIDTH;
        let length = 68 + (i * 57 % 180);
        c.gradient_h_argb([x - 40, y, length, 1 + i % 2], 0, 0x00f6b299, 0x6cf6b299);
    }

    // Distant skyline in two layers, with rooftop details and lights.
    for (i, (x, w, h)) in [
        (8, 32, 47),
        (43, 78, 34),
        (107, 34, 86),
        (151, 28, 55),
        (181, 37, 111),
        (224, 25, 60),
        (256, 47, 76),
        (312, 52, 46),
        (357, 31, 67),
        (403, 78, 29),
        (516, 35, 23),
        (609, 38, 20),
        (687, 31, 27),
        (795, 42, 28),
        (933, 28, 41),
        (971, 38, 65),
        (1014, 32, 43),
        (1051, 36, 82),
        (1093, 34, 52),
        (1138, 24, 71),
    ]
    .into_iter()
    .enumerate()
    {
        let y = 378 - h;
        c.gradient_v_argb([x, y, w, h], 0xff70446c, 0xff3d2b50);
        c.fill_rect_argb([x + w / 3, y - 4, w / 3, 4], 0xff70446c);
        if h > 80 {
            c.line_argb(x + w / 2, y - 4, x + w / 2, y - 18, 1.0, 0xff70446c);
        }
        for floor in 0..(h / 10) {
            for col in 0..(w / 9) {
                if (i as i32 + floor * 3 + col * 5) % 4 == 0 {
                    c.fill_rect_argb([x + 4 + col * 9, y + 5 + floor * 10, 3, 2], 0xb0f4bc9f);
                }
            }
        }
    }
    c.fill_rect_argb([0, 375, WIDTH, 4], 0xff482d58);
    c.gradient_h_argb([475, 420, 584, 2], 0, 0x00ffb398, 0x70ffb398);

    // Palms frame the foreground, outside the settings and the central title.
    for (x, y, direction) in [(74, 285, -1), (1110, 254, 1), (1054, 327, 1)] {
        c.line_argb(x, y, x + direction * 36, 547, 6.0, 0xff241a38);
        for (dx, dy) in [
            (-56, 22),
            (-44, -20),
            (-26, -43),
            (17, -41),
            (47, -25),
            (61, 13),
            (42, 38),
        ] {
            c.triangle_argb(
                [
                    (x as f32, y as f32),
                    ((x + dx / 2) as f32, (y + dy / 2 - 9) as f32),
                    ((x + dx) as f32, (y + dy) as f32),
                ],
                0xff241a38,
            );
        }
    }
}

fn draw_build_picker(c: &Canvas, s: &State, w: &Widget, hot: bool) {
    let [x, y, width, height] = w.at;
    c.round_argb(w.at, 4, if hot { 0xdc241638 } else { 0xe0180f28 });
    c.stroke_round_argb(
        w.at,
        4,
        1.0,
        if hot {
            0xc800_0000 | ROSE
        } else {
            BORDER_CRISP_ARGB
        },
    );
    c.text(w.label, [x + 16, y, 95, height], 13, 600, SUBTEXT, LINE);
    let name = s
        .choices
        .build()
        .map_or("Choose a build".into(), |b| b.name(&s.current));
    c.text(
        &name,
        [x + 108, y, width - 150, height],
        15,
        600,
        INK,
        LINE | DT_RIGHT,
    );
    c.text(
        "\u{25be}",
        [x + width - 33, y, 20, height],
        14,
        600,
        ROSE,
        LINE | DT_CENTER,
    );
}

fn shaders_status(health: CacheHealth, suffix: &str) -> String {
    match health {
        CacheHealth::Checked(c) if c.shaders_fresh => {
            format!("Up to date ({})", fmt_num(c.shaders_count))
        }
        CacheHealth::Checked(c) if !c.shaders_any => "Needs translating (empty)".into(),
        CacheHealth::Checked(c) => match c.shaders_missing {
            Some(n) if n > 0 => format!("{} need translating", fmt_num(n)),
            _ => "Needs translating".into(),
        },
        CacheHealth::Approximate(_) if !health.needs_translate() => format!("Up to date{suffix}"),
        CacheHealth::Approximate(c) => {
            format!(
                "{} need translating{suffix}",
                fmt_num(c.shaders - c.translated)
            )
        }
    }
}

fn pipeline_status(counts: super::cache::PipelineCounts, suffix: &str) -> String {
    if counts.total == 0 {
        return format!("None recorded{suffix}");
    }
    format!(
        "{} of {} need warming{suffix}",
        fmt_num(counts.missing),
        fmt_num(counts.total)
    )
}

fn cache_action(health: CacheHealth, what: What) -> bool {
    match what {
        What::Shaders => health.needs_translate(),
        What::Warm => health.used().missing > 0,
        What::WarmAll => health.known().is_some_and(|c| c.missing > 0),
        _ => false,
    }
}

fn draw_cache_status(c: &Canvas, s: &State) {
    let at = [266, 451, 620, 86];
    c.round_argb(at, 4, 0xe0180f28);
    c.stroke_round_argb(at, 4, 1.0, BORDER_CRISP_ARGB);
    let (state, colour, shaders, pipelines) = if let Some(health) = s.health {
        let (state, colour) = if health.needs_translate() {
            ("NEEDS TRANSLATE", ORANGE)
        } else if health.used().missing > 0 {
            ("NEEDS WARM", AMBER)
        } else {
            ("READY", TEAL)
        };
        let suffix = if matches!(health, CacheHealth::Approximate(_)) {
            " (approx)"
        } else {
            ""
        };
        (
            state,
            colour,
            format!("Shaders: {}", shaders_status(health, suffix)),
            format!("Used pipelines: {}", pipeline_status(health.used(), suffix)),
        )
    } else {
        let (label, detail) = if let Some(error) = &s.cache_error {
            ("UNAVAILABLE", error.as_str())
        } else if !game_path(&s.choices).is_file() {
            (
                "GAME REQUIRED",
                "Choose the game executable to check its cache.",
            )
        } else {
            (
                "CHECKING CACHE",
                "Reading the shader and pipeline inventories...",
            )
        };
        (label, DIM, detail.to_owned(), String::new())
    };
    c.text(
        &shaders,
        [282, 460, 415, 31],
        13,
        600,
        INK,
        LINE | DT_END_ELLIPSIS,
    );
    c.text(
        &pipelines,
        [282, 491, 415, 31],
        13,
        400,
        SUBTEXT,
        LINE | DT_END_ELLIPSIS,
    );
    let badge = [710, 475, 158, 35];
    c.round_argb(badge, 4, 0x2200_0000 | colour);
    c.stroke_round_argb(badge, 4, 1.0, 0x6f00_0000 | colour);
    c.text(state, badge, 12, 800, colour, LINE | DT_CENTER);
}

fn draw_home(c: &Canvas, s: &State) {
    c.gradient_v_argb([0, TOP_H, WIDTH, 68], 0x62140c20, 0x00140c20);
    c.gradient_v_argb([0, BOTTOM_Y - 96, WIDTH, 96], 0x00140c20, 0x94140c20);

    c.radial_glow(WIDTH / 2, 288, 362, 176, 0x9e1a0e2c);
    c.draw_vi_monogram(484.0, 153.0, 142.0, 0xaaffbb91);
    c.text(
        "VALHALLA",
        [265, 249, 626, 112],
        86,
        900,
        0x301c40,
        LINE | DT_CENTER,
    );
    c.text(
        "VALHALLA",
        [263, 244, 626, 112],
        86,
        900,
        INK,
        LINE | DT_CENTER,
    );
    c.gradient_h_argb([338, 350, 476, 2], 0, 0x00f59eb6, 0xc4ffc28c);

    // Sleek floating launch-profile pill below the logo.
    if let Some((n, pill)) = WIDGETS
        .iter()
        .enumerate()
        .find(|(_, w)| w.what == What::HomeSummary)
    {
        let hot = s.hot == Some(n);
        let missing_exe = !game_path(&s.choices).is_file();
        let bg = if hot { 0xdc241638 } else { 0xc6180f28 };
        let border = if missing_exe {
            0x9000_0000 | AMBER
        } else if hot {
            0xa800_0000 | ROSE
        } else {
            BORDER_CRISP_ARGB
        };
        c.round_argb(pill.at, 4, bg);
        c.stroke_round_argb(pill.at, 4, 1.0, border);
        // Thin signature rose or amber accent bar on the left edge of the pill.
        c.fill_rect_argb(
            [pill.at[0] + 1, pill.at[1] + 5, 3, pill.at[3] - 10],
            0xff00_0000 | if missing_exe { AMBER } else { ROSE_BRIGHT },
        );
        let text = if missing_exe {
            "SELECT GAME_SCARLETT_MASTER.EXE TO PLAY  \u{00b7}  CLICK TO BROWSE".to_owned()
        } else {
            short_profile_summary(&s.choices)
        };
        c.text(
            &text,
            [pill.at[0] + 14, pill.at[1], pill.at[2] - 28, pill.at[3]],
            12,
            600,
            if missing_exe { AMBER } else { INK },
            LINE | DT_CENTER,
        );
    }
    if let Some((i, w)) = WIDGETS
        .iter()
        .enumerate()
        .find(|(_, w)| w.what == What::Build && w.scope == Scope::Tab(Tab::Home))
    {
        draw_build_picker(c, s, w, s.hot == Some(i) && usable(w.what, s));
    }
    draw_cache_status(c, s);
}

fn draw_inspector(c: &Canvas, s: &State, choices: &Choices, active_idx: Option<usize>) {
    // Vertical GTA VI divider rule between left list and right inspector.
    c.line_argb(708, TOP_H + 22, 708, BOTTOM_Y - 24, 1.0, HAIRLINE_ARGB);

    let x = 734;
    let w = WIDTH - x - 42;
    let y = TOP_H + 24;

    let Some(wgt) = active_idx.and_then(|i| WIDGETS.get(i)) else {
        return;
    };

    // Uppercase setting heading + signature fading rose-pink rule (exact match to GTA VI Settings).
    c.text(
        &wgt.label.to_ascii_uppercase(),
        [x, y, w, 26],
        16,
        700,
        INK,
        LINE,
    );
    c.gradient_h_argb([x, y + 30, w, 2], 0, 0xff00_0000 | ROSE_TOGGLE, ROSE_TOGGLE);

    // Description body.
    c.text(
        widget_help(wgt, s),
        [x, y + 44, w, 182],
        13,
        400,
        SUBTEXT,
        DT_WORDBREAK,
    );

    // Contextual metadata block underneath a subtle hairline.
    let my = y + 230;
    c.line_argb(x, my, x + w, my, 1.0, HAIRLINE_ARGB);

    let mut meta: Vec<(&str, String, u32)> = Vec::new();
    if wgt.kind == Kind::Step {
        let (all, at) = values(wgt.what, choices);
        if let Some(cur) = all.get(at) {
            meta.push(("CURRENT", cur.clone(), INK));
        }
    } else if wgt.kind == Kind::Switch {
        let on = is_on(wgt.what, choices);
        meta.push((
            "STATE",
            if on {
                "Enabled".into()
            } else {
                "Disabled".into()
            },
            if on { ROSE } else { DIM },
        ));
    }
    let recommended = recommendation(wgt, choices);
    if let Some((value, matches)) = recommended {
        c.text(
            &format!("Recommended: {value}"),
            [x, my + 10, w, 24],
            14,
            700,
            if matches { TEAL } else { AMBER },
            LINE,
        );
    }
    if s.tab == Tab::Tools
        && let Some(cache) = &s.cache
    {
        meta.push(("BUILD ID", cache.id.clone(), INK));
        meta.push((
            "CACHE SPACE FREED",
            format!("{:.1} MiB", cache.freed as f64 / 1_048_576.0),
            TEAL,
        ));
    }

    let mut ry = my + if recommended.is_some() { 41 } else { 14 };
    for (k, v, col) in meta {
        c.text(k, [x, ry, 130, 22], 11, 600, DIM, LINE);
        c.text(
            &v,
            [x + 130, ry, w - 130, 22],
            12,
            600,
            col,
            LINE | DT_RIGHT,
        );
        ry += 26;
    }

    let overrides: Env = extra(&choices.extra);
    let note = if row_keys(wgt.what)
        .iter()
        .any(|key| overrides.contains_key(*key))
    {
        "Changing this row replaces its More override."
    } else if s.tab == Tab::Fixes && choices.build().is_some_and(Build::is_old) {
        "Some fixes require Port or a newer build."
    } else {
        ""
    };
    c.text(note, [x, ry + 8, w, 38], 12, 400, AMBER, DT_WORDBREAK);

    // Compact hint footer in the inspector, tailored per tab.
    let footer_hint = match s.tab {
        Tab::Graphics | Tab::Performance | Tab::Fixes | Tab::Controls => {
            "Click a row to toggle or step. Right-click a stepper to step back."
        }
        Tab::Tools => "Enter launches the game  \u{00b7}  Esc closes the launcher.",
        Tab::Home => "",
    };
    c.text(
        footer_hint,
        [x, BOTTOM_Y - 56, w, 34],
        11,
        400,
        FAINT,
        DT_WORDBREAK,
    );
}

fn draw_tool_cache(c: &Canvas, s: &State) {
    c.text(
        "SHADERS & PIPELINE CACHE",
        [42, 372, 640, 17],
        13,
        700,
        INK,
        LINE,
    );
    let Some(health) = s.health else {
        let message = if let Some(error) = &s.cache_error {
            error.as_str()
        } else if !game_path(&s.choices).is_file() {
            "Choose the game executable to check its cache."
        } else {
            "Checking which shaders and pipelines need work..."
        };
        c.text(message, [42, 390, 640, 24], 12, 400, SUBTEXT, LINE);
        return;
    };
    let suffix = if matches!(health, CacheHealth::Approximate(_)) {
        " (approx)"
    } else {
        ""
    };
    let known = health.known().map_or_else(
        || "Count unavailable".to_owned(),
        |counts| pipeline_status(counts, ""),
    );
    for (x, label, detail, action) in [
        (42, "Shaders", shaders_status(health, ""), What::Shaders),
        (
            260,
            "Used pipelines",
            pipeline_status(health.used(), ""),
            What::Warm,
        ),
        (478, "All known pipelines", known, What::WarmAll),
    ] {
        c.text(
            &format!("{label}{suffix}"),
            [x, 389, 204, 19],
            13,
            700,
            INK,
            LINE,
        );
        let colour = if cache_action(health, action) {
            AMBER
        } else {
            SUBTEXT
        };
        c.text(&detail, [x, 408, 204, 19], 12, 400, colour, LINE);
    }
}

fn draw_recommendation(c: &Canvas, x: i32, y: i32, h: i32, matches: bool, highlighted: bool) {
    let (label, colour) = match (matches, highlighted) {
        (true, true) => ("Recommended", 0x18564f),
        (true, false) => ("Recommended", TEAL),
        (false, true) => ("Changed", 0x764600),
        (false, false) => ("Changed", AMBER),
    };
    c.text(
        label,
        [x + 308, y, 106, h],
        11,
        600,
        colour,
        LINE | DT_RIGHT,
    );
}

fn draw_settings_stage(c: &Canvas, s: &State) {
    // Translucent dusk violet-to-plum GTA VI glass wash over the waterfront art.
    c.gradient_diag_argb(
        [0, TOP_H, WIDTH, BOTTOM_Y - TOP_H],
        SHELL_TOP_ARGB,
        SHELL_BOT_ARGB,
    );

    match s.tab {
        Tab::Graphics => {
            c.text(
                "UPSCALING & FRAME GENERATION",
                [42, 74, 640, 22],
                13,
                700,
                INK,
                LINE,
            );
            c.text("DISPLAY & CONSOLE", [42, 268, 640, 22], 13, 700, INK, LINE);
        }
        Tab::Performance => {
            c.text(
                "RENDERER & STREAMING",
                [42, 64, 640, 20],
                13,
                700,
                INK,
                LINE,
            );
        }
        Tab::Fixes => {
            c.text("PICTURE FIXES", [42, 64, 640, 20], 13, 700, INK, LINE);
        }
        Tab::Controls => {
            c.text("CONTROLS & DEBUG", [42, 64, 640, 20], 13, 700, INK, LINE);
            c.text("MORE", [42, 442, 640, 20], 13, 700, INK, LINE);
            c.round_argb([42, 466, 640, 34], 3, 0xff00_0000 | FIELD_RGB);
            c.stroke_round_argb([42, 466, 640, 34], 3, 1.0, BORDER_CRISP_ARGB);
            c.text(
                "Separate overrides with semicolons. They take precedence over the profile.",
                [42, 504, 640, 20],
                11,
                400,
                DIM,
                LINE,
            );
        }
        Tab::Tools => {
            c.text("GAME EXECUTABLE", [42, 74, 640, 22], 13, 700, INK, LINE);
            c.round_argb([42, 106, 518, 40], 3, 0xff00_0000 | FIELD_RGB);
            c.stroke_round_argb([42, 106, 518, 40], 3, 1.0, BORDER_CRISP_ARGB);
            c.text(
                "Use existing cache folder",
                [42, 196, 518, 22],
                12,
                600,
                SUBTEXT,
                LINE,
            );
            c.round_argb([42, 220, 518, 34], 3, 0xff00_0000 | FIELD_RGB);
            c.stroke_round_argb([42, 220, 518, 34], 3, 1.0, BORDER_CRISP_ARGB);
            draw_tool_cache(c, s);
            c.text(
                &s.choices.logs().display().to_string(),
                [448, 496, 234, 38],
                12,
                400,
                SUBTEXT,
                DT_SINGLELINE | DT_VCENTER | DT_PATH_ELLIPSIS,
            );
        }
        Tab::Home => return,
    }

    // Determine which widget is highlighted (hovered tab widget, else remembered selection).
    let active_idx = s
        .hot
        .filter(|&i| WIDGETS[i].scope == Scope::Tab(s.tab))
        .or_else(|| {
            s.selected
                .filter(|&i| WIDGETS[i].scope == Scope::Tab(s.tab))
        })
        .or_else(|| first_inspectable(s.tab));

    let choices = s.choices.configured();
    for (n, w) in WIDGETS.iter().enumerate() {
        if w.scope != Scope::Tab(s.tab) {
            continue;
        }
        let on = usable(w.what, s);
        let highlighted = active_idx == Some(n);
        let hot = on && s.hot == Some(n);
        let [x, y, wide, h] = w.at;
        let recommended = recommendation(w, &choices);

        match w.kind {
            Kind::Step => {
                if highlighted {
                    c.selection_bar(w.at);
                } else {
                    c.line_argb(x, y + h, x + wide, y + h, 1.0, HAIRLINE_ARGB);
                }
                let label_col = if !on {
                    if highlighted { 0x6c5e78 } else { FAINT }
                } else if highlighted {
                    INK_DARK
                } else {
                    INK
                };
                c.text(
                    w.label,
                    [x + 12, y, if recommended.is_some() { 290 } else { 210 }, h],
                    14,
                    if highlighted { 600 } else { 400 },
                    label_col,
                    LINE,
                );

                let (all, at) = values(w.what, &choices);
                let value = all.get(at).map_or("", String::as_str);
                let count = format!("{} / {}", at + 1, all.len().max(1));

                let val_col = if !on {
                    if highlighted { 0x6c5e78 } else { FAINT }
                } else if highlighted {
                    INK_DARK
                } else {
                    INK
                };
                let value_rect = if recommended.is_some() {
                    [x + 425, y, wide - 478, h]
                } else {
                    [x + 216, y, wide - 318, h]
                };
                c.text(value, value_rect, 13, 600, val_col, LINE | DT_RIGHT);
                if let Some((_, matches)) = recommended {
                    draw_recommendation(c, x, y, h, matches, highlighted);
                } else {
                    let idx_col = if highlighted { 0x4b3b5a } else { DIM };
                    c.text(
                        &count,
                        [x + wide - 96, y, 42, h],
                        12,
                        400,
                        idx_col,
                        LINE | DT_RIGHT,
                    );
                }
                c.text(
                    "\u{2039}",
                    [x + wide - 48, y - 2, 20, h],
                    19,
                    600,
                    val_col,
                    LINE | DT_CENTER,
                );
                c.text(
                    "\u{203a}",
                    [x + wide - 26, y - 2, 20, h],
                    19,
                    600,
                    val_col,
                    LINE | DT_CENTER,
                );
            }
            Kind::Switch => {
                if highlighted {
                    c.selection_bar(w.at);
                } else {
                    c.line_argb(x, y + h, x + wide, y + h, 1.0, HAIRLINE_ARGB);
                }
                let set = is_on(w.what, &choices);
                let label_col = if !on {
                    if highlighted { 0x6c5e78 } else { FAINT }
                } else if highlighted {
                    INK_DARK
                } else {
                    INK
                };
                c.text(
                    w.label,
                    [
                        x + 12,
                        y,
                        if recommended.is_some() {
                            290
                        } else {
                            wide - 80
                        },
                        h,
                    ],
                    14,
                    if highlighted { 600 } else { 400 },
                    label_col,
                    LINE,
                );

                if let Some((_, matches)) = recommended {
                    draw_recommendation(c, x, y, h, matches, highlighted);
                }

                // Authentic GTA VI pill toggle (rose-pink track when ON, translucent track when OFF).
                let track = [x + wide - 48, y + (h - 18) / 2, 36, 18];
                let track_fill = if set && on {
                    0xff00_0000 | ROSE_TOGGLE
                } else if highlighted {
                    0x583c2648
                } else {
                    0x2effffff
                };
                let track_border = if set && on {
                    0x902e1426
                } else if highlighted {
                    0x902e1c38
                } else {
                    0x70ffffff
                };
                c.round_argb(track, 9, track_fill);
                c.stroke_round_argb(track, 9, 1.0, track_border);
                let knob_cx = if set {
                    track[0] + track[2] - 9
                } else {
                    track[0] + 9
                };
                c.circle_argb(
                    knob_cx,
                    track[1] + 9,
                    6,
                    if on { 0xffffffff } else { 0xff8b7ca1 },
                );
            }
            Kind::BuildPicker => draw_build_picker(c, s, w, hot),
            Kind::Button => {
                let needs_work = s.health.is_some_and(|health| cache_action(health, w.what));
                let (fill, border, fg) = if !on {
                    (0x14ffffff, HAIRLINE_SOFT_ARGB, FAINT)
                } else if hot {
                    (0xffffffff, 0xffffffff, INK_DARK)
                } else if w.what == What::Overnight {
                    (0x3444_daca, 0xff00_0000 | TEAL, INK)
                } else if needs_work {
                    match w.what {
                        What::Shaders => (0xff00_0000 | ORANGE, 0xff00_0000 | ORANGE, INK_DARK),
                        What::Warm => (0xff00_0000 | AMBER, 0xff00_0000 | AMBER, INK_DARK),
                        _ => (0x26ff_c660, 0xff00_0000 | AMBER, AMBER),
                    }
                } else {
                    (0x1effffff, BORDER_CRISP_ARGB, INK)
                };
                c.round_argb(w.at, 3, fill);
                c.stroke_round_argb(w.at, 3, 1.0, border);
                c.text(w.label, w.at, 12, 700, fg, LINE | DT_CENTER);
                if matches!(w.what, What::Shaders | What::Warm | What::WarmAll) {
                    c.text(
                        w.help,
                        [x, y + h + 3, wide, 20],
                        11,
                        400,
                        SUBTEXT,
                        LINE | DT_CENTER,
                    );
                }
            }
            _ => {}
        }
    }

    draw_inspector(c, s, &choices, active_idx);
}

fn draw_bottom_bar(c: &Canvas, s: &State) {
    c.fill_rect_argb([0, BOTTOM_Y, WIDTH, BOTTOM_H], BOTTOM_BAR_ARGB);
    c.line_argb(0, BOTTOM_Y, WIDTH, BOTTOM_Y, 1.0, HAIRLINE_ARGB);
    // Subtle GTA VI rose-pink shimmer accent fading across the left half of the dock edge.
    c.gradient_h_argb(
        [0, BOTTOM_Y + 1, 460, 2],
        0,
        0x9000_0000 | ROSE_TOGGLE,
        ROSE_TOGGLE,
    );

    // Left: live system & launcher status strip (status headline + compact status chips + telemetry line).
    let exe_ok = game_path(&s.choices).is_file();
    let busy = BUSY.load(Ordering::Acquire);
    let is_error = s.status.starts_with("Ended with")
        || s.status.starts_with("Not started")
        || s.status.starts_with("Overnight failed");
    let (dot_col, state_label, state_col) = if busy {
        (ROSE_BRIGHT, "WORKING", ROSE_BRIGHT)
    } else if !exe_ok {
        (AMBER, "GAME MISSING", AMBER)
    } else if is_error {
        (AMBER, "LAST RUN ERROR", AMBER)
    } else {
        (TEAL, "GAME FOUND", INK)
    };

    if let Some((n, area)) = WIDGETS
        .iter()
        .enumerate()
        .find(|(_, w)| w.what == What::StatusArea)
    {
        if let Some(p) = &s.progress {
            // Live embedded progress bar for shader translation & pipeline warming.
            let x = area.at[0] + 6;
            let w = area.at[2] - 16;
            let row1_y = area.at[1] + 2;
            c.circle_argb(x + 4, row1_y + 10, 4, 0xff00_0000 | ROSE_BRIGHT);
            let heading = if p.steps > 1 {
                format!(
                    "STEP {}/{}  \u{00b7}  {}",
                    p.step,
                    p.steps,
                    p.title.to_ascii_uppercase()
                )
            } else {
                p.title.to_ascii_uppercase()
            };
            c.text(&heading, [x + 16, row1_y, w - 116, 20], 12, 700, INK, LINE);
            let pct_text = if p.total > 0 {
                format!("{}%", (p.done.min(p.total) * 100) / p.total)
            } else {
                "WORKING".to_owned()
            };
            let pct_col = if p.total > 0 && p.done >= p.total {
                TEAL
            } else {
                ROSE_BRIGHT
            };
            c.text(
                &pct_text,
                [x + w - 96, row1_y, 96, 20],
                12,
                700,
                pct_col,
                LINE | DT_RIGHT,
            );

            let bar = [x, area.at[1] + 27, w, 10];
            c.round_argb(bar, 5, 0x24ffffff);
            c.stroke_round_argb(bar, 5, 1.0, 0x40ffffff);
            let now = Instant::now();
            draw_progress_fill(c, bar, p, animation_time(now));
            c.text(
                &p.detail_at(now),
                [x, area.at[1] + 42, w, 20],
                12,
                400,
                SUBTEXT,
                LINE,
            );
        } else {
            let hot = s.hot == Some(n);
            if hot {
                c.round_argb(area.at, 4, 0x14ffffff);
            }
            let row1_y = area.at[1] + 5;
            c.circle_argb(area.at[0] + 10, row1_y + 11, 4, 0xff00_0000 | dot_col);
            c.text(
                state_label,
                [area.at[0] + 22, row1_y, 122, 22],
                12,
                700,
                state_col,
                LINE,
            );

            let mut cx = area.at[0] + 148;
            let badges = [
                if s.choices.safe {
                    ("SAFE MODE", AMBER, 82)
                } else {
                    ("PLAY PROFILE", TEAL, 98)
                },
                if s.choices.prepare {
                    ("AUTO-WARM", ROSE, 84)
                } else {
                    ("MANUAL WARM", SUBTEXT, 105)
                },
            ];
            for (label, col, bw) in badges {
                let chip = [cx, row1_y + 1, bw, 20];
                c.round_argb(chip, 3, 0x2200_0000 | col);
                c.stroke_round_argb(chip, 3, 1.0, 0x5500_0000 | col);
                c.text(label, chip, 10, 700, col, LINE | DT_CENTER);
                cx += bw + 8;
            }

            // Row 2: hover help, active job / post-run message, cache alert, or live telemetry.
            let has_live_msg = !s.status.is_empty()
                && s.status != "Ready."
                && !s.status.starts_with("Choose the game");
            let hovered_help = s
                .hot
                .map(|idx| &WIDGETS[idx])
                .filter(|w| w.what != What::StatusArea)
                .map(|w| widget_help(w, s).lines().next().unwrap_or_default());

            let (detail, detail_col): (String, u32) = if let Some(help) = hovered_help {
                (help.to_owned(), DIM)
            } else if busy {
                (s.status.clone(), ROSE)
            } else if is_error {
                (s.status.clone(), AMBER)
            } else if has_live_msg {
                (s.status.clone(), TEAL)
            } else if !exe_ok {
                (
                    format!("Click here to locate {TITLE} and enable launch."),
                    AMBER,
                )
            } else {
                (cache_summary(s), SUBTEXT)
            };
            c.text(
                &detail,
                [area.at[0] + 6, area.at[1] + 34, area.at[2] - 12, 22],
                12,
                400,
                detail_col,
                LINE,
            );
        }
    }

    // Far-right hero PLAY button (or CANCEL while a build/warm job runs).
    if let Some((n, w)) = WIDGETS
        .iter()
        .enumerate()
        .find(|(_, w)| w.what == What::Play)
    {
        let has_progress = s.progress.is_some();
        let on = usable(w.what, s);
        let hot = on && s.hot == Some(n);
        if has_progress {
            let (fill, border, fg) = if hot {
                (0xff00_0000 | CLOSE_HOT, 0xffffffff, INK)
            } else {
                (
                    0x3000_0000 | CLOSE_HOT,
                    0xcc00_0000 | ROSE_BRIGHT,
                    ROSE_BRIGHT,
                )
            };
            c.round_argb(w.at, 4, fill);
            c.stroke_round_argb(w.at, 4, 1.0, border);
            c.text("CANCEL", w.at, 17, 700, fg, LINE | DT_CENTER);
        } else if on {
            let (l, r) = if hot {
                (ROSE_HOT, ORANGE_HOT)
            } else {
                (ROSE_BRIGHT, ORANGE)
            };
            c.gradient_h_argb(w.at, 4, 0xff00_0000 | l, 0xff00_0000 | r);
            c.stroke_round_argb(w.at, 4, 1.0, if hot { 0x90ffffff } else { 0x44ffffff });
            // Crisp vector play triangle.
            let tx = w.at[0] as f32 + 72.0;
            let ty = w.at[1] as f32 + (w.at[3] as f32) * 0.5;
            c.triangle_argb(
                [(tx, ty - 7.5), (tx, ty + 7.5), (tx + 12.5, ty)],
                0xff00_0000 | INK_DARK,
            );
            c.text(
                "PLAY",
                [w.at[0] + 20, w.at[1], w.at[2] - 20, w.at[3]],
                19,
                700,
                INK_DARK,
                LINE | DT_CENTER,
            );
        } else {
            c.round_argb(w.at, 4, 0xff2b1f3f);
            c.stroke_round_argb(w.at, 4, 1.0, HAIRLINE_ARGB);
            c.text("BUSY...", w.at, 17, 700, FAINT, LINE | DT_CENTER);
        }
    }
}

fn draw(c: &Canvas, s: &State) {
    draw_waterfront(c);

    match s.tab {
        Tab::Home => draw_home(c, s),
        _ => draw_settings_stage(c, s),
    }

    draw_top_bar(c, s);
    draw_bottom_bar(c, s);

    // Subtle crisp outer border around the frameless window.
    c.stroke_round_argb([0, 0, WIDTH - 1, HEIGHT - 1], 0, 1.0, 0x38ffffff);
}

fn paint(window: HWND) {
    paint_surface(window, WIDTH, HEIGHT, |canvas| {
        with(|s| draw(canvas, s));
    });
}

fn paint_surface(window: HWND, width: i32, height: i32, draw_surface: impl FnOnce(&Canvas)) {
    let mut p = PAINTSTRUCT::default();
    // SAFETY: one off-screen painting of our window, blitted once to prevent flicker.
    unsafe {
        let dc = BeginPaint(window, &mut p);
        let (w, h) = (px(width), px(height));
        let memory = CreateCompatibleDC(dc);
        let bitmap = CreateCompatibleBitmap(dc, w, h);
        let old = SelectObject(memory, bitmap);
        let night = CreateSolidBrush(colour(NIGHT_RGB));
        FillRect(
            memory,
            &RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            },
            night,
        );
        DeleteObject(night);
        SetBkMode(memory, TRANSPARENT as i32);
        let mut graphics = null_mut();
        if GdipCreateFromHDC(memory, &mut graphics) == Ok {
            GdipSetSmoothingMode(graphics, SmoothingModeAntiAlias);
            GdipSetInterpolationMode(graphics, InterpolationModeHighQualityBicubic);
            let canvas = Canvas {
                graphics,
                dc: memory,
            };
            draw_surface(&canvas);
            GdipDeleteGraphics(graphics);
        }
        BitBlt(dc, 0, 0, w, h, memory, 0, 0, SRCCOPY);
        SelectObject(memory, old);
        DeleteObject(bitmap);
        DeleteDC(memory);
        EndPaint(window, &p);
    }
}

const PROGRESS_WIDTH: i32 = 516;
const PROGRESS_HEIGHT: i32 = 192;
const PROGRESS_CANCEL: [i32; 4] = [380, 144, 114, 34];

fn animation_time(now: Instant) -> u128 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    now.saturating_duration_since(*EPOCH.get_or_init(|| now))
        .as_millis()
}

fn draw_progress_fill(canvas: &Canvas, [x, y, width, height]: [i32; 4], p: &Progress, ms: u128) {
    let radius = height / 2;
    if p.total > 0 && p.done >= p.total {
        canvas.round_argb([x, y, width, height], radius, 0xff00_0000 | TEAL);
        return;
    }
    let (offset, filled) = if p.total == 0 {
        let filled = width / 5;
        let phase = (ms % 2200) as i32;
        let position = phase.min(2200 - phase);
        ((width - filled) * position / 1100, filled)
    } else {
        (
            0,
            (p.done as f64 * f64::from(width) / p.total as f64).round() as i32,
        )
    };
    if filled > 0 {
        canvas.gradient_h_argb(
            [x + offset, y, filled, height],
            radius.min(filled / 2),
            0xff00_0000 | ROSE_BRIGHT,
            0xff00_0000 | ORANGE,
        );
    }
}

fn paint_progress(canvas: &Canvas, p: &Progress, now: Instant, animation_ms: u128) {
    canvas.gradient_diag_argb(
        [0, 0, PROGRESS_WIDTH, PROGRESS_HEIGHT],
        0xff231736,
        0xff492344,
    );
    let title = if p.timing.is_some() {
        format!("Overnight {}/{}  ·  {}", p.step, p.steps, p.title)
    } else if p.steps > 1 {
        format!("Step {} of {}  \u{00b7}  {}", p.step, p.steps, p.title)
    } else {
        p.title.clone()
    };
    canvas.text(&title, [22, 13, 472, 28], 16, 700, INK, LINE);
    canvas.text(&p.detail_at(now), [22, 48, 472, 23], 13, 400, SUBTEXT, LINE);
    let bar = [22, 79, 472, 9];
    canvas.round_argb(bar, 4, 0x40ffffff);
    draw_progress_fill(canvas, bar, p, animation_ms);
    if let Some(timing) = &p.timing {
        canvas.text(
            &timing.line(now, p.done, p.total),
            [22, 99, 472, 39],
            13,
            400,
            SUBTEXT,
            LINE,
        );
    } else if let Some(note) = p.note {
        canvas.text(note, [22, 99, 472, 39], 13, 400, SUBTEXT, DT_WORDBREAK);
    }
    canvas.text(
        "Click Cancel or press Esc to stop",
        [22, PROGRESS_CANCEL[1], 335, 34],
        12,
        400,
        SUBTEXT,
        LINE,
    );
    canvas.round_argb(PROGRESS_CANCEL, 3, 0x30ffffff);
    canvas.text("CANCEL", PROGRESS_CANCEL, 12, 700, INK, LINE | DT_CENTER);
}

unsafe extern "system" fn progress_proc(
    window: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
) -> LRESULT {
    match message {
        WM_PAINT => {
            paint_surface(window, PROGRESS_WIDTH, PROGRESS_HEIGHT, |canvas| {
                with(|s| {
                    if let Some(progress) = &s.progress {
                        let now = Instant::now();
                        paint_progress(canvas, progress, now, animation_time(now));
                    }
                });
            });
            0
        }
        WM_ERASEBKGND => 1,
        WM_CLOSE | WM_KEYDOWN | WM_LBUTTONUP => {
            let x = i32::from(l as u16 as i16);
            let y = i32::from((l >> 16) as u16 as i16);
            let [left, top, width, height] = PROGRESS_CANCEL;
            if message == WM_CLOSE
                || (message == WM_KEYDOWN && w == usize::from(VK_ESCAPE))
                || (message == WM_LBUTTONUP
                    && (px(left)..px(left + width)).contains(&x)
                    && (px(top)..px(top + height)).contains(&y))
            {
                cancel();
            }
            0
        }
        // SAFETY: system window procedure arguments.
        _ => unsafe { DefWindowProcW(window, message, w, l) },
    }
}

fn open_progress_window(owner: HWND) -> Result<HWND> {
    let class = wide("ValhallaPreparation");
    // SAFETY: owned dialog and its window class, both on the UI thread.
    unsafe {
        let instance = GetModuleHandleW(null());
        let description = WNDCLASSW {
            lpfnWndProc: Some(progress_proc),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            ..Default::default()
        };
        anyhow::ensure!(
            RegisterClassW(&description) != 0,
            "the progress window class was refused"
        );
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
        let mut bounds = RECT {
            left: 0,
            top: 0,
            right: px(PROGRESS_WIDTH),
            bottom: px(PROGRESS_HEIGHT),
        };
        AdjustWindowRectEx(&mut bounds, style, 0, WS_EX_TOOLWINDOW);
        let mut parent = RECT::default();
        GetWindowRect(owner, &mut parent);
        let width = bounds.right - bounds.left;
        let height = bounds.bottom - bounds.top;
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.as_ptr(),
            wide("Valhalla preparation").as_ptr(),
            style,
            (parent.left + parent.right - width) / 2,
            (parent.top + parent.bottom - height) / 2,
            width,
            height,
            owner,
            null_mut(),
            instance,
            null(),
        );
        anyhow::ensure!(!window.is_null(), "the progress window could not be made");
        Result::Ok(window)
    }
}

fn again(window: HWND) {
    // SAFETY: our window.
    unsafe { InvalidateRect(window, null(), 0) };
}

fn refresh_cache(window: HWND) {
    with(|s| {
        s.cache_revision = s.cache_revision.wrapping_add(1);
        s.health = None;
        s.cache_error = None;
        if s.checking_cache {
            CACHE_INSPECTION.cancel();
        }
    });
    // SAFETY: a coalescing timer owned by our window.
    unsafe { SetTimer(window, CACHE_TIMER, 350, None) };
    again(window);
}

fn inspect_cache(window: HWND) {
    if BUSY.load(Ordering::Acquire) {
        return;
    }
    let Some((revision, choices)) = with(|s| {
        if s.checking_cache {
            return None;
        }
        CACHE_INSPECTION.reset();
        s.checking_cache = true;
        Some((s.cache_revision, s.choices.clone()))
    })
    .flatten() else {
        return;
    };
    let target = window as usize;
    std::thread::spawn(move || {
        let result = (|| -> Result<Option<CacheHealth>> {
            let mut cache = build_cache(&choices)?;
            let launch = Launch::new(&choices, cache.dir.clone())?;
            let capabilities = launch.probe_capabilities(&CACHE_INSPECTION);
            let current = with(|s| {
                if s.cache_revision != revision {
                    return false;
                }
                if let Some(previous) = &s.cache
                    && previous.dir == cache.dir
                {
                    cache.freed += previous.freed;
                }
                s.cache = Some(cache);
                s.capabilities = Some(capabilities);
                true
            })
            .unwrap_or(false);
            if current {
                // SAFETY: a repaint notification for our window.
                unsafe { PostMessageW(target as HWND, CACHE_UPDATED, 0, 0) };
            }
            if current && game_path(&choices).is_file() {
                return launch
                    .cache_health(capabilities, &CACHE_INSPECTION)
                    .map(Some);
            }
            Result::Ok(None)
        })();
        let stale = with(|s| {
            s.checking_cache = false;
            if s.cache_revision != revision {
                return true;
            }
            match result {
                Result::Ok(counts) => s.health = counts,
                Err(error) => s.cache_error = Some(format!("{error:#}")),
            }
            false
        })
        .unwrap_or(false);
        // SAFETY: the message carries no borrowed data.
        unsafe { PostMessageW(target as HWND, CACHE_UPDATED, usize::from(stale), 0) };
    });
}

fn sync_edits(window: HWND, tab: Tab) {
    // SAFETY: child EDIT controls of our window; only shown on the tab that hosts them.
    unsafe {
        let exe = GetDlgItem(window, EXE);
        let extra = GetDlgItem(window, EXTRA);
        let cache = GetDlgItem(window, EXISTING_CACHE);
        if !exe.is_null() {
            ShowWindow(exe, if tab == Tab::Tools { SW_SHOW } else { SW_HIDE });
        }
        if !cache.is_null() {
            ShowWindow(cache, if tab == Tab::Tools { SW_SHOW } else { SW_HIDE });
        }
        if !extra.is_null() {
            ShowWindow(
                extra,
                if tab == Tab::Controls {
                    SW_SHOW
                } else {
                    SW_HIDE
                },
            );
        }
    }
}

fn switch_tab(window: HWND, tab: Tab) {
    with(|s| {
        s.tab = tab;
        s.hot = None;
        s.selected = first_inspectable(tab);
    });
    sync_edits(window, tab);
    // SAFETY: our window.
    unsafe { SetFocus(window) };
    again(window);
}

fn text(window: HWND, id: i32) -> String {
    let len = unsafe { GetWindowTextLengthW(GetDlgItem(window, id)) };
    let mut buffer = vec![0u16; len as usize + 1];
    // SAFETY: a control of our window, and the buffer's length.
    let n = unsafe {
        GetWindowTextW(
            GetDlgItem(window, id),
            buffer.as_mut_ptr(),
            buffer.len() as i32,
        )
    };
    String::from_utf16_lossy(&buffer[..n.max(0) as usize])
}

fn set_text(window: HWND, id: i32, text: &str) {
    // SAFETY: a control of our window, a NUL-terminated text.
    unsafe { SetWindowTextW(GetDlgItem(window, id), wide(text).as_ptr()) };
}

pub(super) fn status(window: HWND, text: &str) {
    with(|s| s.status = text.to_owned());
    again(window);
}

pub(super) fn progress(window: HWND, p: Option<Progress>) {
    with(|s| s.progress = p);
    // SAFETY: the UI thread owns the progress window.
    unsafe { PostMessageW(window, UPDATE_PROGRESS, 0, 0) };
}

pub(super) fn say(window: HWND, text: &str) {
    // SAFETY: NUL-terminated texts.
    unsafe {
        MessageBoxW(
            window,
            wide(text).as_ptr(),
            wide("Valhalla").as_ptr(),
            MB_OK | MB_ICONWARNING,
        )
    };
}

pub(super) fn hide(window: HWND) {
    // SAFETY: our window.
    unsafe { PostMessageW(window, HIDE_MAIN, 0, 0) };
}

pub(super) fn done(window: HWND, code: u32, job: Job) {
    // SAFETY: a message to our window (gone: not delivered).
    unsafe { PostMessageW(window, DONE, code as WPARAM, job as LPARAM) };
}

pub(super) fn done_overnight(window: HWND) {
    // SAFETY: a message to our window, with the overnight status already set.
    unsafe { PostMessageW(window, DONE, 0, OVERNIGHT_DONE) };
}

/// What the window shows, with what is typed in.
fn chosen(window: HWND) -> Choices {
    let (exe, extra) = (text(window, EXE), text(window, EXTRA));
    with(|s| {
        s.choices.exe = exe.trim().trim_matches('"').to_owned();
        s.choices.extra = extra.trim().to_owned();
        s.choices.clone()
    })
    .unwrap_or_default()
}

fn show(window: HWND, c: Choices) {
    set_text(window, EXE, &c.exe);
    set_text(window, EXTRA, &c.extra);
    set_text(window, EXISTING_CACHE, c.build().map_or("", |b| &b.cache));
    with(|s| s.choices = c);
    refresh_cache(window);
}

fn pick_exe(window: HWND, name: &str) -> Option<String> {
    let mut file = vec![0u16; 32768];
    let filter = wide(&format!("{name}\0{name}\0"));
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: window,
        lpstrFilter: filter.as_ptr(),
        lpstrFile: file.as_mut_ptr(),
        nMaxFile: file.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_HIDEREADONLY | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    // SAFETY: a filled description whose buffers outlive the call.
    if unsafe { GetOpenFileNameW(&mut dialog) } == 0 {
        return None;
    }
    let n = file.iter().position(|&c| c == 0)?;
    Some(String::from_utf16_lossy(&file[..n]))
}

fn browse(window: HWND) {
    if let Some(picked) = pick_exe(window, TITLE) {
        set_text(window, EXE, &picked);
        with(|s| {
            s.choices.exe = picked;
            if s.status.starts_with("Choose the game") {
                s.status = "Ready.".to_owned();
            }
        });
        refresh_cache(window);
    }
}

fn build_menu(window: HWND, widget: &Widget) {
    let mut c = chosen(window);
    let current = with(|s| s.current.clone()).unwrap_or_default();
    let add = c.builds.len() + 1;
    let remove = add + 1;
    // SAFETY: a temporary popup menu with strings copied by AppendMenuW.
    let command = unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        for (i, build) in c.builds.iter().enumerate() {
            let name = build.name(&current).replace('&', "&&");
            let label = format!("{name}  ({})", build.exe.replace('&', "&&"));
            let flags = if same_path(&build.exe, &c.selected_build) {
                MF_CHECKED
            } else {
                0
            };
            AppendMenuW(menu, MF_STRING | flags, i + 1, wide(&label).as_ptr());
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, add, wide("Add build...").as_ptr());
        if c.build().is_some_and(|build| !build.discovered(&current)) {
            AppendMenuW(
                menu,
                MF_STRING,
                remove,
                wide("Remove selected build").as_ptr(),
            );
        }
        let mut at = POINT {
            x: px(widget.at[0]),
            y: px(widget.at[1] + widget.at[3]),
        };
        ClientToScreen(window, &mut at);
        let command = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY,
            at.x,
            at.y,
            0,
            window,
            null(),
        );
        DestroyMenu(menu);
        command as usize
    };
    if command == add {
        let Some(exe) = pick_exe(window, "valhalla.exe") else {
            return;
        };
        if !Path::new(&exe)
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("valhalla.exe"))
        {
            return say(window, "Select a valhalla.exe build.");
        }
        if !c.builds.iter().any(|b| same_path(&b.exe, &exe)) {
            c.builds.push(Build {
                exe: exe.clone(),
                cache: String::new(),
            });
        }
        c.selected_build = exe;
    } else if command == remove {
        c.builds.retain(|b| !same_path(&b.exe, &c.selected_build));
        c.selected_build = current;
    } else if let Some(build) = command.checked_sub(1).and_then(|i| c.builds.get(i)) {
        c.selected_build = build.exe.clone();
    } else {
        return;
    }
    with(|s| {
        s.cache = None;
        s.capabilities = None;
    });
    save_build_choices(window, c);
}

/// The controller's presses since the last poll ([`super::pad`]).
fn pad_presses(window: HWND) {
    thread_local!(static PAD: std::cell::RefCell<super::pad::Pad> = Default::default());
    for press in PAD.with(|p| p.borrow_mut().poll()) {
        pad_press(window, press);
    }
}

/// Rows a controller moves between on `tab`.
fn focusable(w: &Widget, tab: Tab) -> bool {
    w.scope == Scope::Tab(tab) && matches!(w.kind, Kind::Step | Kind::Switch | Kind::Button | Kind::BuildPicker)
}

/// One controller press: the d-pad moves between rows and steps values, A presses, LB/RB change tab,
/// Start plays, B cancels a running job. On Home, left/right change the build.
fn pad_press(window: HWND, press: super::pad::Press) {
    use super::pad::Press;
    match press {
        Press::PrevTab | Press::NextTab => {
            if let Some(cur) = with(|s| s.tab) {
                switch_tab(window, if press == Press::PrevTab { cur.prev() } else { cur.next() });
            }
        }
        Press::Play => {
            if !BUSY.load(Ordering::Acquire) {
                act(window, What::Play);
            }
        }
        Press::Back => {
            if with(|s| s.progress.is_some()).unwrap_or(false) {
                cancel();
                status(window, "Cancelling...");
            }
        }
        Press::Up | Press::Down => {
            with(|s| {
                let tab = s.tab;
                let rows: Vec<usize> =
                    WIDGETS.iter().enumerate().filter(|(_, w)| focusable(w, tab)).map(|(i, _)| i).collect();
                if rows.is_empty() {
                    return;
                }
                let at = s.selected.and_then(|i| rows.iter().position(|&j| j == i));
                let next = match (at, press) {
                    (None, _) => 0,
                    (Some(p), Press::Up) => p.saturating_sub(1),
                    (Some(p), _) => (p + 1).min(rows.len() - 1),
                };
                s.selected = Some(rows[next]);
                s.hot = None;
            });
            again(window);
        }
        Press::Left | Press::Right | Press::Accept => {
            let (tab, selected) = with(|s| (s.tab, s.selected)).unwrap_or((Tab::Home, None));
            let Some(i) = selected.filter(|&i| focusable(&WIDGETS[i], tab)) else {
                if tab == Tab::Home && press != Press::Accept {
                    cycle_build(window, press == Press::Left);
                }
                return;
            };
            let w = &WIDGETS[i];
            match (&w.kind, press) {
                (Kind::BuildPicker, Press::Left | Press::Right) => cycle_build(window, press == Press::Left),
                (Kind::Step, Press::Left) => pressed(window, i, w.at[0], true),
                (Kind::Step, _) | (_, Press::Accept) => pressed(window, i, w.at[0], false),
                _ => {}
            }
        }
    }
}

/// The next (or previous) build in the list becomes the selected one.
fn cycle_build(window: HWND, back: bool) {
    let mut c = chosen(window);
    let n = c.builds.len();
    if n == 0 {
        return;
    }
    let at = c.builds.iter().position(|b| same_path(&b.exe, &c.selected_build)).unwrap_or(0);
    c.selected_build = c.builds[if back { (at + n - 1) % n } else { (at + 1) % n }].exe.clone();
    with(|s| {
        s.cache = None;
        s.capabilities = None;
    });
    save_build_choices(window, c);
}

fn save_build_choices(window: HWND, c: Choices) {
    if let Err(error) = keep(&c) {
        say(window, &format!("Could not save build settings: {error:#}"));
    }
    show(window, c);
}

/// The visible widget at `(x, y)` (96-DPI logical coordinates) for `tab`.
fn under(tab: Tab, x: i32, y: i32) -> Option<usize> {
    WIDGETS.iter().position(|w| {
        (w.scope == Scope::Global || w.scope == Scope::Tab(tab))
            && (w.at[0]..w.at[0] + w.at[2]).contains(&x)
            && (w.at[1]..w.at[1] + w.at[3]).contains(&y)
    })
}

fn pressed(window: HWND, n: usize, x: i32, back: bool) {
    let w = &WIDGETS[n];
    if !with(|s| usable(w.what, s)).unwrap_or(false) {
        return;
    }
    match w.kind {
        Kind::Tab => {
            if let Some(tab) = tab_of(w.what) {
                switch_tab(window, tab);
            }
            return;
        }
        Kind::WinBtn => {
            // SAFETY: our own window.
            unsafe {
                match w.what {
                    What::Minimize => {
                        ShowWindow(window, SW_MINIMIZE);
                    }
                    What::Close => {
                        PostMessageW(window, WM_CLOSE, 0, 0);
                    }
                    _ => {}
                }
            }
            return;
        }
        Kind::BuildPicker => return build_menu(window, w),
        Kind::HomePill => {
            let missing = with(|s| !game_path(&s.choices).is_file()).unwrap_or(false);
            if missing {
                browse(window);
            } else {
                switch_tab(window, Tab::Graphics);
            }
            return;
        }
        Kind::BottomLink => {
            if with(|s| s.progress.is_some()).unwrap_or(false) {
                return;
            }
            let missing = with(|s| !game_path(&s.choices).is_file()).unwrap_or(false);
            if missing {
                browse(window);
            } else {
                switch_tab(window, Tab::Tools);
            }
            return;
        }
        Kind::Step => {
            // Clicking the left arrow (`â€¹`) steps back; clicking the right arrow (`â€º`) or value steps forward.
            let left_arrow = x >= w.at[0] + w.at[2] - 50 && x < w.at[0] + w.at[2] - 26;
            let back = back || left_arrow;
            let edited_overrides = with(|s| {
                s.selected = Some(n);
                let (all, at) = values(w.what, &s.choices.configured());
                let len = all.len().max(1);
                choose(
                    w.what,
                    if back {
                        (at + len - 1) % len
                    } else {
                        (at + 1) % len
                    },
                    &mut s.choices,
                );
                s.choices
                    .clear_overrides(&row_keys(w.what))
                    .then(|| s.choices.extra.clone())
            })
            .flatten();
            if let Some(overrides) = edited_overrides {
                set_text(window, EXTRA, &overrides);
            }
        }
        Kind::Switch => {
            let edited_overrides = with(|s| {
                s.selected = Some(n);
                match w.what {
                    What::Toggle(group) => {
                        let current = s.choices.configured().on(group);
                        s.choices.set_group(group, !current);
                        if SAFE_GROUPS.contains(&group) {
                            s.choices.safe = false;
                        }
                    }
                    What::Prepare => s.choices.prepare = !s.choices.prepare,
                    What::KeepOld => s.choices.keep_old = !s.choices.keep_old,
                    What::UsePc => s.choices.use_pc = !s.choices.use_pc,
                    _ => {}
                }
                s.choices
                    .clear_overrides(&row_keys(w.what))
                    .then(|| s.choices.extra.clone())
            })
            .flatten();
            if let Some(overrides) = edited_overrides {
                set_text(window, EXTRA, &overrides);
            }
        }
        Kind::Button => act(window, w.what),
    }
    if matches!(w.what, What::WhenFinished | What::UsePc) {
        if let Err(error) = keep(&chosen(window)) {
            say(window, &format!("The settings could not be saved: {error:#}"));
        }
    } else if matches!(w.kind, Kind::Step | Kind::Switch) {
        refresh_cache(window);
    }
    again(window);
}

fn act(window: HWND, what: What) {
    let jobs = match what {
        What::Browse => return browse(window),
        What::ApplyCache => {
            let mut c = chosen(window);
            let folder = text(window, EXISTING_CACHE);
            let folder = folder.trim().trim_matches('"');
            if !folder.is_empty() {
                let expanded = super::expand(folder);
                let path = Path::new(&expanded);
                if !path.is_absolute() || !path.is_dir() {
                    return say(
                        window,
                        "Enter an existing absolute cache folder, or leave the field empty.",
                    );
                }
                if let Err(error) = victory_core::ensure_outside_repo(path) {
                    return say(window, &format!("{error:#}"));
                }
            }
            if let Some(build) = c.build_mut() {
                build.cache = folder.to_owned();
                with(|s| s.cache = None);
                save_build_choices(window, c);
            }
            return;
        }
        What::Defaults => {
            let c = chosen(window);
            let mut defaults = Choices::default();
            defaults.exe = c.exe;
            defaults.root = c.root;
            defaults.log_dir = c.log_dir;
            defaults.keep_old = c.keep_old;
            defaults.builds = c.builds;
            defaults.selected_build = c.selected_build;
            show(window, defaults);
            return;
        }
        What::Safe => {
            let mut c = chosen(window);
            c.select_safe();
            show(window, c);
            return;
        }
        What::ToolsLogs => {
            let logs = chosen(window).logs();
            if let Err(error) = std::fs::create_dir_all(&logs) {
                say(window, &format!("Could not open the log folder: {error}"));
                return;
            }
            let path: Vec<u16> = logs.as_os_str().encode_wide().chain([0]).collect();
            // SAFETY: a window we own and a NUL-terminated directory path.
            let result = unsafe {
                ShellExecuteW(window, null(), path.as_ptr(), null(), null(), SW_SHOWNORMAL)
            } as isize;
            if result <= 32 {
                say(
                    window,
                    &format!("Could not open the log folder (shell error {result})."),
                );
            }
            return;
        }
        What::Shaders => vec![Job::Shaders],
        What::Warm => vec![Job::Warm],
        What::WarmAll => vec![Job::WarmAll],
        What::Overnight => Vec::new(),
        What::Play if with(|s| s.progress.is_some()).unwrap_or(false) => {
            cancel();
            status(window, "Cancelling...");
            return;
        }
        What::Play => vec![Job::Play],
        _ => return,
    };
    let c = chosen(window);
    if !game_path(&c).is_file() {
        return say(
            window,
            &format!("Choose the game's {TITLE} first (or put this program into its folder)."),
        );
    }
    if let Err(e) = keep(&c) {
        say(window, &format!("The settings could not be saved: {e:#}"));
    }
    if what == What::Overnight {
        overnight::start(window, c);
    } else {
        start(window, jobs, c);
    }
    // SAFETY: edit controls of our window.
    unsafe {
        for id in [EXE, EXTRA, EXISTING_CACHE] {
            EnableWindow(GetDlgItem(window, id), 0);
        }
    }
}

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let place = || {
        let dpi = DPI.load(Ordering::Relaxed) as i32;
        let [x, y] = [l & 0xffff, l >> 16 & 0xffff].map(|v| i32::from(v as u16 as i16) * 96 / dpi);
        (x, y)
    };
    match message {
        WM_PAINT => {
            paint(window);
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEMOVE => {
            let (x, y) = place();
            let now = with(|s| under(s.tab, x, y)).flatten();
            let changed = with(|s| {
                let prev = std::mem::replace(&mut s.hot, now);
                if let Some(i) = now
                    && WIDGETS[i].scope == Scope::Tab(s.tab)
                    && matches!(WIDGETS[i].kind, Kind::Step | Kind::Switch | Kind::Button)
                {
                    s.selected = Some(i);
                }
                prev != now
            })
            .unwrap_or(false);
            if changed {
                again(window);
            }
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: window,
                dwHoverTime: 0,
            };
            // SAFETY: a filled description of our window.
            unsafe { TrackMouseEvent(&mut track) };
            0
        }
        MOUSE_LEAVE => {
            with(|s| s.hot = None);
            again(window);
            0
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN => {
            let (x, y) = place();
            // SAFETY: our window.
            unsafe { SetFocus(window) };
            let hit = with(|s| under(s.tab, x, y)).flatten();
            if let Some(n) = hit {
                let back = message == WM_RBUTTONDOWN;
                if !back || WIDGETS[n].kind == Kind::Step {
                    pressed(window, n, x, back);
                }
            } else if message == WM_LBUTTONDOWN && y < TOP_H {
                // Drag the frameless launcher by any empty region of the top bar.
                // SAFETY: standard Win32 title-bar drag initiation for our window.
                unsafe {
                    ReleaseCapture();
                    SendMessageW(window, WM_NCLBUTTONDOWN, HTCAPTION as WPARAM, 0);
                }
            }
            0
        }
        WM_SETCURSOR if (l & 0xffff) as u32 == HTCLIENT => {
            if w as HWND != window {
                // SAFETY: let child EDIT controls keep their I-beam cursor.
                return unsafe { DefWindowProcW(window, message, w, l) };
            }
            let mut at = POINT::default();
            // SAFETY: pointer position in our window's client space.
            let hand = unsafe {
                GetCursorPos(&mut at);
                ScreenToClient(window, &mut at);
                let dpi = DPI.load(Ordering::Relaxed) as i32;
                let (cx, cy) = (at.x * 96 / dpi, at.y * 96 / dpi);
                with(|s| {
                    under(s.tab, cx, cy).is_some_and(|n| {
                        let w = &WIDGETS[n];
                        if w.what == What::StatusArea && s.progress.is_some() {
                            return false;
                        }
                        usable(w.what, s)
                    })
                })
                .unwrap_or(false)
            };
            // SAFETY: a standard system cursor.
            unsafe {
                SetCursor(LoadCursorW(
                    null_mut(),
                    if hand { IDC_HAND } else { IDC_ARROW },
                ))
            };
            1
        }
        WM_CTLCOLOREDIT => {
            static BRUSH: OnceLock<usize> = OnceLock::new();
            // SAFETY: the edit's own device context; a brush for the process's life.
            unsafe {
                SetTextColor(w as HDC, colour(INK));
                SetBkColor(w as HDC, colour(FIELD_RGB));
                *BRUSH.get_or_init(|| CreateSolidBrush(colour(FIELD_RGB)) as usize) as LRESULT
            }
        }
        WM_COMMAND if (w >> 16) as u32 == EN_CHANGE => {
            // Keep bottom bar status live as the user edits the game path.
            let id = (w & 0xffff) as i32;
            if id == EXE {
                let exe = text(window, EXE);
                with(|s| s.choices.exe = exe.trim().trim_matches('"').to_owned());
                refresh_cache(window);
            } else if id == EXTRA {
                let extra = text(window, EXTRA);
                with(|s| s.choices.extra = extra.trim().to_owned());
                refresh_cache(window);
            }
            0
        }
        WM_TIMER if w == CACHE_TIMER => {
            // SAFETY: our window's coalescing timer.
            unsafe { KillTimer(window, CACHE_TIMER) };
            inspect_cache(window);
            0
        }
        WM_TIMER if w == PAD_TIMER => {
            pad_presses(window);
            0
        }
        WM_TIMER if w == PROGRESS_TIMER => {
            if let Some(dialog) = with(|s| s.progress_window as HWND) {
                again(dialog);
            }
            again(window);
            0
        }
        CACHE_UPDATED => {
            if w != 0 {
                // SAFETY: retry once the preceding check has completed.
                unsafe { SetTimer(window, CACHE_TIMER, 350, None) };
            }
            again(window);
            0
        }
        WM_KEYDOWN if w == usize::from(VK_RETURN) => {
            if !BUSY.load(Ordering::Acquire) {
                act(window, What::Play);
            }
            0
        }
        WM_KEYDOWN if w == usize::from(VK_ESCAPE) => {
            if with(|s| s.progress.is_some()).unwrap_or(false) {
                cancel();
                status(window, "Cancelling...");
                return 0;
            }
            // SAFETY: a message to our window.
            unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
            0
        }
        WM_KEYDOWN if w == usize::from(b'Q') || w == usize::from(b'E') => {
            if let Some(cur) = with(|s| s.tab) {
                switch_tab(
                    window,
                    if w == usize::from(b'Q') {
                        cur.prev()
                    } else {
                        cur.next()
                    },
                );
            }
            0
        }
        UPDATE_PROGRESS => {
            if let Some((dialog, active, animated)) = with(|s| {
                (
                    s.progress_window as HWND,
                    s.progress.is_some(),
                    s.progress
                        .as_ref()
                        .is_some_and(|p| p.total == 0 || p.timing.is_some()),
                )
            }) {
                // SAFETY: both windows are owned by this thread.
                unsafe {
                    ShowWindow(dialog, if active { SW_SHOWNOACTIVATE } else { SW_HIDE });
                    if animated {
                        SetTimer(window, PROGRESS_TIMER, 50, None);
                    } else {
                        KillTimer(window, PROGRESS_TIMER);
                    }
                }
                again(dialog);
            }
            again(window);
            0
        }
        HIDE_MAIN => {
            // SAFETY: our window.
            unsafe {
                ShowWindow(window, SW_HIDE);
            }
            0
        }
        DONE => {
            let (code, play) = (w as u32, l == Job::Play as LPARAM);
            BUSY.store(false, Ordering::Release);
            // SAFETY: our window.
            unsafe {
                for id in [EXE, EXTRA, EXISTING_CACHE] {
                    EnableWindow(GetDlgItem(window, id), 1);
                }
                ShowWindow(window, SW_SHOW);
                SetForegroundWindow(window);
            }
            refresh_cache(window);
            if l == OVERNIGHT_DONE {
                return 0;
            }
            match code {
                0 => status(
                    window,
                    if play {
                        "The game exited with code 0."
                    } else {
                        "Done."
                    },
                ),
                CANCELLED_CODE => status(window, "Cancelled."),
                u32::MAX => status(window, "Not started."),
                _ => status(
                    window,
                    &format!(
                        "Ended with {code:#010X}. Check logs: launcher-output.txt and the newest play log."
                    ),
                ),
            }
            0
        }
        WM_CLOSE => {
            if BUSY.load(Ordering::Acquire) {
                let msg = if with(|s| s.progress.is_some()).unwrap_or(false) {
                    "A shader or pipeline build is running. Click CANCEL first, or wait for it to finish."
                } else {
                    "Wait until what is running has ended (or close its window)."
                };
                say(window, msg);
                return 0;
            }
            if let Err(error) = keep(&chosen(window)) {
                say(
                    window,
                    &format!("Could not save launcher settings: {error:#}"),
                );
                return 0;
            }
            // SAFETY: our window.
            unsafe { DestroyWindow(window) };
            0
        }
        WM_DESTROY => {
            CACHE_INSPECTION.cancel();
            // SAFETY: ends this thread's message loop.
            unsafe { PostQuitMessage(0) };
            0
        }
        // SAFETY: as the system called us.
        _ => unsafe { DefWindowProcW(window, message, w, l) },
    }
}

/// The editable fields (shown only on the tab that owns them).
fn edits(window: HWND) {
    for (id, [x, y, w, h], size, hint) in [
        (EXE, [54, 117, 494, 18], 14, "game_scarlett_master.exe"),
        (
            EXISTING_CACHE,
            [54, 228, 494, 18],
            13,
            "Automatic per-build cache",
        ),
        (
            EXTRA,
            [54, 474, 616, 18],
            13,
            "VICTORY_NAME=value; VICTORY_OTHER=value",
        ),
    ] {
        // SAFETY: a control in our window, with a font for the process's life.
        unsafe {
            let edit = CreateWindowExW(
                0,
                wide("EDIT").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_TABSTOP | ES_AUTOHSCROLL as u32,
                px(x),
                px(y),
                px(w),
                px(h),
                window,
                id as usize as _,
                GetModuleHandleW(null()),
                null(),
            );
            let font = CreateFontW(
                -px(size),
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                wide("Segoe UI").as_ptr(),
            );
            SendMessageW(edit, WM_SETFONT, font as usize, 1);
            SendMessageW(edit, EM_SETCUEBANNER, 1, wide(hint).as_ptr() as isize);
            EnableWindow(edit, 1);
        }
    }
}

/// Shows the launcher until it is closed.
pub(super) fn run(first: Choices, current: String) -> Result<()> {
    let mut processes = [0u32; 4];
    let mut token = 0;
    let startup = GdiplusStartupInput {
        GdiplusVersion: 1,
        ..Default::default()
    };
    // SAFETY: a buffer of that length. Started from Explorer the console is
    // ours alone, and not needed. GDI+ for the life of the process.
    unsafe {
        if GetConsoleProcessList(processes.as_mut_ptr(), processes.len() as u32) == 1 {
            FreeConsole();
        }
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
        DPI.store(GetDpiForSystem().max(96), Ordering::Relaxed);
        anyhow::ensure!(
            GdiplusStartup(&mut token, &startup, null_mut()) == Ok,
            "GDI+ could not be started"
        );
    }
    let ready = if !game_path(&first).is_file() {
        "Choose the game's executable to begin."
    } else {
        "Ready."
    };
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(State {
        choices: first.clone(),
        tab: Tab::Home,
        hot: None,
        selected: None,
        status: ready.to_owned(),
        current,
        cache: None,
        capabilities: None,
        health: None,
        cache_error: None,
        cache_revision: 0,
        checking_cache: false,
        progress_window: 0,
        progress: None,
    });
    let class = wide("ValhallaLauncher");
    // SAFETY: a window class and frameless launcher window; messages are handled on this thread.
    unsafe {
        let instance = GetModuleHandleW(null());
        let description = WNDCLASSW {
            style: CS_DBLCLKS | CS_DROPSHADOW,
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        anyhow::ensure!(
            RegisterClassW(&description) != 0,
            "the launcher's window class was refused"
        );
        let style = WS_POPUP | WS_MINIMIZEBOX | WS_SYSMENU | WS_CLIPCHILDREN;
        let (w, h) = (px(WIDTH), px(HEIGHT));
        let x = (GetSystemMetrics(SM_CXSCREEN) - w) / 2;
        let y = (GetSystemMetrics(SM_CYSCREEN) - h) / 2;
        let name = wide("Valhalla");
        let window = CreateWindowExW(
            0,
            class.as_ptr(),
            name.as_ptr(),
            style,
            x,
            y,
            w,
            h,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        anyhow::ensure!(!window.is_null(), "the launcher's window could not be made");
        // Windows 11 rounded corners + dark dusk-plum border.
        let corner_round = 2i32; // DWMWCP_ROUND
        let border = colour(0x4a2968);
        DwmSetWindowAttribute(window, 33, (&raw const corner_round).cast(), 4);
        DwmSetWindowAttribute(window, 34, (&raw const border).cast(), 4);
        let progress_window = open_progress_window(window)?;
        with(|s| s.progress_window = progress_window as usize);
        edits(window);
        sync_edits(window, Tab::Home);
        show(window, first);
        SetTimer(window, PAD_TIMER, 50, None);
        ShowWindow(window, SW_SHOW);
        let mut message = MSG::default();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            // Return and Escape in a text field go to the window; Q/E stay free for typing.
            if message.message == WM_KEYDOWN
                && message.hwnd != window
                && message.hwnd != progress_window
                && (message.wParam == usize::from(VK_RETURN)
                    || message.wParam == usize::from(VK_ESCAPE))
            {
                if message.wParam == usize::from(VK_RETURN)
                    && message.hwnd == GetDlgItem(window, EXISTING_CACHE)
                {
                    if with(|s| usable(What::ApplyCache, s)).unwrap_or(false) {
                        act(window, What::ApplyCache);
                    }
                } else {
                    SendMessageW(window, WM_KEYDOWN, message.wParam, message.lParam);
                }
                continue;
            }
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    Result::Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::cache::{CheckedCache, PipelineCounts};
    use super::*;

    #[test]
    fn nothing_lies_over_anything_else_or_outside() {
        for tab in Tab::ALL {
            let visible: Vec<(usize, &Widget)> = WIDGETS
                .iter()
                .enumerate()
                .filter(|(_, w)| w.scope == Scope::Global || w.scope == Scope::Tab(tab))
                .collect();
            for (pos, &(n, a)) in visible.iter().enumerate() {
                let [x, y, w, h] = a.at;
                assert!(
                    x >= 0 && y >= 0 && x + w <= WIDTH && y + h <= HEIGHT,
                    "{tab:?} {:?}",
                    a.what
                );
                for &(_, b) in &visible[pos + 1..] {
                    let apart = x + w <= b.at[0]
                        || b.at[0] + b.at[2] <= x
                        || y + h <= b.at[1]
                        || b.at[1] + b.at[3] <= y;
                    assert!(apart, "{tab:?}: {:?} and {:?}", a.what, b.what);
                }
                assert_eq!(
                    under(tab, x + w / 2, y + h / 2),
                    Some(n),
                    "{tab:?} {:?}",
                    a.what
                );
            }
        }
    }

    #[test]
    fn values_are_gone_through() {
        let mut c = Choices::default();
        for what in WIDGETS
            .iter()
            .filter(|w| w.kind == Kind::Step)
            .map(|w| w.what)
        {
            let all = values(what, &c).0.len();
            for at in 0..all {
                choose(what, at, &mut c);
                assert_eq!(values(what, &c).1, at, "{what:?}");
            }
        }
        // An imported value outside the presets is shown until changed.
        c.set("VICTORY_FRAME_INTERVAL_MS", "21.000");
        assert_eq!(values(What::Cap, &c).0.last().unwrap(), "21.000");
    }

    #[test]
    fn recommendations_follow_defaults_and_detect_partial_groups_and_overrides() {
        let mut choices = Choices::default();
        for widget in WIDGETS.iter().filter(|w| {
            matches!(
                w.scope,
                Scope::Tab(Tab::Performance | Tab::Fixes | Tab::Controls)
            ) && matches!(w.kind, Kind::Step | Kind::Switch)
        }) {
            assert!(
                recommendation(widget, &choices).unwrap().1,
                "{:?}",
                widget.what
            );
        }
        let widget = WIDGETS
            .iter()
            .find(|w| w.what == What::Toggle(SUBMISSIONS))
            .unwrap();
        choices.extra = "VICTORY_INDIRECT_BATCH=1".into();
        assert_eq!(
            recommendation(widget, &choices.configured()),
            Some(("On", false))
        );
        choices.select_safe();
        assert!(!choices.on(SUBMISSIONS));
        assert!(choices.extra.is_empty());
    }

    #[test]
    fn xmem_fixes_save_and_pass_the_selected_values() {
        let mut choices = Choices::default();
        assert_eq!(values(What::AmbientFilter, &choices).1, 2);
        assert_eq!(values(What::SkipBink, &choices).1, 0);
        assert!(choices.on(PHONE_AUDIO));

        choose(What::AmbientFilter, 0, &mut choices);
        choose(What::SkipBink, 2, &mut choices);
        choices.set_group(PHONE_AUDIO, false);

        let saved = Choices::from_ini(&choices.saved()).unwrap();
        assert_eq!(saved, choices);
        let env = saved.environment();
        assert_eq!(env[AMBIENT_FILTER], "0");
        assert_eq!(env[DSP_PHONE_FIX], "0");
        assert_eq!(env[SKIP_BINK], "all");
    }

    #[test]
    fn overnight_stepper_and_priority_round_trip_through_profiles() {
        let mut choices = Choices::from_ini("").unwrap();
        assert_eq!(values(What::WhenFinished, &choices).1, 0);
        assert!(is_on(What::UsePc, &choices));
        choose(What::WhenFinished, 2, &mut choices);
        choices.use_pc = false;
        let saved = Choices::from_ini(&choices.saved()).unwrap();
        assert_eq!(saved.when_finished, WhenFinished::Shutdown);
        assert!(!is_on(What::UsePc, &saved));
    }

    #[test]
    fn tabs_render_into_a_dib() {
        let mut token = 0;
        let startup = GdiplusStartupInput {
            GdiplusVersion: 1,
            ..Default::default()
        };
        // SAFETY: initialize GDI+ for headless bitmap verification.
        unsafe {
            assert_eq!(GdiplusStartup(&mut token, &startup, null_mut()), Ok);
        }
        let dump_dir = std::env::var_os("VICTORY_LAUNCHER_SHOTS").map(std::path::PathBuf::from);
        let mut sample = Choices::default();

        sample.selected_build = super::super::choices::PORT_EXE.into();
        sample.builds.push(Build {
            exe: sample.selected_build.clone(),
            cache: String::new(),
        });

        let health = Some(CacheHealth::Checked(CheckedCache {
            shaders_fresh: true,
            shaders_any: true,
            shaders_count: 15_175,
            shaders_missing: None,
            used: PipelineCounts {
                total: 2_000,
                missing: 720,
            },
            known: PipelineCounts {
                total: 8_500,
                missing: 6_900,
            },
        }));

        for tab in Tab::ALL {
            let mut choices = sample.clone();
            if tab == Tab::Fixes {
                choose(What::ThinBake, 2, &mut choices);
            }
            let state = State {
                choices,
                tab,
                hot: None,
                selected: match tab {
                    Tab::Performance => WIDGETS.iter().position(|w| w.what == What::Toggle(COPIES)),
                    Tab::Fixes => WIDGETS.iter().position(|w| w.what == What::ThinBake),
                    Tab::Controls => WIDGETS
                        .iter()
                        .position(|w| w.what == What::Toggle(FILL_VERIFY)),
                    Tab::Tools => WIDGETS.iter().position(|w| w.what == What::Overnight),
                    _ => first_inspectable(tab),
                },
                status: "Ready.".into(),
                current: r"C:\Valhalla\target\diag\valhalla.exe".into(),
                capabilities: Some(Capabilities {
                    shaders: true,
                    warm_used: true,
                    warm_all: true,
                    ..Capabilities::default()
                }),
                health,
                cache_error: None,
                cache_revision: 0,
                checking_cache: false,
                cache: Some(Cache {
                    dir: PathBuf::new(),
                    id: "0123456789abcdef".into(),
                    freed: 124_000_000,
                    prune_failures: 0,
                }),
                progress_window: 0,
                progress: None,
            };
            // SAFETY: render into a 32-bit DIB section via our exact `draw()` path.
            unsafe {
                let screen = GetDC(null_mut());
                let dc = CreateCompatibleDC(screen);
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: WIDTH,
                        biHeight: -HEIGHT,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bits: *mut c_void = null_mut();
                let dib = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
                assert!(!dib.is_null() && !bits.is_null());
                let old = SelectObject(dc, dib);
                SetBkMode(dc, TRANSPARENT as i32);
                let mut graphics = null_mut();
                assert_eq!(GdipCreateFromHDC(dc, &mut graphics), Ok);
                GdipSetSmoothingMode(graphics, SmoothingModeAntiAlias);
                GdipSetInterpolationMode(graphics, InterpolationModeHighQualityBicubic);
                let canvas = Canvas { graphics, dc };
                draw(&canvas, &state);
                GdipDeleteGraphics(graphics);
                GdiFlush();

                if let Some(dir) = &dump_dir {
                    let _ = std::fs::create_dir_all(dir);
                    let len = (WIDTH * HEIGHT * 4) as usize;
                    let raw = std::slice::from_raw_parts(bits as *const u8, len);
                    let name = format!("{tab:?}.bgra").to_ascii_lowercase();
                    let _ = std::fs::write(dir.join(name), raw);
                }

                SelectObject(dc, old);
                DeleteObject(dib);
                DeleteDC(dc);
                ReleaseDC(null_mut(), screen);
            }
        }

        // Exercise the live progress bar and Cancel button.
        for extra_state in [
            State {
                choices: sample.clone(),
                tab: Tab::Tools,
                hot: None,
                selected: first_inspectable(Tab::Tools),
                status: "Ready.".into(),
                current: r"C:\Valhalla\target\diag\valhalla.exe".into(),
                capabilities: Some(Capabilities {
                    shaders: true,
                    warm_used: true,
                    warm_all: true,
                    ..Capabilities::default()
                }),
                health,
                cache_error: None,
                cache_revision: 0,
                checking_cache: false,
                cache: Some(Cache {
                    dir: PathBuf::new(),
                    id: "0123456789abcdef".into(),
                    freed: 124_000_000,
                    prune_failures: 0,
                }),
                progress_window: 0,
                progress: None,
            },
            State {
                choices: sample,
                tab: Tab::Home,
                hot: None,
                selected: None,
                status: "Warming the pipelines you have used ...".into(),
                current: r"C:\Valhalla\target\diag\valhalla.exe".into(),
                capabilities: Some(Capabilities {
                    shaders: true,
                    warm_used: true,
                    warm_all: true,
                    ..Capabilities::default()
                }),
                health,
                cache_error: None,
                cache_revision: 0,
                checking_cache: false,
                cache: Some(Cache {
                    dir: PathBuf::new(),
                    id: "0123456789abcdef".into(),
                    freed: 124_000_000,
                    prune_failures: 0,
                }),
                progress_window: 0,
                progress: Some(Progress {
                    step: 2,
                    steps: 2,
                    title: "Warming the pipelines you have used".into(),
                    done: 1_280,
                    total: 2_000,
                    detail: "1,280 / 2,000  \u{00b7}  420 cached, 860 compiled  \u{00b7}  14s"
                        .into(),
                    since: None,
                    note: None,
                    timing: None,
                }),
            },
        ] {
            // SAFETY: headless 32-bit DIB render of the extra UI states.
            unsafe {
                let screen = GetDC(null_mut());
                let dc = CreateCompatibleDC(screen);
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: WIDTH,
                        biHeight: -HEIGHT,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bits: *mut c_void = null_mut();
                let dib = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
                assert!(!dib.is_null() && !bits.is_null());
                let old = SelectObject(dc, dib);
                SetBkMode(dc, TRANSPARENT as i32);
                let mut graphics = null_mut();
                assert_eq!(GdipCreateFromHDC(dc, &mut graphics), Ok);
                GdipSetSmoothingMode(graphics, SmoothingModeAntiAlias);
                GdipSetInterpolationMode(graphics, InterpolationModeHighQualityBicubic);
                let canvas = Canvas { graphics, dc };
                draw(&canvas, &extra_state);
                GdipDeleteGraphics(graphics);
                GdiFlush();
                SelectObject(dc, old);
                DeleteObject(dib);
                DeleteDC(dc);
                ReleaseDC(null_mut(), screen);
            }
        }

        let mut fallback = Progress::pending(
            Job::WarmAll.name(),
            "Pipeline results are being recorded",
            Job::WarmAll.note(),
        );
        let now = Instant::now();
        fallback.since = Some(now - std::time::Duration::from_secs(42));
        // SAFETY: GDI+ is initialized above, and the DIB is selected until
        // both frames have been painted and copied.
        unsafe {
            let screen = GetDC(null_mut());
            let dc = CreateCompatibleDC(screen);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: PROGRESS_WIDTH,
                    biHeight: -PROGRESS_HEIGHT,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = null_mut();
            let dib = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            assert!(!dib.is_null() && !bits.is_null());
            let old = SelectObject(dc, dib);
            SetBkMode(dc, TRANSPARENT as i32);
            let len = (PROGRESS_WIDTH * PROGRESS_HEIGHT * 4) as usize;
            let render = |progress, frame| {
                let mut graphics = null_mut();
                assert_eq!(GdipCreateFromHDC(dc, &mut graphics), Ok);
                GdipSetSmoothingMode(graphics, SmoothingModeAntiAlias);
                paint_progress(&Canvas { graphics, dc }, progress, now, frame);
                GdipDeleteGraphics(graphics);
                GdiFlush();
                std::slice::from_raw_parts(bits.cast::<u8>(), len).to_vec()
            };
            let first = render(&fallback, 300);
            let second = render(&fallback, 780);
            let bar_pixel = ((82 * PROGRESS_WIDTH + 140) * 4) as usize;
            assert_ne!(
                first[bar_pixel..bar_pixel + 3],
                second[bar_pixel..bar_pixel + 3]
            );
            if let Some(dir) = &dump_dir {
                std::fs::write(dir.join("progress-fallback.bgra"), first).unwrap();
                std::fs::write(dir.join("progress-fallback-later.bgra"), second).unwrap();
                let mut overnight = Progress::pending(
                    Job::WarmAll.name(),
                    "12,400 / 80,000 attempted  ·  12,389 ready",
                    None,
                );
                overnight.step = 3;
                overnight.steps = 3;
                overnight.done = 12_400;
                overnight.total = 80_000;
                overnight.since = None;
                overnight.timing = Some(overnight::Timing {
                    began: now - std::time::Duration::from_secs(1_041),
                    attempt: now - std::time::Duration::from_secs(930),
                    units: "pipelines",
                });
                std::fs::write(
                    dir.join("progress-overnight.bgra"),
                    render(&overnight, 300),
                )
                .unwrap();
            }
            SelectObject(dc, old);
            DeleteObject(dib);
            DeleteDC(dc);
            ReleaseDC(null_mut(), screen);
            GdiplusShutdown(token);
        }
    }
}
