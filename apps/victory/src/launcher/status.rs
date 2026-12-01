//! Read-only cache inspection in a separate runtime so its shader settings,
//! translator and driver fingerprint match the executable that will play.
use std::collections::HashSet;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use victory_hle::{known_pipelines as known, modules::d3d12x as shaders};

use super::cache::PipelineCounts;
use crate::shader::{MAX_FILE, scan::FileScan, sources};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Counts {
    pub(super) translated: usize,
    pub(super) shaders: usize,
    pub(super) warmed: usize,
    pub(super) used: usize,
    pub(super) warm_missing: usize,
    pub(super) approx: bool,
    pub(super) known: Option<PipelineCounts>,
}

impl Counts {
    pub(super) fn line(self) -> String {
        let mut line = format!(
            "CACHE_STATUS {} {} {} {} {} {}",
            self.translated,
            self.shaders,
            self.warmed,
            self.used,
            self.warm_missing,
            u8::from(self.approx)
        );
        if let Some(known) = self.known {
            use std::fmt::Write;
            let _ = write!(line, " {} {}", known.total, known.missing);
        }
        line
    }

    pub(super) fn parse(line: &str) -> Option<Self> {
        let mut fields = line.strip_prefix("CACHE_STATUS ")?.split_whitespace();
        Some(Self {
            translated: fields.next()?.parse().ok()?,
            shaders: fields.next()?.parse().ok()?,
            warmed: fields.next()?.parse().ok()?,
            used: fields.next()?.parse().ok()?,
            warm_missing: fields.next()?.parse().ok()?,
            approx: fields.next()? == "1",
            known: fields
                .next()
                .zip(fields.next())
                .and_then(|(total, missing)| {
                    let counts = PipelineCounts {
                        total: total.parse().ok()?,
                        missing: missing.parse().ok()?,
                    };
                    (counts.missing <= counts.total).then_some(counts)
                }),
        })
    }
}

/// Hash file names, sizes and modification times without reading archive data.
fn archive_id(root: &Path) -> Result<(String, bool)> {
    let mut hash = blake3::Hasher::new();
    hash.update(root.as_os_str().as_encoded_bytes());
    let mut limited = false;
    for entry in walkdir::WalkDir::new(root).sort_by_file_name() {
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }
        let meta = entry.metadata()?;
        if meta.len() > MAX_FILE {
            limited = true;
            continue;
        }
        let time = meta
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        hash.update(entry.path().as_os_str().as_encoded_bytes());
        hash.update(&[0]);
        hash.update(&meta.len().to_le_bytes());
        hash.update(&time.to_le_bytes());
    }
    Ok((hash.finalize().to_hex().to_string(), limited))
}

fn shader_counts(game: &Path, cache: &Path) -> Result<(usize, usize, bool)> {
    let (archives, mut limited) = archive_id(game)?;
    let signature = format!("v1 {archives} {}", shaders::inventory_key());
    let manifest = cache.join(".launcher-archives");
    let old = fs::read_to_string(&manifest).unwrap_or_default();
    let keys = if let Some((_, keys)) = old.split_once('\n').filter(|(h, _)| *h == signature) {
        keys.lines().map(str::to_owned).collect::<Vec<_>>()
    } else {
        let mut seen = HashSet::new();
        let mut keys = Vec::new();
        let mut scan = FileScan::new(MAX_FILE, false);
        for (_, data) in scan.files(game) {
            for bytes in sources(&data).iter().filter_map(|source| source.bytes()) {
                if seen.insert(blake3::hash(&bytes)) {
                    keys.push(shaders::entry_key(&bytes));
                }
            }
        }
        if scan.had_errors() {
            limited = true;
        } else {
            write_snapshot(&manifest, &format!("{signature}\n{}", keys.join("\n")))?;
        }
        keys
    };
    Ok((
        shaders::count_entries(&cache.join("shaders"), &keys),
        keys.len(),
        limited,
    ))
}

fn write_snapshot(path: &Path, text: &str) -> Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&tmp, text)?;
    fs::rename(&tmp, path).with_context(|| format!("saving {}", path.display()))
}

fn pipeline_counts(
    dir: &Path,
    fingerprint: &str,
    durable: bool,
    checkpoint: bool,
) -> (usize, usize, usize, PipelineCounts) {
    let book: HashSet<_> = known::keys(dir).into_iter().collect();
    let used = known::used_keys(dir);
    let records = fs::read_to_string(dir.join("warm-done.txt")).unwrap_or_default();
    let history = crate::warm::made_history(&records, fingerprint);
    let bad = fs::read_to_string(dir.join("warm-bad.txt")).unwrap_or_default();
    let bad: HashSet<_> = bad
        .lines()
        .filter_map(|line| line.split(' ').next())
        .collect();
    let is_warm =
        |key: &str| (!durable || checkpoint) && matches!(history.get(key), Some((true, _)));
    let warmed = used.iter().filter(|key| is_warm(key.as_str())).count();
    let needs_warm = |key: &str| !is_warm(key) && !bad.contains(key);
    let missing = used
        .iter()
        .filter(|key| book.contains(*key) && needs_warm(key))
        .count();
    let all = PipelineCounts {
        total: book.len(),
        missing: book.iter().filter(|key| needs_warm(key)).count(),
    };
    (warmed, used.len(), missing, all)
}

pub(crate) fn report_status(game: &Path, cache: &Path, approx: bool) -> Result<()> {
    anyhow::ensure!(game.is_dir(), "the game directory was not found");
    victory_core::ensure_outside_repo(cache)?;
    fs::create_dir_all(cache)?;
    // For older executables use the current runtime's key as an approximation
    // of the older translator's key under equivalent settings.
    let (translated, shaders, limited) = shader_counts(game, cache)?;
    let pipelines = cache.join("pipelines");
    let durable = known::warm_library();
    let fingerprint = crate::warm::cache_fingerprint();
    let (warmed, used, warm_missing, known) = pipeline_counts(
        &pipelines,
        &fingerprint,
        durable,
        known::warm_checkpoint_exists(&pipelines),
    );
    let counts = Counts {
        translated,
        shaders,
        warmed,
        used,
        warm_missing,
        approx: approx || limited,
        known: Some(known),
    };
    let line = counts.line();
    write_snapshot(&cache.join(".launcher-counts"), &line)?;
    println!("{line}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_counts_use_matching_shader_keys_and_warm_records() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let cache = temp.path().join("cache");
        let pipelines = cache.join("pipelines");
        fs::create_dir_all(&pipelines)?;
        let key = "a".repeat(64);
        let other = "b".repeat(64);
        let shader_dir = cache.join("shaders");
        fs::create_dir_all(shader_dir.join("aa"))?;
        fs::write(shader_dir.join("aa").join(&key[2..]), b"VSH2")?;
        assert_eq!(shaders::count_entries(&shader_dir, &[key, other]), 1);

        let a = "11".repeat(16);
        let b = "22".repeat(16);
        let mut book = Vec::new();
        for key in [0x11, 0x22, 0x33] {
            book.extend(16u32.to_le_bytes());
            book.extend([key; 16]);
        }
        fs::write(pipelines.join("known-pipelines.bin"), book)?;
        fs::write(
            pipelines.join("early-pipelines.txt"),
            format!("{a}\n{b}\n{a}\n"),
        )?;
        fs::write(
            pipelines.join("warm-done.txt"),
            format!(
                "library-fp made {a}\nlibrary-old made {b}\nlibrary-fp made {b}\nlibrary-fp refused {b}\n"
            ),
        )?;
        fs::write(pipelines.join("warm-bad.txt"), format!("{b} failed\n"))?;
        assert_eq!(
            pipeline_counts(&pipelines, "library-fp", true, true),
            (
                1,
                2,
                0,
                PipelineCounts {
                    total: 3,
                    missing: 1
                }
            )
        );
        assert_eq!(
            pipeline_counts(&pipelines, "library-fp", true, false),
            (
                0,
                2,
                1,
                PipelineCounts {
                    total: 3,
                    missing: 2
                }
            )
        );
        Ok(())
    }

    #[test]
    fn status_parser_accepts_older_builds_without_known_counts() {
        let legacy = Counts::parse("CACHE_STATUS 4 5 6 7 1 1").unwrap();
        assert!(legacy.known.is_none());
        let counts = Counts {
            known: Some(PipelineCounts {
                total: 8,
                missing: 2,
            }),
            ..legacy
        };
        assert_eq!(Counts::parse(&counts.line()), Some(counts));
    }
}
