//! Read-only inspection of cached translations.

use std::path::Path;

use victory_pipeline::{Cache, CacheKey, Converter};

use super::{SOURCE, Translate, build_for, decode};

/// Returns whether a readable entry for the current key is from this build.
pub fn find(dir: &Path, container: &[u8]) -> Option<bool> {
    let converter = Translate {
        translate: |_: &[u8]| Err("read-only shader cache probe".to_owned()),
        source: SOURCE,
        ran: Default::default(),
        made: Default::default(),
    };
    let build = build_for(container);
    let key = CacheKey::from_parts(converter.id(), converter.version(), &[&build, container]);
    read(&Cache::entry_path(dir, &key))
}

fn read(path: &Path) -> Option<bool> {
    let (_, source) = decode(&std::fs::read(path).ok()?)?;
    Some(source == SOURCE.as_bytes())
}

/// Whether any readable translation exists, including under older keys.
pub fn has_entries(dir: &Path) -> bool {
    fn entries(dir: &Path, hex_len: usize) -> impl Iterator<Item = std::fs::DirEntry> {
        std::fs::read_dir(dir).into_iter().flatten().flatten().filter(move |entry| {
            let name = entry.file_name();
            let bytes = name.as_encoded_bytes();
            bytes.len() == hex_len && bytes.iter().all(u8::is_ascii_hexdigit)
        })
    }
    entries(dir, 2).any(|bucket| {
        entries(&bucket.path(), 62).any(|entry| read(&entry.path()).is_some())
    })
}
