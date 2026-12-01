//! Valhalla's launcher profile and the SlaktarnPlay INI format.
//! Launcher framework adapted from ReTerryDavis/ReVIctory (925ac0a), GPL-3.0-or-later.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Result;

pub(super) type Env = BTreeMap<String, String>;
pub(super) type Switches = &'static [(&'static str, &'static str, &'static str)];

pub(super) const AMBIENT_FILTER: &str = "VICTORY_AMBIENT_FILTER";
pub(super) const DSP_PHONE_FIX: &str = "VICTORY_DSP_PHONE_FIX";
pub(super) const SKIP_BINK: &str = "VICTORY_SKIP_BINK";
pub(super) const FILL_GPU_STAGE_VERIFY: &str = "VICTORY_FILL_GPU_STAGE_VERIFY";
pub(super) const LIGHT_LOG: &str = "warn,victory_gpu::live_diag=info";
pub(super) const DSTORAGE_LOG_PATH: &str = r"%LOCALAPPDATA%\VIctory\push\runs\dstorage-{STAMP}.log";
const FILL_VERIFY_MIGRATED: &str = "FILL_VERIFY_MIGRATED";

// Also apply these settings when a saved profile predates the xmem fixes.
const XMEM_DEFAULTS: &[(&str, &str)] = &[
    (AMBIENT_FILTER, "2"),
    (DSP_PHONE_FIX, "1"),
    (SKIP_BINK, "0"),
    // 3-run A/B 2026-11-30: 99% of list staging uploads reused, fps unchanged.
    ("VICTORY_UPLOAD_POOL", "1"),
    // Storefront glass A/B 2026-11-30: no RT-off glass blocks in 3 of 3 runs.
    ("VICTORY_AMBIENT_ALPHA", "2"),
    // Research fixes: null CBV clears its slot (Marvisak 78ed12e), exact SCC (VKtory 756afbf).
    ("VICTORY_NULL_CBV", "1"),
    ("VICTORY_SCC_EXACT", "1"),
    // fps: GPU-only write-combined output not copied back (hle-d3d12-amd 6ad8d0f).
    ("VICTORY_WC_NO_BACK", "1"),
    // Submit path 3-run A/B 2026-12-01: +1 fps, submit lane -2.8 ms.
    ("VICTORY_PORT_GUARD", "1"),
];

const DEFAULTS: &[(&str, &str)] = &[
    ("VICTORY_GAME_DIR", r"H:\GTA6\GTA6"),
    (
        "VICTORY_CACHE_DIR",
        r"%LOCALAPPDATA%\VIctory\cache-slaktarn",
    ),
    ("VICTORY_OUTPUT", r"1920x1080"),
    ("VICTORY_UPSCALER", r"7"),
    ("VICTORY_FFX_SCALE", r"0.6667"),
    (
        "VICTORY_FIDELITYFX_DIR",
        r"H:\slak-fix-fill\target\diag\fidelityfx",
    ),
    ("VICTORY_FIDELITYFX_FRAMEGEN", r"4"),
    ("VICTORY_FRAME_INTERVAL_MS", r"16.667"),
    ("VICTORY_PANEL", r"1"),
    ("VICTORY_BVH_BUILDER", r"0"),
    ("VICTORY_AMBIENT", r"0.8"),
    ("VICTORY_AMBIENT_REFLECT", r"1"),
    ("VICTORY_TEXTURE_NO_WAIT", r"1"),
    ("VICTORY_RELAY", r"2"),
    ("VICTORY_WIDE_BACK", r"1"),
    ("VICTORY_CARD_REHASH_RUNS", r"1"),
    ("VICTORY_JOIN_COPIES", r"1"),
    ("VICTORY_INDIRECT_WINDOW", r"1"),
    ("VICTORY_RELAY_COPY", r"1"),
    ("VICTORY_CARD_STEPS", r"2"),
    ("VICTORY_INDIRECT_BATCH", r"2"),
    ("VICTORY_MAP_THREADS", r"1"),
    ("VICTORY_CARD_AWAKE", r"1"),
    ("VICTORY_SHOW_AFTER", r"1"),
    ("VICTORY_D3D12_DRED", "0"),
    ("VICTORY_PORT_DESCRIPTORS", r"1"),
    ("VICTORY_PORT_CONSTANTS", r"1"),
    ("VICTORY_PORT_PRIVATE", r"1"),
    ("VICTORY_PORT_CBV", r"1"),
    ("VICTORY_PIPELINE_WAIT_MS", r"30"),
    ("VICTORY_CARD_STEPS_LEARN", r"1"),
    ("VICTORY_THIN", r"1"),
    ("VICTORY_JOIN_PARTS", r"8"),
    ("VICTORY_UPLOAD_AHEAD", r"1"),
    ("VICTORY_CARD_BUFFERS_MIN_KB", r"64"),
    ("VICTORY_PIPELINE_BOOK", r"1"),
    ("VICTORY_FULLSCREEN", r"borderless"),
    ("VICTORY_DESC_SYNC_AT_SUBMIT", r"1"),
    ("VICTORY_VRAM_BUDGET_GUARD", r"1"),
    ("VICTORY_UNALIGNED_STREAM", r"1"),
    ("VICTORY_WARM_LIBRARY", r"1"),
    ("VICTORY_FG_UI_LAYER", r"1"),
    ("VICTORY_PLACED_UAV_LATE", r"1"),
    ("VICTORY_FAST_PAGE_QUERY", r"1"),
    // 3-run A/B 2026-11-30: 99% of list staging uploads reused, fps unchanged.
    ("VICTORY_UPLOAD_POOL", r"1"),
    ("VICTORY_AMBIENT_ALPHA", r"2"),
    ("VICTORY_NULL_CBV", r"1"),
    ("VICTORY_SCC_EXACT", r"1"),
    ("VICTORY_WC_NO_BACK", r"1"),
    ("VICTORY_PORT_GUARD", r"1"),
    ("VICTORY_NO_ECOQOS", r"1"),
    ("VICTORY_CPU_SETS", r"1"),
    ("VICTORY_FG_SENT_AHEAD", r"1"),
    ("VICTORY_CARD_STEPS_GATE", r"0"),
    ("VICTORY_FILL_GPU_STAGE", r"0"),
    (FILL_GPU_STAGE_VERIFY, "0"),
    ("VICTORY_FILL_NARROW", r"0"),
    ("VICTORY_FILL_NARROW_VERIFY", r"0"),
    ("VICTORY_LIVE", "0"),
    ("VICTORY_LOG", LIGHT_LOG),
    ("VICTORY_MARK_KEY", r"F9"),
    ("VICTORY_SECTION_MB", r"16"),
    ("VICTORY_BINK_MONOTONIC_QPC", r"1"),
    ("VICTORY_SUBMIT_SPLIT", r"1"),
    ("VICTORY_UI_FIT", r"4"),
    ("VICTORY_TEX_NOTICE_GPU_SOURCE", r"1"),
    ("VICTORY_TEX_NOTICE_STREAM_COMPLETE", r"1"),
    ("VICTORY_RAW_VIEW_FIX", r"1"),
    ("VICTORY_TEXTURE_ROOM_PERCENT", r"94"),
    ("VICTORY_BVH_MISS", r"1"),
    ("VICTORY_TITLE_PRIORITIES", r"normal"),
    ("VICTORY_REFLECT_GLASS", r"off"),
    ("VICTORY_KBM", r"1"),
    ("VICTORY_RENDER_XOR", r"1"),
    ("VICTORY_UNORDERED_NOW_KB", r"1024"),
    ("VICTORY_UP_SHORE", r"1"),
    ("VICTORY_UP_TEXTURE_WRITE_BASELINE", r"1"),
    ("VICTORY_UP_TEXTURE_UNSENT", r"1"),
    ("VICTORY_UP_TEXTURE_CARD_COPIES", r"1"),
    ("VICTORY_UP_RAW_TWIN_BOUNDS", r"1"),
];

pub(super) const CPU_SETS: Switches = &[("VICTORY_CPU_SETS", "1", "0")];
pub(super) const NO_ECOQOS: Switches = &[("VICTORY_NO_ECOQOS", "1", "0")];
pub(super) const TITLE_PRIORITIES: Switches = &[("VICTORY_TITLE_PRIORITIES", "normal", "")];
pub(super) const FG_SENT_AHEAD: Switches = &[("VICTORY_FG_SENT_AHEAD", "1", "0")];
pub(super) const CARD_AWAKE: Switches = &[("VICTORY_CARD_AWAKE", "1", "0")];
pub(super) const TEXTURE_NO_WAIT: Switches = &[("VICTORY_TEXTURE_NO_WAIT", "1", "0")];
pub(super) const SUBMIT_SPLIT: Switches = &[("VICTORY_SUBMIT_SPLIT", "1", "0")];
pub(super) const THIN: Switches = &[("VICTORY_THIN", "1", "0"), ("VICTORY_JOIN_PARTS", "8", "")];
pub(super) const SUBMISSIONS: Switches = &[
    ("VICTORY_RELAY", "2", "0"),
    ("VICTORY_WIDE_BACK", "1", "0"),
    ("VICTORY_INDIRECT_WINDOW", "1", "0"),
    ("VICTORY_INDIRECT_BATCH", "2", "0"),
    ("VICTORY_DESC_SYNC_AT_SUBMIT", "1", "0"),
];
pub(super) const COPIES: Switches = &[
    ("VICTORY_JOIN_COPIES", "1", "0"),
    ("VICTORY_RELAY_COPY", "1", "0"),
    ("VICTORY_CARD_STEPS", "2", "0"),
    ("VICTORY_CARD_STEPS_LEARN", "1", "0"),
    ("VICTORY_CARD_REHASH_RUNS", "1", "0"),
    ("VICTORY_MAP_THREADS", "1", "0"),
    ("VICTORY_UPLOAD_AHEAD", "1", "0"),
    ("VICTORY_CARD_BUFFERS_MIN_KB", "64", ""),
];
pub(super) const TEXTURES: Switches = &[
    ("VICTORY_FAST_PAGE_QUERY", "1", "0"),
    ("VICTORY_TEX_NOTICE_GPU_SOURCE", "1", "0"),
    ("VICTORY_TEX_NOTICE_STREAM_COMPLETE", "1", "0"),
];
pub(super) const DESCRIPTORS: Switches = &[
    ("VICTORY_PORT_DESCRIPTORS", "1", "0"),
    ("VICTORY_PORT_CONSTANTS", "1", "0"),
    ("VICTORY_PORT_PRIVATE", "1", "0"),
    ("VICTORY_PORT_CBV", "1", "0"),
];
pub(super) const MEMORY: Switches = &[
    ("VICTORY_VRAM_BUDGET_GUARD", "1", "0"),
    ("VICTORY_SECTION_MB", "16", ""),
];
pub(super) const PIPELINES: Switches = &[
    ("VICTORY_PIPELINE_BOOK", "1", "0"),
    ("VICTORY_WARM_LIBRARY", "1", "0"),
];

pub(super) const SAFE_GROUPS: &[Switches] = &[
    CPU_SETS,
    NO_ECOQOS,
    TITLE_PRIORITIES,
    FG_SENT_AHEAD,
    CARD_AWAKE,
    SUBMIT_SPLIT,
    THIN,
    SUBMISSIONS,
    COPIES,
    TEXTURES,
    TEXTURE_NO_WAIT,
    DESCRIPTORS,
];
pub(super) const SAFE_EXTRA: Switches = &[
    ("VICTORY_FILL_GPU_STAGE", "1", "0"),
    (FILL_GPU_STAGE_VERIFY, "1", "0"),
    ("VICTORY_FILL_NARROW", "1", "0"),
    ("VICTORY_FILL_NARROW_VERIFY", "1", "0"),
    ("VICTORY_CARD_STEPS_GATE", "1", "0"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Build {
    pub(super) exe: String,
    pub(super) cache: String,
}

const OLD_EXE: &str = r"H:\slak-fix-fill\target\diag\valhalla.exe";
pub(super) const PORT_EXE: &str = r"H:\slak-port\target\diag\valhalla.exe";

pub(super) fn same_path(a: &str, b: &str) -> bool {
    a.replace('/', "\\")
        .eq_ignore_ascii_case(&b.replace('/', "\\"))
}

impl Build {
    pub(super) fn name(&self, current: &str) -> String {
        if same_path(&self.exe, current) {
            "This build".into()
        } else if same_path(&self.exe, OLD_EXE) {
            "Old build (Best)".into()
        } else if same_path(&self.exe, PORT_EXE) {
            "Port + xmem fixes".into()
        } else {
            let exe = std::path::Path::new(&self.exe);
            super::build_root(exe)
                .file_name()
                .unwrap_or(exe.as_os_str())
                .to_string_lossy()
                .into_owned()
        }
    }

    pub(super) fn is_old(&self) -> bool {
        same_path(&self.exe, OLD_EXE)
    }

    pub(super) fn discovered(&self, current: &str) -> bool {
        [current, OLD_EXE, PORT_EXE]
            .iter()
            .any(|p| same_path(&self.exe, p))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum WhenFinished {
    #[default]
    Nothing,
    Sleep,
    Shutdown,
}

impl WhenFinished {
    pub(super) const OPTIONS: &[(&str, &str)] = &[
        ("nothing", "Do nothing"),
        ("sleep", "Sleep PC"),
        ("shutdown", "Shut down PC"),
    ];

    pub(super) fn from_value(value: &str) -> Self {
        match value {
            "sleep" => Self::Sleep,
            "shutdown" => Self::Shutdown,
            _ => Self::Nothing,
        }
    }

    pub(super) fn value(self) -> &'static str {
        Self::OPTIONS[self as usize].0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Choices {
    pub(super) exe: String,
    pub(super) extra: String,
    pub(super) console: String,
    pub(super) log_dir: String,
    pub(super) root: String,
    pub(super) keep_old: bool,
    pub(super) prepare: bool,
    pub(super) when_finished: WhenFinished,
    pub(super) use_pc: bool,
    pub(super) safe: bool,
    pub(super) builds: Vec<Build>,
    pub(super) selected_build: String,
    env: Env,
}

impl Default for Choices {
    fn default() -> Self {
        Self {
            exe: r"H:\GTA6\GTA6\game_scarlett_master.exe".into(),
            extra: String::new(),
            console: "series-s".into(),
            log_dir: r"%LOCALAPPDATA%\VIctory\push\runs".into(),
            root: String::new(),
            keep_old: false,
            prepare: true,
            when_finished: WhenFinished::default(),
            use_pc: true,
            safe: false,
            builds: Vec::new(),
            selected_build: String::new(),
            env: DEFAULTS
                .iter()
                .chain(XMEM_DEFAULTS)
                .map(|&(k, v)| (k.into(), v.into()))
                .collect(),
        }
    }
}

impl Choices {
    pub(super) fn from_ini(text: &str) -> Result<Self> {
        let mut options = pairs(text.lines());
        let mut c = Self::default();
        for (key, field) in [
            ("GAME", &mut c.exe),
            ("CONSOLE", &mut c.console),
            ("LOGDIR", &mut c.log_dir),
            ("ROOT", &mut c.root),
            ("MORE", &mut c.extra),
        ] {
            if let Some(value) = options.remove(key) {
                *field = value;
            }
        }
        c.console.make_ascii_lowercase();
        anyhow::ensure!(
            matches!(c.console.as_str(), "series-x" | "series-s"),
            "CONSOLE must be series-x or series-s."
        );
        c.prepare = options.get("PREPARE").is_none_or(|v| v != "0");
        c.when_finished = WhenFinished::from_value(
            options.get("OVERNIGHT_WHEN_FINISHED").map_or("", String::as_str),
        );
        c.use_pc = options.get("OVERNIGHT_USE_PC").is_none_or(|v| v != "0");
        c.keep_old = options.get("KEEP_OLD_CACHES").is_some_and(|v| v == "1");
        c.safe = options.get("SAFE").is_some_and(|v| v == "1");
        c.selected_build = options.remove("SELECTED_BUILD").unwrap_or_default();
        for (key, exe) in &options {
            if let Some(index) = key
                .strip_prefix("BUILD_EXE_")
                .and_then(|n| n.parse::<usize>().ok())
                && !exe.is_empty()
                && !c.builds.iter().any(|b| same_path(&b.exe, exe))
            {
                c.builds.push(Build {
                    exe: exe.clone(),
                    cache: options
                        .get(&format!("BUILD_CACHE_{index:08}"))
                        .cloned()
                        .unwrap_or_default(),
                });
            }
        }
        // Older launcher profiles inherited verification=1 from the play preset.
        // It enables the staging comparison even with GPU fill staging off. Migrate
        // it once, then allow players to save an intentional debug opt-in.
        if options.get(FILL_VERIFY_MIGRATED).is_none_or(|v| v != "1") {
            if let Some(value) = options.get_mut(FILL_GPU_STAGE_VERIFY)
                && value == "1"
            {
                *value = "0".into();
            }
            c.extra = c
                .extra
                .split(';')
                .map(|entry| match entry.split_once('=') {
                    Some((key, value))
                        if key.trim().eq_ignore_ascii_case(FILL_GPU_STAGE_VERIFY)
                            && value.trim() == "1" =>
                    {
                        "VICTORY_FILL_GPU_STAGE_VERIFY=0"
                    }
                    _ => entry,
                })
                .collect::<Vec<_>>()
                .join(";");
        }
        c.env = XMEM_DEFAULTS
            .iter()
            .map(|&(key, value)| (key.to_owned(), value.to_owned()))
            .chain(options.into_iter().filter(|(key, _)| is_env(key)))
            .collect();
        normalize(&mut c.env);
        Ok(c)
    }

    pub(super) fn saved(&self) -> String {
        let mut text = format!(
            "GAME={}\nCONSOLE={}\nLOGDIR={}\nROOT={}\nPREPARE={}\nKEEP_OLD_CACHES={}\nSAFE={}\nMORE={}\n",
            self.exe,
            self.console,
            self.log_dir,
            self.root,
            u8::from(self.prepare),
            u8::from(self.keep_old),
            u8::from(self.safe),
            self.extra
        );
        use std::fmt::Write;
        let _ = writeln!(
            text,
            "OVERNIGHT_WHEN_FINISHED={}",
            self.when_finished.value()
        );
        let _ = writeln!(text, "OVERNIGHT_USE_PC={}", u8::from(self.use_pc));
        let _ = writeln!(text, "{FILL_VERIFY_MIGRATED}=1");
        let _ = writeln!(text, "SELECTED_BUILD={}", self.selected_build);
        for (i, build) in self.builds.iter().enumerate() {
            let _ = writeln!(text, "BUILD_EXE_{i:08}={}", build.exe);
            let _ = writeln!(text, "BUILD_CACHE_{i:08}={}", build.cache);
        }
        for (key, value) in &self.env {
            let _ = writeln!(text, "{key}={value}");
        }
        text
    }

    pub(super) fn discover_builds(&mut self, current: &str) {
        for (exe, cache) in [
            (current, ""),
            (OLD_EXE, r"%LOCALAPPDATA%\VIctory\cache-slaktarn"),
            // Port shares the Best cache: Play-Port.cmd always used it and its shaders match.
            (PORT_EXE, r"%LOCALAPPDATA%\VIctory\cache-slaktarn"),
        ]
        .into_iter()
        .rev()
        {
            if let Some(at) = self.builds.iter().position(|b| same_path(&b.exe, exe)) {
                let build = self.builds.remove(at);
                self.builds.insert(0, build);
            } else if std::path::Path::new(exe).is_file() {
                self.builds.insert(
                    0,
                    Build {
                        exe: exe.into(),
                        cache: cache.into(),
                    },
                );
            }
        }
        if self.build().is_none() {
            self.selected_build = current.into();
        }
    }

    pub(super) fn build(&self) -> Option<&Build> {
        self.builds
            .iter()
            .find(|b| same_path(&b.exe, &self.selected_build))
    }

    pub(super) fn build_mut(&mut self) -> Option<&mut Build> {
        self.builds
            .iter_mut()
            .find(|b| same_path(&b.exe, &self.selected_build))
    }

    pub(super) fn get(&self, key: &str) -> &str {
        self.env.get(key).map_or("", String::as_str)
    }

    pub(super) fn recommended(key: &str) -> &str {
        DEFAULTS
            .iter()
            .chain(XMEM_DEFAULTS)
            .find_map(|&(name, value)| (name == key).then_some(value))
            .unwrap_or_default()
    }

    pub(super) fn configured(&self) -> Self {
        let mut choices = self.clone();
        choices.env = self.environment();
        choices
    }

    pub(super) fn clear_overrides(&mut self, keys: &[&str]) -> bool {
        let original = &self.extra;
        let updated = original
            .split(';')
            .filter(|entry| {
                !entry.split_once('=').is_some_and(|(key, _)| {
                    keys.iter()
                        .any(|candidate| key.trim().eq_ignore_ascii_case(candidate))
                })
            })
            .collect::<Vec<_>>()
            .join(";");
        if updated == *original {
            return false;
        }
        self.extra = updated;
        true
    }

    pub(super) fn set(&mut self, key: &str, value: &str) {
        if value.is_empty() {
            self.env.remove(key);
        } else {
            self.env.insert(key.to_owned(), value.to_owned());
        }
    }

    pub(super) fn on(&self, group: Switches) -> bool {
        group.iter().any(|&(key, on, _)| self.get(key) == on)
    }

    pub(super) fn set_group(&mut self, group: Switches, enabled: bool) {
        for &(key, on, off) in group {
            self.set(key, if enabled { on } else { off });
        }
    }

    pub(super) fn select_safe(&mut self) {
        let mut overrides = extra(&self.extra);
        for group in SAFE_GROUPS.iter().copied().chain([SAFE_EXTRA]) {
            self.set_group(group, false);
            for &(key, _, _) in group {
                overrides.remove(key);
            }
        }
        self.extra = overrides
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ");
        self.safe = true;
    }

    /// Profile settings, before resolving launch-specific paths and the log stamp.
    pub(super) fn environment(&self) -> Env {
        let mut env = self.env.clone();
        env.extend(extra(&self.extra));
        normalize(&mut env);
        env
    }

    pub(super) fn logs(&self) -> PathBuf {
        PathBuf::from(expand(&self.log_dir))
    }
}

pub(super) fn is_env(key: &str) -> bool {
    key.strip_prefix("VICTORY_").is_some_and(|name| {
        !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    })
}

fn pairs<'a>(lines: impl IntoIterator<Item = &'a str>) -> Env {
    lines
        .into_iter()
        .filter_map(|line| {
            let line = line.trim().trim_start_matches('\u{feff}').trim_start();
            if line.starts_with(['#', ';']) {
                return None;
            }
            let (key, value) = line.split_once('=')?;
            Some((key.trim().to_ascii_uppercase(), value.trim().to_owned()))
        })
        .collect()
}

pub(super) fn extra(text: &str) -> Env {
    pairs(text.split(';'))
        .into_iter()
        .filter(|(k, _)| is_env(k))
        .collect()
}

fn normalize(env: &mut Env) {
    if let Some(value) = env.get_mut("VICTORY_FIDELITYFX_FRAMEGEN")
        && value == "6"
    {
        *value = "4".into();
    }
}

pub(super) fn expand(value: &str) -> String {
    // Match SlaktarnPlay: expand percent-delimited environment names and
    // leave unknown names verbatim. This also preserves the profile on disk.
    let mut result = String::new();
    let mut rest = value;
    while let Some((prefix, tail)) = rest.split_once('%') {
        result.push_str(prefix);
        let Some((key, tail)) = tail.split_once('%') else {
            result.push('%');
            result.push_str(tail);
            return result;
        };
        match std::env::var(key) {
            Ok(value) => result.push_str(&value),
            Err(_) => {
                result.push('%');
                result.push_str(key);
                result.push('%');
            }
        }
        rest = tail;
    }
    result.push_str(rest);
    result
}

pub(super) fn game_path(c: &Choices) -> PathBuf {
    let exe = PathBuf::from(expand(&c.exe));
    if exe.is_relative() && !c.root.is_empty() {
        Path::new(&expand(&c.root)).join(exe)
    } else {
        exe
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_paths_selection_and_cache_overrides_round_trip() -> Result<()> {
        let exe = r"H:\Runtime Copies\Port=custom\target\diag\valhalla.exe";
        let text = format!(
            "SELECTED_BUILD={exe}\nBUILD_EXE_00000000={exe}\n\
            BUILD_CACHE_00000000=%LOCALAPPDATA%\\VIctory\\custom cache\n\
            BUILD_EXE_00000001={OLD_EXE}\nBUILD_CACHE_00000001=\n\
            BUILD_EXE_00000002={PORT_EXE}\n"
        );
        let mut choices = Choices::from_ini(&text)?;
        choices.discover_builds(exe);
        assert_eq!(
            choices.build().unwrap().cache,
            r"%LOCALAPPDATA%\VIctory\custom cache"
        );
        assert_eq!(choices.build().unwrap().name(exe), "This build");
        let port = choices
            .builds
            .iter()
            .find(|b| same_path(&b.exe, PORT_EXE))
            .unwrap();
        assert_eq!(port.name(exe), "Port + xmem fixes");
        assert!(
            choices
                .builds
                .iter()
                .find(|b| b.is_old())
                .unwrap()
                .cache
                .is_empty()
        );
        assert_eq!(Choices::from_ini(&choices.saved())?, choices);
        Ok(())
    }

    #[test]
    fn defaults_follow_slaktarn_port_ini_with_xmem_fixes_and_light_diagnostics() {
        let fixture = include_str!("../../tests/fixtures/Slaktarn-Port.ini.txt");
        // Parse the original independently of the launcher's profile importer.
        let mut expected: Env = fixture
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with("VICTORY_"))
            .map(|line| {
                let (key, value) = line.split_once('=').unwrap();
                (key.trim().to_owned(), value.trim().to_owned())
            })
            .collect();
        expected.extend([
            ("VICTORY_AMBIENT_FILTER".into(), "2".into()),
            ("VICTORY_DSP_PHONE_FIX".into(), "1".into()),
            ("VICTORY_SKIP_BINK".into(), "0".into()),
            (FILL_GPU_STAGE_VERIFY.into(), "0".into()),
            ("VICTORY_UPLOAD_POOL".into(), "1".into()),
            ("VICTORY_AMBIENT_ALPHA".into(), "2".into()),
            ("VICTORY_NULL_CBV".into(), "1".into()),
            ("VICTORY_SCC_EXACT".into(), "1".into()),
            ("VICTORY_WC_NO_BACK".into(), "1".into()),
            ("VICTORY_PORT_GUARD".into(), "1".into()),
        ]);
        assert_eq!(Choices::from_ini(fixture).unwrap().environment(), expected);

        expected.remove("VICTORY_SPIKE_EXPLAIN");
        expected.remove("VICTORY_DSTORAGE_LOG");
        expected.extend([
            ("VICTORY_D3D12_DRED".into(), "0".into()),
            ("VICTORY_LIVE".into(), "0".into()),
            ("VICTORY_LOG".into(), LIGHT_LOG.into()),
        ]);
        let defaults = Choices::default();
        assert_eq!(defaults.environment(), expected);
        assert!(defaults.prepare);
        assert!(!defaults.keep_old);
    }

    #[test]
    fn fill_gpu_stage_verification_is_migrated_once() -> Result<()> {
        let legacy = "VICTORY_FILL_GPU_STAGE_VERIFY=1\nMORE=victory_fill_gpu_stage_verify=1; VICTORY_OUTPUT=1280x720\n";
        let mut choices = Choices::from_ini(legacy)?;
        assert_eq!(choices.get(FILL_GPU_STAGE_VERIFY), "0");
        assert_eq!(choices.environment()[FILL_GPU_STAGE_VERIFY], "0");
        assert_eq!(choices.environment()["VICTORY_OUTPUT"], "1280x720");
        assert!(choices.clear_overrides(&[FILL_GPU_STAGE_VERIFY]));
        choices.set(FILL_GPU_STAGE_VERIFY, "1");
        let saved = choices.saved();
        assert_eq!(
            Choices::from_ini(&saved)?.environment()[FILL_GPU_STAGE_VERIFY],
            "1"
        );
        Ok(())
    }

    #[test]
    fn import_keeps_omissions_and_normalizes_legacy_framegen() -> Result<()> {
        let c = Choices::from_ini(
            "\u{feff}game=game.exe\nconsole=Series-X\nvictory_fidelityfx_framegen=6\n# VICTORY_CPU_SETS=1\n",
        )?;
        assert_eq!(c.console, "series-x");
        assert_eq!(
            c.environment(),
            Env::from([
                ("VICTORY_FIDELITYFX_FRAMEGEN".into(), "4".into()),
                ("VICTORY_AMBIENT_FILTER".into(), "2".into()),
                ("VICTORY_DSP_PHONE_FIX".into(), "1".into()),
                ("VICTORY_SKIP_BINK".into(), "0".into()),
                ("VICTORY_UPLOAD_POOL".into(), "1".into()),
                ("VICTORY_AMBIENT_ALPHA".into(), "2".into()),
                ("VICTORY_NULL_CBV".into(), "1".into()),
                ("VICTORY_SCC_EXACT".into(), "1".into()),
                ("VICTORY_WC_NO_BACK".into(), "1".into()),
                ("VICTORY_PORT_GUARD".into(), "1".into()),
            ])
        );
        assert_eq!(Choices::from_ini(&c.saved())?, c);
        Ok(())
    }

    #[test]
    fn more_overrides_and_safe_disables_experimental_paths() {
        let mut c = Choices {
            extra: "victory_submit_split=1; VICTORY_UP_RAW_TWIN_BOUNDS=0; ROOT=elsewhere".into(),
            ..Choices::default()
        };
        assert_eq!(c.environment()["VICTORY_UP_RAW_TWIN_BOUNDS"], "0");
        c.select_safe();
        let env = c.environment();
        assert_eq!(env["VICTORY_SUBMIT_SPLIT"], "0");
        assert_eq!(env["VICTORY_UP_RAW_TWIN_BOUNDS"], "0");
        assert!(!env.contains_key("ROOT"));
    }
}
