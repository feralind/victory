//! Build-specific launcher caches and migration of warmable title inputs.

use std::collections::HashSet;
use std::fs::{self, File, Metadata};
use std::io::ErrorKind;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use victory_hle::known_pipelines as known;

const PREFIX: &str = "cache-build-";
const PRUNE_PENDING: &str = ".prune-pending";
const REPARSE_POINT: u32 = 0x400;

#[derive(Clone)]
pub(super) struct Cache {
    pub(super) dir: PathBuf,
    pub(super) id: String,
    pub(super) freed: u64,
    pub(super) prune_failures: usize,
}

impl Cache {
    pub(super) fn existing(dir: PathBuf, id: String) -> Result<Self> {
        victory_core::ensure_outside_repo(&dir)?;
        fs::create_dir_all(&dir)?;
        Ok(Self {
            dir,
            id,
            freed: 0,
            prune_failures: 0,
        })
    }

    pub(super) fn open(
        home: &Path,
        id: String,
        keep: bool,
        legacy: Option<&Path>,
        listed: &HashSet<String>,
    ) -> Result<Self> {
        anyhow::ensure!(valid_id(&id), "invalid cache build ID");
        let home = home.canonicalize()?;
        let dir = home.join(format!("{PREFIX}{id}"));
        if !plain_dir(&dir)? {
            let stage = home.join(format!("{PREFIX}{id}.initializing"));
            make_plain_dir(&stage)?;
            let pipelines = stage.join("pipelines");
            make_plain_dir(&pipelines)?;

            let mut old = old_builds(&home, &dir)?;
            // Prefer a newer recipe if more than one cache has the same key.
            old.sort_by_key(|p| std::cmp::Reverse(fs::metadata(p).and_then(|m| m.modified()).ok()));
            if let Some(legacy) = legacy
                && plain_dir(legacy)?
            {
                old.push(legacy.to_owned());
            }
            let mut sources = Vec::new();
            for source in old {
                let pipelines = source.join("pipelines");
                if plain_dir(&pipelines)? {
                    sources.push(pipelines);
                }
            }
            // The staging directory is private to this build. Check previous
            // staging files before overwriting them on a retry.
            for file in [
                "early-pipelines.txt",
                "known-pipelines.bin",
                "known-shaders.bin",
                "../.prune-pending",
            ] {
                let path = pipelines.join(file);
                if let Some(meta) = metadata(&path)? {
                    anyhow::ensure!(
                        meta.is_file() && !reparse(&meta),
                        "invalid cache file {}",
                        path.display()
                    );
                }
            }
            known::carry_used(&sources, &pipelines)
                .context("carrying over used title pipelines")?;
            if !keep {
                File::create(stage.join(PRUNE_PENDING))?;
            }
            fs::rename(&stage, &dir)?;
        }

        make_plain_dir(&dir.join("pipelines"))?;
        let mut cache = Self {
            dir,
            id,
            freed: 0,
            prune_failures: 0,
        };
        let pending = cache.dir.join(PRUNE_PENDING);
        if metadata(&pending)?.is_some() {
            if !keep {
                for path in old_builds(&home, &cache.dir)? {
                    if path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .and_then(|s| s.strip_prefix(PREFIX))
                        .is_some_and(|id| listed.contains(id))
                    {
                        continue;
                    }
                    let bytes = bytes_in(&path);
                    if plain_dir(&path).unwrap_or(false) && fs::remove_dir_all(path).is_ok() {
                        cache.freed += bytes;
                    } else {
                        cache.prune_failures += 1;
                    }
                }
            }
            if cache.prune_failures == 0 {
                fs::remove_file(pending)?;
            }
        }
        Ok(cache)
    }
}

pub(super) fn build_id(exe: &Path) -> Result<String> {
    let file = File::open(exe).with_context(|| format!("opening {}", exe.display()))?;
    let mut hasher = blake3::Hasher::new();
    hasher.update_reader(file)?;
    Ok(hasher.finalize().to_hex()[..16].into())
}

fn valid_id(id: &str) -> bool {
    id.len() == 16
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn old_builds(home: &Path, current: &Path) -> Result<Vec<PathBuf>> {
    let mut dirs = Vec::new();
    for entry in fs::read_dir(home)? {
        let entry = entry?;
        let name = entry.file_name();
        if !name
            .to_str()
            .and_then(|s| s.strip_prefix(PREFIX))
            .is_some_and(valid_id)
        {
            continue;
        }
        let path = entry.path();
        if path != current && plain_dir(&path)? {
            dirs.push(path);
        }
    }
    Ok(dirs)
}

fn metadata(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

fn reparse(meta: &Metadata) -> bool {
    meta.file_attributes() & REPARSE_POINT != 0
}

fn plain_dir(path: &Path) -> Result<bool> {
    Ok(metadata(path)?.is_some_and(|m| m.is_dir() && !reparse(&m)))
}

fn make_plain_dir(path: &Path) -> Result<()> {
    match metadata(path)? {
        Some(m) => anyhow::ensure!(
            m.is_dir() && !reparse(&m),
            "invalid cache folder {}",
            path.display()
        ),
        None => fs::create_dir(path)?,
    }
    Ok(())
}

fn bytes_in(path: &Path) -> u64 {
    walkdir::WalkDir::new(path)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| entry.metadata().is_ok_and(|m| !reparse(&m)))
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .filter_map(|entry| entry.metadata().ok().map(|m| m.len()))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "0123456789abcdef";
    const NEW: &str = "fedcba9876543210";
    const USED: &str = "11111111111111111111111111111111";

    #[test]
    fn build_id_hashes_the_file_contents() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let exe = temp.path().join("valhalla.exe");
        fs::write(&exe, b"abc")?;
        assert_eq!(build_id(&exe)?, "6437b3ac38465133");
        fs::write(&exe, b"")?;
        assert_eq!(build_id(&exe)?, "af1349b9f5f9a1a6");
        Ok(())
    }

    fn add_record(book: &mut Vec<u8>, key: u8, hash: u8) {
        let mut record = vec![key; 16];
        record.extend([1, 2]);
        record.extend([hash; 32]);
        record.push(0);
        book.extend((record.len() as u32).to_le_bytes());
        book.extend(record);
    }

    fn add_shader(book: &mut Vec<u8>, hash: u8) {
        book.push(2);
        book.extend([hash; 32]);
        book.extend(1u32.to_le_bytes());
        book.push(hash);
    }

    #[test]
    fn rotation_keeps_only_used_inputs_and_prunes_only_build_caches() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path();
        let old = home.join(format!("{PREFIX}{OLD}"));
        let handwritten = home.join("cache-slaktarn");
        let similar = home.join("cache-build-my-bench");
        for path in [&old, &handwritten, &similar] {
            fs::create_dir_all(path.join("pipelines"))?;
        }
        let pipelines = old.join("pipelines");
        fs::write(pipelines.join("early-pipelines.txt"), format!("{USED}\n"))?;
        let mut book = Vec::new();
        add_record(&mut book, 0x11, 0xab);
        let used_book = book.clone();
        add_record(&mut book, 0x22, 0xcd);
        fs::write(pipelines.join("known-pipelines.bin"), &book)?;
        let mut shaders = Vec::new();
        add_shader(&mut shaders, 0xcd);
        add_shader(&mut shaders, 0xab);
        fs::write(pipelines.join("known-shaders.bin"), &shaders)?;
        fs::write(pipelines.join("host-library.bin"), b"abc")?;
        fs::write(pipelines.join("warm-done.txt"), b"abc")?;
        fs::create_dir(old.join("shaders"))?;
        fs::write(old.join("shaders/foo.dxil"), b"abc")?;
        let old_bytes = bytes_in(&old);

        let cache = Cache::open(home, NEW.into(), false, None, &HashSet::new())?;
        assert_eq!(cache.freed, old_bytes);
        assert_eq!(cache.prune_failures, 0);
        assert!(!old.exists());
        assert!(handwritten.is_dir());
        assert!(similar.is_dir());
        assert!(!cache.dir.join("shaders").exists());
        let pipelines = cache.dir.join("pipelines");
        assert_eq!(
            fs::read_to_string(pipelines.join("early-pipelines.txt"))?,
            format!("{USED}\n")
        );
        assert_eq!(fs::read(pipelines.join("known-pipelines.bin"))?, used_book);
        assert_eq!(
            fs::read(pipelines.join("known-shaders.bin"))?,
            shaders[38..]
        );
        assert!(!pipelines.join("host-library.bin").exists());
        assert!(!pipelines.join("warm-done.txt").exists());
        Ok(())
    }

    #[test]
    fn pruning_protects_every_listed_build() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path();
        let mut listed = HashSet::new();
        for (i, bytes) in [b"first", b"other"].iter().enumerate() {
            let exe = home.join(format!("build-{i}.exe"));
            fs::write(&exe, bytes)?;
            let id = build_id(&exe)?;
            fs::create_dir(home.join(format!("{PREFIX}{id}")))?;
            listed.insert(id);
        }
        let stale = home.join(format!("{PREFIX}{OLD}"));
        let handwritten = home.join("cache-slaktarn");
        fs::create_dir(&stale)?;
        fs::create_dir(&handwritten)?;
        Cache::open(home, NEW.into(), false, None, &listed)?;
        for id in listed {
            assert!(home.join(format!("{PREFIX}{id}")).is_dir());
        }
        assert!(!stale.exists());
        assert!(handwritten.is_dir());
        Ok(())
    }

    #[test]
    fn rotation_respects_keep_and_skips_an_existing_build() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path();
        let old = home.join(format!("{PREFIX}{OLD}"));
        fs::create_dir(&old)?;
        let legacy = home.join("cache-slaktarn");
        fs::create_dir_all(legacy.join("pipelines"))?;
        fs::write(
            legacy.join("pipelines/early-pipelines.txt"),
            format!("{USED}\n"),
        )?;
        assert_eq!(
            Cache::open(home, NEW.into(), true, Some(&legacy), &HashSet::new())?.freed,
            0
        );
        let cache = Cache::open(home, NEW.into(), false, None, &HashSet::new())?;
        assert!(old.exists());
        assert!(legacy.exists());
        assert_eq!(
            fs::read_to_string(cache.dir.join("pipelines/early-pipelines.txt"))?,
            format!("{USED}\n")
        );
        Ok(())
    }
}
