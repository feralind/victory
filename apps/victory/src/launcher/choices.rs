//! Valhalla's launcher profile and the SlaktarnPlay INI format.
//! Launcher framework adapted from ReTerryDavis/ReVIctory (925ac0a), GPL-3.0-or-later.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Result;

pub(super) type Env = BTreeMap<String, String>;
pub(super) type Switches = &'static [(&'static str, &'static str, &'static str)];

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
    ("VICTORY_D3D12_DRED", r"light"),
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
    ("VICTORY_NO_ECOQOS", r"1"),
    ("VICTORY_CPU_SETS", r"1"),
    ("VICTORY_FG_SENT_AHEAD", r"1"),
    ("VICTORY_CARD_STEPS_GATE", r"0"),
    (
        "VICTORY_DSTORAGE_LOG",
        r"%LOCALAPPDATA%\VIctory\push\runs\dstorage-{STAMP}.log",
    ),
    ("VICTORY_FILL_GPU_STAGE", r"0"),
    ("VICTORY_FILL_GPU_STAGE_VERIFY", r"1"),
    ("VICTORY_FILL_NARROW", r"0"),
    ("VICTORY_FILL_NARROW_VERIFY", r"0"),
    ("VICTORY_LIVE", r"1"),
    (
        "VICTORY_LOG",
        r"warn,victory_gpu=info,victory_hle::modules::fidelityfx=info",
    ),
    ("VICTORY_MARK_KEY", r"F9"),
    ("VICTORY_SPIKE_EXPLAIN", r"50"),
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
    ("VICTORY_THIN_BAKE", r"2"),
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
pub(super) const SUBMIT_SPLIT: Switches = &[("VICTORY_SUBMIT_SPLIT", "1", "0")];
pub(super) const THIN: Switches = &[("VICTORY_THIN", "1", "0"), ("VICTORY_JOIN_PARTS", "8", "")];
pub(super) const SUBMISSIONS: Switches = &[
    ("VICTORY_RELAY", "2", "0"),
    ("VICTORY_WIDE_BACK", "1", "0"),
    ("VICTORY_INDIRECT_WINDOW", "1", "0"),
    ("VICTORY_INDIRECT_BATCH", "2", "0"),
    ("VICTORY_DESC_SYNC_AT_SUBMIT", "1", "0"),
    ("VICTORY_CARD_AWAKE", "1", "0"),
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
    ("VICTORY_TEXTURE_NO_WAIT", "1", "0"),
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
    ("VICTORY_TEXTURE_ROOM_PERCENT", "94", ""),
];
pub(super) const PIPELINES: Switches = &[
    ("VICTORY_PIPELINE_WAIT_MS", "30", ""),
    ("VICTORY_PIPELINE_BOOK", "1", "0"),
    ("VICTORY_WARM_LIBRARY", "1", "0"),
];

pub(super) const SAFE_GROUPS: &[Switches] = &[
    CPU_SETS,
    NO_ECOQOS,
    TITLE_PRIORITIES,
    FG_SENT_AHEAD,
    SUBMIT_SPLIT,
    THIN,
    SUBMISSIONS,
    COPIES,
    TEXTURES,
    DESCRIPTORS,
];
pub(super) const SAFE_EXTRA: Switches = &[
    ("VICTORY_FILL_GPU_STAGE", "1", "0"),
    ("VICTORY_FILL_NARROW", "1", "0"),
    ("VICTORY_CARD_STEPS_GATE", "1", "0"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Choices {
    pub(super) exe: String,
    pub(super) extra: String,
    pub(super) console: String,
    pub(super) log_dir: String,
    pub(super) root: String,
    pub(super) keep_old: bool,
    pub(super) prepare: bool,
    pub(super) safe: bool,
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
            safe: false,
            env: DEFAULTS
                .iter()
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
        c.keep_old = options.get("KEEP_OLD_CACHES").is_some_and(|v| v == "1");
        c.safe = options.get("SAFE").is_some_and(|v| v == "1");
        c.env = options.into_iter().filter(|(k, _)| is_env(k)).collect();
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
        for (key, value) in &self.env {
            use std::fmt::Write;
            let _ = writeln!(text, "{key}={value}");
        }
        text
    }

    pub(super) fn get(&self, key: &str) -> &str {
        self.env.get(key).map_or("", String::as_str)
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
    fn defaults_match_slaktarn_port_ini() {
        let fixture = include_str!("../../tests/fixtures/Slaktarn-Port.ini.txt");
        // Parse the original independently of the launcher's profile importer.
        let expected: Env = fixture
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with("VICTORY_"))
            .map(|line| {
                let (key, value) = line.split_once('=').unwrap();
                (key.trim().to_owned(), value.trim().to_owned())
            })
            .collect();
        let defaults = Choices::default();
        assert_eq!(defaults.environment(), expected);
        assert_eq!(Choices::from_ini(fixture).unwrap().environment(), expected);
        assert!(defaults.prepare);
        assert!(!defaults.keep_old);
    }

    #[test]
    fn import_keeps_omissions_and_normalizes_legacy_framegen() -> Result<()> {
        let c = Choices::from_ini(
            "\u{feff}game=game.exe\nconsole=Series-X\nvictory_fidelityfx_framegen=6\n# VICTORY_CPU_SETS=1\n",
        )?;
        assert_eq!(c.console, "series-x");
        assert_eq!(
            c.environment(),
            Env::from([("VICTORY_FIDELITYFX_FRAMEGEN".into(), "4".into())])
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
