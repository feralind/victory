//! XGameSave: the user's game saves, kept on the host under the title's
//! data directory, next to persistent local storage (`runtime::Title::
//! saves`), never in the cache. A provider is a folder per user and
//! service configuration, a container a folder in it.
//!
//! An update is all or nothing, as documented: each one writes a complete
//! new version of the container (`v<N>.new/`, unchanged blobs hard-linked
//! from the previous version), flushed to disk, and one directory rename
//! commits it (`v<N>`); the highest committed version that is whole (a
//! readable manifest, and every blob it names there) is the container. Only
//! if none is whole, the highest with a readable manifest is. A crash
//! leaves the old version or the new one, never a mix. Unfinished versions
//! are removed on sight, older ones only once a whole version was chosen or
//! written. Deleting a container renames it away first.
//!
//! Names are exact: a version's `manifest` holds the container's name, its
//! display name and the blob names (blob `i` is the file `i`), so case,
//! characters the host forbids, reserved device names and length never
//! reach a file name. A container's folder is its name made safe (and
//! shortened) plus a hash of the exact name, so names differing only in
//! case get different folders. Offline there is no cloud copy, so nothing
//! ever needs a sync.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::{CString, c_char, c_void};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use super::xasync::{self, AsyncBlock, E_INVALIDARG};
use super::xgameruntime::{
    Guid, HRESULT, Interface, Methods, Object, S_OK, add_ref, missing, put, text,
};
use super::{storage, xuser};
use crate::runtime;

pub const PROVIDER: Guid = Guid::new(
    0x704c_3f58,
    0xe629,
    0x4cc2,
    [0xb1, 0x97, 0x30, 0x51, 0x1b, 0x99, 0x6f, 0xe2],
);
/// As the title (2026) asks for it; every slot it calls takes
/// the public API's arguments in the same order as under the provider's
/// own id (older titles).
pub const IID_2026: Guid = Guid::new(
    0x1bff_f3af,
    0xf14a,
    0x40a3,
    [0x8e, 0x35, 0x9a, 0xda, 0x90, 0x65, 0x93, 0xf9],
);

pub static OBJECT: Object = Object::new("game save", &VTABLE);
pub const INTERFACES: &[Interface] =
    &[(PROVIDER, PROVIDER, &OBJECT), (PROVIDER, IID_2026, &OBJECT)];

// The public API's error codes.
pub const INVALID_CONTAINER_NAME: HRESULT = 0x8083_0001_u32 as i32;
pub const NO_ACCESS: HRESULT = 0x8083_0002_u32 as i32;
pub const OUT_OF_LOCAL_STORAGE: HRESULT = 0x8083_0003_u32 as i32;
pub const UPDATE_TOO_BIG: HRESULT = 0x8083_0005_u32 as i32;
pub const QUOTA_EXCEEDED: HRESULT = 0x8083_0006_u32 as i32;
pub const BUFFER_TOO_SMALL: HRESULT = 0x8083_0007_u32 as i32;
pub const BLOB_NOT_FOUND: HRESULT = 0x8083_0008_u32 as i32;

/// Per user and title, as documented.
const QUOTA: u64 = 256 << 20;
/// What one update may write in all, as documented.
const MAX_UPDATE: usize = 16 << 20;
const MANIFEST: &str = "manifest";
/// Readable part of a container's folder name, at most.
const READABLE: usize = 100;

/// Every save operation, so none sees another's half-made version.
static SAVES: Mutex<()> = Mutex::new(());

fn saves_lock() -> std::sync::MutexGuard<'static, ()> {
    SAVES.lock().unwrap_or_else(|e| e.into_inner())
}

/// `name` as a file name: letters, digits, `-` and `_` stay, every other
/// byte becomes `%XX`. The result never contains a dot.
fn file_name(name: &str) -> String {
    name.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The name behind a file name from [`file_name`]; `None` for other files.
fn decode(file: &str) -> Option<String> {
    if file.contains('.') {
        return None;
    }
    let mut out = Vec::new();
    let mut bytes = file.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let hex = [bytes.next()?, bytes.next()?];
            out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            out.push(b);
        }
    }
    String::from_utf8(out).ok()
}

/// The container's folder: its name made safe, cut short, then `~` and a
/// hash of the exact name (64-bit FNV-1a, stable across builds).
fn container_dir(root: &Path, name: &str) -> PathBuf {
    let hash = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    });
    let mut readable = file_name(name);
    readable.truncate(READABLE); // ASCII only
    root.join(format!("{readable}~{hash:016x}"))
}

/// Documented: the path part (up to the last `/`) letters, digits, `_` and
/// `/`; the file part letters, digits, `_`, `.` and `-`, not empty, not
/// ending in `.`, no `..`; 256 characters at most.
fn valid_container(name: &str) -> bool {
    let (path, file) = name.rsplit_once('/').unwrap_or(("", name));
    name.len() <= 256
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'/')
        && !file.is_empty()
        && !file.ends_with('.')
        && !file.contains("..")
        && file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// A committed version of a container.
struct Version {
    dir: PathBuf,
    /// Every blob of the manifest is there.
    whole: bool,
    /// The highest version number any entry in the container's folder
    /// carries, readable or not; the next commit goes above it.
    highest: u64,
    name: String,
    display: String,
    /// Blob names; blob `i` is the file `i`.
    blobs: Vec<String>,
}

impl Version {
    fn blob(&self, i: usize) -> PathBuf {
        self.dir.join(i.to_string())
    }

    fn sizes(&self) -> Vec<(String, u64)> {
        let size = |i| std::fs::metadata(self.blob(i)).map_or(0, |m| m.len());
        let blobs = self.blobs.iter().enumerate();
        blobs.map(|(i, n)| (n.clone(), size(i))).collect()
    }
}

/// The manifest: length-prefixed strings (u32 LE): container name, display
/// name, then each blob name.
fn manifest(name: &str, display: &str, blobs: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    for s in [name, display].into_iter().chain(blobs.iter().copied()) {
        out.extend_from_slice(&(s.len() as u32).to_le_bytes());
        out.extend_from_slice(s.as_bytes());
    }
    out
}

fn parse_manifest(bytes: &[u8]) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let (len, tail) = rest.split_first_chunk::<4>()?;
        let len = u32::from_le_bytes(*len) as usize;
        out.push(String::from_utf8(tail.get(..len)?.to_vec()).ok()?);
        rest = &tail[len..];
    }
    (out.len() >= 2).then_some(out)
}

/// The number of a version folder exactly as [`commit`] names it (`v1`,
/// `v2`, ...); `None` for anything else, such as `v01`, `v+1` or `v0`.
fn version_number(file: &str) -> Option<u64> {
    let n = file.strip_prefix('v')?.parse::<u64>().ok()?;
    (n > 0 && format!("v{n}") == file).then_some(n)
}

/// The names in version folder `dir`: container, display, blobs; `None` if
/// its manifest is missing or does not parse.
fn load(dir: &Path) -> std::io::Result<Option<(String, String, Vec<String>)>> {
    let bytes = match std::fs::read(dir.join(MANIFEST)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let Some(mut names) = parse_manifest(&bytes) else {
        return Ok(None);
    };
    let blobs = names.split_off(2);
    let [name, display] = <[String; 2]>::try_from(names).expect("two names, checked by the parser");
    Ok(Some((name, display, blobs)))
}

/// Whether a version that lacks a blob counts as damaged (the default).
/// After HexNomad23/victory-rdna4-0326 26a60bca by lgtlgt0015-code.
/// `VICTORY_SAVE_WHOLE=0` goes by the manifest alone, as before; only the
/// choice of the version, not the conversion of the old layout.
fn check_whole() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SAVE_WHOLE").is_none_or(|v| v != "0"))
}

/// Whether the blob file at `path` is there; an error if the host cannot
/// tell. Any size is fine: the manifest states none, and blobs may be empty.
fn blob_there(path: &Path) -> std::io::Result<bool> {
    #[cfg(test)]
    tests::unknown(path)?;
    match std::fs::metadata(path) {
        Ok(m) => Ok(m.is_file()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Whether all `count` blobs of the version in `dir` are there.
fn is_whole(dir: &Path, count: usize) -> std::io::Result<bool> {
    for i in 0..count {
        if check_whole() && !blob_there(&dir.join(i.to_string()))? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The container's newest whole committed version, or the newest one with a
/// readable manifest if none is whole, if any. Removes what a crash left:
/// unfinished versions, and versions older than a whole one it takes. A
/// newer folder that is damaged (a stray, a broken manifest, a missing
/// blob) is not removed, and never costs the version below it.
fn current(dir: &Path) -> std::io::Result<Option<Version>> {
    let mut committed = Vec::new();
    let mut highest = 0;
    for entry in std::fs::read_dir(dir)?.flatten() {
        let file = entry.file_name();
        let file = file.to_string_lossy();
        if file.ends_with(".new") {
            std::fs::remove_dir_all(entry.path())?;
        } else if let Some(n) = version_number(&file) {
            highest = highest.max(n);
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                committed.push(n);
            }
        }
    }
    committed.sort_unstable_by(|a, b| b.cmp(a));
    if committed.is_empty() {
        return Ok(None);
    }
    let mut damaged = None;
    for (at, &number) in committed.iter().enumerate() {
        let version = dir.join(format!("v{number}"));
        let Some((name, display, blobs)) = load(&version)? else {
            continue;
        };
        let whole = match is_whole(&version, blobs.len()) {
            Ok(whole) => whole,
            // It may be whole: never take another one over it.
            Err(e) if committed.len() > 1 => return Err(e),
            Err(_) => false,
        };
        let found = Version {
            dir: version,
            whole,
            highest,
            name,
            display,
            blobs,
        };
        if !whole {
            damaged.get_or_insert(found);
            continue;
        }
        if let Some(Version { dir: lost, .. }) = &damaged {
            tracing::warn!(lost = %lost.display(), taken = number, "game save: blobs missing, older version taken");
        }
        for old in &committed[at + 1..] {
            std::fs::remove_dir_all(dir.join(format!("v{old}")))?;
        }
        return Ok(Some(found));
    }
    if let Some(damaged) = damaged {
        tracing::warn!(dir = %damaged.dir.display(), "game save: blobs missing, no whole version");
        return Ok(Some(damaged));
    }
    // Versions exist but none reads: keep them all, and refuse.
    Err(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        "no save version has a readable manifest",
    ))
}

/// The version of container `name` in `dir`; none for a missing container
/// or another name that hashes alike.
fn current_named(dir: &Path, name: &str) -> std::io::Result<Option<Version>> {
    match current(dir) {
        Ok(v) => Ok(v.filter(|v| v.name == name)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Where a test stops the process or fails the save (test builds only).
fn step() -> std::io::Result<()> {
    #[cfg(test)]
    tests::step()?;
    Ok(())
}

/// A blob of a new version: new data, or the previous version's file.
enum Source<'a> {
    Data(&'a [u8]),
    Kept(PathBuf),
}

/// Writes version `number` of the container in `dir` and commits it. On an
/// error nothing was committed, and no other version was touched.
fn commit(
    dir: &Path,
    number: u64,
    name: &str,
    display: &str,
    blobs: &[(&str, Source<'_>)],
) -> std::io::Result<()> {
    let staged = dir.join(format!("v{number}.new"));
    if staged.exists() {
        std::fs::remove_dir_all(&staged)?;
    }
    std::fs::create_dir_all(&staged)?;
    let write = |path: PathBuf, data: &[u8]| -> std::io::Result<()> {
        let mut file = std::fs::File::create(path)?;
        step()?;
        file.write_all(data)?;
        step()?;
        file.sync_all()?;
        step()
    };
    for (i, (_, source)) in blobs.iter().enumerate() {
        let path = staged.join(i.to_string());
        match source {
            Source::Data(data) => write(path, data)?,
            // Files are never changed in place, so sharing one is safe.
            Source::Kept(from) => {
                std::fs::hard_link(from, &path).or_else(|_| write(path, &std::fs::read(from)?))?
            }
        }
        step()?;
    }
    let names: Vec<&str> = blobs.iter().map(|(n, _)| *n).collect();
    write(staged.join(MANIFEST), &manifest(name, display, &names))?;
    // Only what reads back whole may cost the version before it.
    for (i, (_, source)) in blobs.iter().enumerate() {
        let expected = match source {
            Source::Data(data) => data.len() as u64,
            Source::Kept(from) => std::fs::metadata(from)?.len(),
        };
        if std::fs::metadata(staged.join(i.to_string()))?.len() != expected {
            return Err(std::io::Error::other("a written blob has the wrong size"));
        }
    }
    step()?;
    std::fs::rename(&staged, dir.join(format!("v{number}")))
}

/// The containers under a provider's root, by exact name; containers in
/// the old one-file-per-blob layout are converted first.
fn containers(root: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let path = entry.path();
        let file = entry.file_name().to_string_lossy().into_owned();
        if !path.is_dir() {
            continue;
        }
        if file.ends_with(".gone") {
            let _ = std::fs::remove_dir_all(&path);
        } else if file.contains('~') {
            if let Ok(Some(v)) = current(&path) {
                out.push((v.name, path));
            }
        } else if let Some(name) = decode(&file) {
            match migrate(root, &name, &path) {
                Ok(dir) => out.push((name, dir)),
                Err(e) => tracing::warn!(container = name, %e, "game save: old files not converted"),
            }
        }
    }
    out.sort();
    out.dedup(); // an old layout kept next to its damaged conversion
    out
}

/// The folder of container `name` in the old layout, if it is there. By
/// exact name: the host may not tell case apart.
fn old_layout(root: &Path, name: &str) -> std::io::Result<Option<PathBuf>> {
    let entries = match std::fs::read_dir(root) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        entries => entries?,
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_name().to_str().and_then(decode).as_deref() == Some(name)
            && std::fs::metadata(entry.path())?.is_dir()
        {
            return Ok(Some(entry.path()));
        }
    }
    Ok(None)
}

/// The blobs and the display name of a container in the old layout: all of
/// them, or an error.
fn old_blobs(old: &Path) -> std::io::Result<(Vec<(String, Vec<u8>)>, String)> {
    let mut blobs = Vec::new();
    for entry in std::fs::read_dir(old)? {
        let entry = entry?;
        if let Some(blob) = entry.file_name().to_str().and_then(decode) {
            let path = entry.path();
            #[cfg(test)]
            tests::unknown(&path)?;
            // It is listed, so even "not found" is an error here.
            if std::fs::metadata(&path)?.is_file() {
                blobs.push((blob, std::fs::read(&path)?));
            }
        }
    }
    blobs.sort();
    let display = match std::fs::read(old.join(".display")) {
        Ok(text) => String::from_utf8(text).unwrap_or_default(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    Ok((blobs, display))
}

/// Moves a container of the old layout (blob files named by encoded name,
/// a `.display` file) into a committed version, then removes it. On an
/// error the old files are all kept for another try. A conversion that has
/// lost blobs since gets them back from the old files; if they lack one
/// too, both stay.
fn migrate(root: &Path, name: &str, old: &Path) -> std::io::Result<PathBuf> {
    let dir = container_dir(root, name);
    let done = match current(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        done => done?,
    };
    match &done {
        None => {
            let (blobs, display) = old_blobs(old)?;
            let sources: Vec<_> = blobs
                .iter()
                .map(|(n, d)| (n.as_str(), Source::Data(d)))
                .collect();
            commit(&dir, 1, name, &display, &sources)?;
        }
        Some(v) if v.name != name => {
            return Err(std::io::Error::other("another container's folder"));
        }
        Some(v) if !v.whole => {
            // Only the conversion itself: later saves have newer blobs.
            if v.highest != 1 {
                return Ok(dir);
            }
            let (blobs, _) = old_blobs(old)?;
            let mut sources = Vec::new();
            for (i, n) in v.blobs.iter().enumerate() {
                if blob_there(&v.blob(i))? {
                    sources.push((n.as_str(), Source::Kept(v.blob(i))));
                } else if let Some((_, data)) = blobs.iter().find(|(b, _)| b == n) {
                    sources.push((n.as_str(), Source::Data(data)));
                } else {
                    return Ok(dir);
                }
            }
            commit(&dir, 2, name, &v.display, &sources)?;
        }
        Some(_) => {} // a crash after the commit
    }
    match std::fs::remove_dir_all(old) {
        Ok(()) => tracing::info!(container = name, "game save moved to the versioned layout"),
        Err(e) => tracing::warn!(container = name, %e, "game save: old files not removed"),
    }
    Ok(dir)
}

/// Converts container `name` if it is still in the old layout; the old
/// folder if it stays.
fn convert(root: &Path, name: &str) -> std::io::Result<Option<PathBuf>> {
    let Some(old) = old_layout(root, name)? else {
        return Ok(None);
    };
    migrate(root, name, &old)?;
    Ok(old.is_dir().then_some(old))
}

/// Renames old files to a name nothing takes for a container, over nothing.
fn set_aside(old: &Path) -> std::io::Result<()> {
    let mut names = (0..).map(|n| old.with_extension(format!("kept{n}")));
    let free = names.find(|name| std::fs::symlink_metadata(name).is_err());
    std::fs::rename(old, free.expect("endless names"))
}

/// The version of container `name` to read. An error, not "missing", if it
/// is in the old layout and that does not convert.
fn readable(dir: &Path, name: &str) -> std::io::Result<Option<Version>> {
    let converted = convert(dir.parent().unwrap_or(dir), name);
    match current_named(dir, name)? {
        None => converted.map(|_| None),
        found => Ok(found),
    }
}

fn used_bytes(root: &Path) -> u64 {
    containers(root)
        .iter()
        .filter_map(|(name, dir)| current_named(dir, name).ok().flatten())
        .map(|v| v.sizes().iter().map(|(_, size)| size).sum::<u64>())
        .sum()
}

struct Provider {
    root: PathBuf,
}
struct Container {
    name: String,
    dir: PathBuf,
}
struct Update {
    name: String,
    dir: PathBuf,
    display: Option<String>,
    /// Blob writes (`Some`) and deletions (`None`), in order.
    changes: Vec<(String, Option<Vec<u8>>)>,
}

/// A handle we gave out.
fn get<'a, T>(handle: *const T) -> Option<&'a T> {
    // SAFETY: handles are boxes we created and the title has not closed.
    unsafe { handle.as_ref() }
}
fn give<T>(value: T) -> *mut T {
    Box::into_raw(Box::new(value))
}
fn take<T>(handle: *mut T) {
    if !handle.is_null() {
        // SAFETY: as in `get`; closing ends the handle.
        drop(unsafe { Box::from_raw(handle) });
    }
}

impl Provider {
    /// The provider for the only user and `config` (the service
    /// configuration id), under `saves`. An empty id names no
    /// configuration, like none: as a folder name it would be the user's
    /// folder itself, where the other configurations' folders are.
    fn open(saves: &Path, config: Option<&str>) -> Result<Provider, HRESULT> {
        let config = config.filter(|c| !c.is_empty()).unwrap_or("default");
        let root = saves
            .join(format!("{:016X}", xuser::XUID))
            .join(file_name(config));
        std::fs::create_dir_all(&root).map_err(|_| NO_ACCESS)?;
        let _saves = saves_lock();
        containers(&root); // converts old containers now
        Ok(Provider { root })
    }

    fn remaining(&self) -> u64 {
        let _saves = saves_lock();
        remaining(&self.root)
    }

    fn container(&self, name: &str) -> Container {
        Container {
            name: name.to_owned(),
            dir: container_dir(&self.root, name),
        }
    }
}

/// Quota left under a provider's root, or less if the host disk is fuller.
fn remaining(root: &Path) -> u64 {
    QUOTA
        .saturating_sub(used_bytes(root))
        .min(storage::disk_free(root))
}

/// Why an update writing `written` bytes, `replaced` of them over blobs it
/// replaces, does not fit: past the per-user quota (`used` bytes kept), or
/// past the host disk's `free` bytes, which is not the user's quota (the
/// new version is written before the old one goes, so nothing it replaces
/// counts there).
fn no_room(written: u64, replaced: u64, used: u64, free: u64) -> Option<HRESULT> {
    if written > QUOTA.saturating_sub(used) + replaced {
        Some(QUOTA_EXCEEDED)
    } else if written > free {
        Some(OUT_OF_LOCAL_STORAGE)
    } else {
        None
    }
}

fn io_error(dir: &Path, e: &std::io::Error) -> HRESULT {
    tracing::warn!(dir = %dir.display(), %e, "game save");
    if e.kind() == std::io::ErrorKind::StorageFull {
        OUT_OF_LOCAL_STORAGE
    } else {
        NO_ACCESS
    }
}

impl Update {
    /// Applies the update as one new version of the container.
    fn submit(&self) -> HRESULT {
        let _saves = saves_lock();
        let root = self.dir.parent().unwrap_or(&self.dir);
        // Saving next to old files that do not convert would hide them.
        let old = match convert(root, &self.name) {
            Ok(old) => old,
            Err(e) => return io_error(&self.dir, &e),
        };
        let current = match current(&self.dir) {
            Ok(v) => v,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return io_error(&self.dir, &e),
        };
        if current.as_ref().is_some_and(|v| v.name != self.name) {
            // Another container's name hashes alike: never mix the two.
            return NO_ACCESS;
        }
        // The blobs after the update: name → new data or the kept file.
        let mut blobs: Vec<(&str, Source<'_>)> = current
            .iter()
            .flat_map(|v| {
                // A lost blob is left out, so the rest can still be saved.
                let kept = v.blobs.iter().enumerate();
                let kept = kept.filter(|(i, _)| v.whole || !matches!(blob_there(&v.blob(*i)), Ok(false)));
                kept.map(|(i, n)| (n.as_str(), Source::Kept(v.blob(i))))
            })
            .collect();
        for (name, data) in &self.changes {
            blobs.retain(|(n, _)| n != name);
            if let Some(data) = data {
                blobs.push((name, Source::Data(data)));
            }
        }
        blobs.sort_by(|a, b| a.0.cmp(b.0));
        let written: usize = blobs
            .iter()
            .map(|(_, s)| match s {
                Source::Data(d) => d.len(),
                Source::Kept(_) => 0,
            })
            .sum();
        if written > MAX_UPDATE {
            return UPDATE_TOO_BIG;
        }
        let replaced: u64 = current.as_ref().map_or(0, |v| {
            let sizes = v.sizes();
            let changed = sizes.iter().filter(|(n, _)| self.changes.iter().any(|(c, _)| c == n));
            changed.map(|(_, size)| size).sum()
        });
        let free = storage::disk_free(root);
        if let Some(hr) = no_room(written as u64, replaced, used_bytes(root), free) {
            return hr;
        }
        let display = self.display.as_deref();
        let display = display.or(current.as_ref().map(|v| v.display.as_str()));
        let number = current.as_ref().map_or(1, |v| v.highest + 1);
        // What is left of a damaged conversion may hold the last copy of a
        // blob: set aside, under a name nothing takes for a container.
        if let (Some(old), Some(false)) = (&old, current.as_ref().map(|v| v.whole))
            && let Err(e) = set_aside(old)
        {
            return io_error(old, &e);
        }
        if let Err(e) = commit(&self.dir, number, &self.name, display.unwrap_or(""), &blobs) {
            return io_error(&self.dir, &e);
        }
        let _ = step();
        // The old version is garbage now; a crash here leaves it for later.
        if let Some(old) = &current {
            let _ = std::fs::remove_dir_all(&old.dir);
            let _ = step();
        }
        S_OK
    }
}

/// Deletes a container: renamed away (one step), then removed.
fn delete(root: &Path, name: &str) -> HRESULT {
    let _saves = saves_lock();
    let dir = container_dir(root, name);
    let old = match convert(root, name) {
        Ok(old) => old,
        Err(e) => return io_error(&dir, &e),
    };
    match current_named(&dir, name) {
        Ok(Some(_)) => {}
        Ok(None) => return S_OK,
        Err(e) => return io_error(&dir, &e),
    }
    // Old files left over would be converted again: the save would return.
    if let Some(old) = old {
        let gone = old.with_extension("gone");
        let _ = std::fs::remove_dir_all(&gone);
        if let Err(e) = std::fs::rename(&old, &gone) {
            return io_error(&old, &e);
        }
        let _ = std::fs::remove_dir_all(&gone);
    }
    let gone = dir.with_extension("gone");
    let _ = std::fs::remove_dir_all(&gone);
    let _ = step();
    if let Err(e) = std::fs::rename(&dir, &gone) {
        return io_error(&dir, &e);
    }
    let _ = step();
    let _ = std::fs::remove_dir_all(&gone);
    S_OK
}

/// Reads the named blobs (all of them for `None`) of a container.
fn read(c: &Container, names: Option<Vec<String>>) -> Result<Vec<(String, Vec<u8>)>, HRESULT> {
    let _saves = saves_lock();
    let version = readable(&c.dir, &c.name)
        .map_err(|e| io_error(&c.dir, &e))?
        .ok_or(BLOB_NOT_FOUND)?;
    let names = names.unwrap_or_else(|| version.blobs.clone());
    names
        .into_iter()
        .map(|name| {
            let i = version.blobs.iter().position(|b| *b == name).ok_or(BLOB_NOT_FOUND)?;
            let data = std::fs::read(version.blob(i)).map_err(|e| io_error(&c.dir, &e))?;
            Ok((name, data))
        })
        .collect()
}

/// One blob as the public API lays it out: name, size, data.
const BLOB: usize = 24;

/// Blobs laid out as the title reads them: the blob array, then each name
/// (NUL-terminated) and its data, with pointers `base` plus offset.
fn layout(blobs: &[(String, Vec<u8>)], base: usize) -> Vec<u8> {
    let mut out = vec![0u8; blobs.len() * BLOB];
    for (i, (name, data)) in blobs.iter().enumerate() {
        let name_at = base + out.len();
        out.extend_from_slice(name.as_bytes());
        out.push(0);
        let data_at = base + out.len();
        out.extend_from_slice(data);
        let entry = &mut out[i * BLOB..(i + 1) * BLOB];
        entry[..8].copy_from_slice(&name_at.to_le_bytes());
        entry[8..12].copy_from_slice(&(data.len() as u32).to_le_bytes());
        entry[16..].copy_from_slice(&data_at.to_le_bytes());
    }
    out
}

/// The names a title passes (`count` strings, or all blobs if null).
fn names(names: *const *const c_char, count: u32) -> Option<Vec<String>> {
    if names.is_null() {
        return None;
    }
    // SAFETY: the title passes `count` strings.
    let names = unsafe { std::slice::from_raw_parts(names, count as usize) };
    Some(names.iter().map(|&n| text(n).unwrap_or_default()).collect())
}

type This = *const Object;
type ContainerCallback = extern "system" fn(*const ContainerInfo, *mut c_void) -> bool;
type BlobCallback = extern "system" fn(*const BlobInfo, *mut c_void) -> bool;

#[repr(C)]
pub struct ContainerInfo {
    pub name: *const c_char,
    pub display_name: *const c_char,
    pub blob_count: u32,
    pub total_size: u64,
    pub last_modified: i64,
    pub needs_sync: bool,
}

#[repr(C)]
pub struct BlobInfo {
    pub name: *const c_char,
    pub size: u32,
}

/// Calls `callback` with the information of each container that passes
/// `keep` until it returns false; never under our lock (it may call us).
fn report(root: &Path, keep: impl Fn(&str) -> bool, context: *mut c_void, callback: ContainerCallback) {
    let infos: Vec<(CString, CString, u32, u64, i64)> = {
        let _saves = saves_lock();
        containers(root)
            .into_iter()
            .filter(|(name, _)| keep(name))
            .filter_map(|(name, dir)| current_named(&dir, &name).ok().flatten())
            .map(|v| {
                let modified = std::fs::metadata(v.dir.join(MANIFEST))
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs() as i64);
                let size = v.sizes().iter().map(|(_, s)| s).sum();
                let count = v.blobs.len() as u32;
                (cstring(&v.name), cstring(&v.display), count, size, modified)
            })
            .collect()
    };
    for (name, display, blob_count, total_size, last_modified) in &infos {
        let info = ContainerInfo {
            name: name.as_ptr(),
            display_name: display.as_ptr(),
            blob_count: *blob_count,
            total_size: *total_size,
            last_modified: *last_modified,
            needs_sync: false,
        };
        if !callback(&info, context) {
            break;
        }
    }
}

fn cstring(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

static INIT: u8 = 0;
static QUOTA_CALL: u8 = 0;
static DELETE: u8 = 0;
static READ: u8 = 0;
static SUBMIT: u8 = 0;

extern "system" fn initialize_async(
    _: This,
    _user: *const c_void,
    config: *const c_char,
    _sync_on_demand: bool,
    block: *mut AsyncBlock,
) -> HRESULT {
    let saves = runtime::title().saves();
    let result = if saves.parent().is_none_or(|p| p.as_os_str().is_empty()) {
        Err(NO_ACCESS)
    } else {
        Provider::open(&saves, text(config).as_deref()).map(|p| xasync::bytes(give(p)))
    };
    xasync::finished_with(block, (&raw const INIT).cast(), result)
}
extern "system" fn initialize_result(
    _: This,
    block: *mut AsyncBlock,
    out: *mut *mut Provider,
) -> HRESULT {
    xasync::result(block, (&raw const INIT).cast(), out)
}
extern "system" fn close_provider(_: This, provider: *mut Provider) {
    take(provider);
}

extern "system" fn quota_async(
    _: This,
    provider: *const Provider,
    block: *mut AsyncBlock,
) -> HRESULT {
    let result = get(provider)
        .ok_or(E_INVALIDARG)
        .map(|p| xasync::bytes(p.remaining() as i64));
    xasync::finished_with(block, (&raw const QUOTA_CALL).cast(), result)
}
extern "system" fn quota_result(_: This, block: *mut AsyncBlock, out: *mut i64) -> HRESULT {
    xasync::result(block, (&raw const QUOTA_CALL).cast(), out)
}

extern "system" fn delete_async(
    _: This,
    provider: *const Provider,
    name: *const c_char,
    block: *mut AsyncBlock,
) -> HRESULT {
    let hr = match (get(provider), text(name)) {
        (Some(p), Some(name)) if valid_container(&name) => delete(&p.root, &name),
        (Some(_), Some(_)) => INVALID_CONTAINER_NAME,
        _ => E_INVALIDARG,
    };
    xasync::finished(block, (&raw const DELETE).cast(), hr)
}
extern "system" fn delete_result(_: This, block: *mut AsyncBlock) -> HRESULT {
    let none = std::ptr::null_mut();
    xasync::XAsyncGetResult(block, (&raw const DELETE).cast(), 0, none, none.cast())
}

/// Reports the container if it exists; a missing one is no error, the
/// callback just does not run.
extern "system" fn container_info(
    _: This,
    provider: *const Provider,
    name: *const c_char,
    context: *mut c_void,
    callback: Option<ContainerCallback>,
) -> HRESULT {
    let (Some(p), Some(name), Some(callback)) = (get(provider), text(name), callback) else {
        return E_INVALIDARG;
    };
    if !valid_container(&name) {
        return INVALID_CONTAINER_NAME;
    }
    report(&p.root, |n| n == name, context, callback);
    S_OK
}

extern "system" fn enumerate_containers(
    _: This,
    provider: *const Provider,
    context: *mut c_void,
    callback: Option<ContainerCallback>,
) -> HRESULT {
    let (Some(p), Some(callback)) = (get(provider), callback) else {
        return E_INVALIDARG;
    };
    report(&p.root, |_| true, context, callback);
    S_OK
}

/// The container exists once an update to it is submitted.
extern "system" fn create_container(
    _: This,
    provider: *const Provider,
    name: *const c_char,
    out: *mut *mut Container,
) -> HRESULT {
    let (Some(p), Some(name)) = (get(provider), text(name)) else {
        return E_INVALIDARG;
    };
    if !valid_container(&name) {
        return INVALID_CONTAINER_NAME;
    }
    put(out, give(p.container(&name)))
}
extern "system" fn close_container(_: This, container: *mut Container) {
    take(container);
}

extern "system" fn enumerate_blobs(
    _: This,
    container: *const Container,
    prefix: *const c_char,
    context: *mut c_void,
    callback: Option<BlobCallback>,
) -> HRESULT {
    let (Some(c), Some(callback)) = (get(container), callback) else {
        return E_INVALIDARG;
    };
    let prefix = text(prefix).unwrap_or_default();
    let blobs = {
        let _saves = saves_lock();
        let version = readable(&c.dir, &c.name).ok().flatten();
        version.map(|v| v.sizes()).unwrap_or_default()
    };
    for (name, size) in blobs.into_iter().filter(|(n, _)| n.starts_with(&prefix)) {
        let name = cstring(&name);
        let info = BlobInfo {
            name: name.as_ptr(),
            size: size as u32,
        };
        if !callback(&info, context) {
            break;
        }
    }
    S_OK
}

extern "system" fn read_blobs(
    _: This,
    container: *const Container,
    blob_names: *const *const c_char,
    count: *mut u32,
    size: usize,
    out: *mut u8,
) -> HRESULT {
    let Some(c) = get(container) else {
        return E_INVALIDARG;
    };
    // SAFETY: the title passes its count.
    let wanted = unsafe { count.as_ref() }.copied().unwrap_or(0);
    let blobs = match read(c, names(blob_names, wanted)) {
        Ok(blobs) => blobs,
        Err(hr) => return hr,
    };
    let bytes = layout(&blobs, out as usize);
    if out.is_null() || size < bytes.len() {
        return BUFFER_TOO_SMALL;
    }
    // SAFETY: the buffer holds `size` bytes, checked above.
    unsafe { out.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len()) };
    put(count, blobs.len() as u32)
}

/// Read at once; the result holds the layout with pointers relative to the
/// title's buffer, fixed up when the title takes it.
extern "system" fn read_async(
    _: This,
    container: *const Container,
    blob_names: *const *const c_char,
    count: u32,
    block: *mut AsyncBlock,
) -> HRESULT {
    let result = match get(container) {
        Some(c) => read(c, names(blob_names, count)).map(|blobs| layout(&blobs, 0)),
        None => Err(E_INVALIDARG),
    };
    xasync::finished_with(block, (&raw const READ).cast(), result)
}
extern "system" fn read_result(
    _: This,
    block: *mut AsyncBlock,
    size: usize,
    out: *mut u8,
    count: *mut u32,
) -> HRESULT {
    let mut used = 0;
    let hr = xasync::XAsyncGetResult(block, (&raw const READ).cast(), size, out.cast(), &mut used);
    // The documented error for a small buffer; the result stays for a
    // retry with a larger one.
    if hr == xasync::E_NOT_SUFFICIENT_BUFFER {
        return BUFFER_TOO_SMALL;
    }
    if hr < 0 {
        return hr;
    }
    // The first name follows the blob array, so its offset gives the count.
    let blobs = if used == 0 {
        0
    } else {
        // SAFETY: the result holds at least one blob entry.
        unsafe { out.cast::<usize>().read_unaligned() / BLOB }
    };
    for i in 0..blobs {
        for field in [0, 16] {
            // SAFETY: within the blob array just written.
            unsafe {
                let p = out.add(i * BLOB + field).cast::<usize>();
                p.write_unaligned(p.read_unaligned() + out as usize);
            }
        }
    }
    put(count, blobs as u32)
}

extern "system" fn create_update(
    _: This,
    container: *const Container,
    display: *const c_char,
    out: *mut *mut Update,
) -> HRESULT {
    let Some(c) = get(container) else {
        return E_INVALIDARG;
    };
    put(
        out,
        give(Update {
            name: c.name.clone(),
            dir: c.dir.clone(),
            display: text(display),
            changes: Vec::new(),
        }),
    )
}
extern "system" fn close_update(_: This, update: *mut Update) {
    take(update);
}

extern "system" fn write_blob(
    _: This,
    update: *mut Update,
    name: *const c_char,
    data: *const u8,
    size: usize,
) -> HRESULT {
    // SAFETY: a handle we gave out; the title does not use it concurrently.
    let (Some(update), Some(name)) = (unsafe { update.as_mut() }, text(name)) else {
        return E_INVALIDARG;
    };
    if name.is_empty() || (data.is_null() && size > 0) {
        return E_INVALIDARG;
    }
    if size > MAX_UPDATE {
        return UPDATE_TOO_BIG;
    }
    let data = if size == 0 {
        Vec::new()
    } else {
        // SAFETY: the title passes `size` bytes.
        unsafe { std::slice::from_raw_parts(data, size) }.to_vec()
    };
    update.changes.push((name, Some(data)));
    S_OK
}

extern "system" fn delete_blob(_: This, update: *mut Update, name: *const c_char) -> HRESULT {
    // SAFETY: as in `write_blob`.
    match (unsafe { update.as_mut() }, text(name)) {
        (Some(update), Some(name)) if !name.is_empty() => {
            update.changes.push((name, None));
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

extern "system" fn submit_async(_: This, update: *const Update, block: *mut AsyncBlock) -> HRESULT {
    let hr = get(update).map_or(E_INVALIDARG, Update::submit);
    xasync::finished(block, (&raw const SUBMIT).cast(), hr)
}
extern "system" fn submit_result(_: This, block: *mut AsyncBlock) -> HRESULT {
    let none = std::ptr::null_mut();
    xasync::XAsyncGetResult(block, (&raw const SUBMIT).cast(), 0, none, none.cast())
}

static VTABLE: Methods<30> = Methods([
    missing::<0> as *const (),
    add_ref as *const (),
    add_ref as *const (),
    missing::<3> as *const (),         // 0x18 initialize (blocking)
    initialize_async as *const (),     // 0x20
    initialize_result as *const (),    // 0x28
    close_provider as *const (),       // 0x30
    missing::<7> as *const (),         // 0x38 remaining quota (blocking)
    quota_async as *const (),          // 0x40
    quota_result as *const (),         // 0x48
    missing::<10> as *const (),        // 0x50 delete (blocking)
    delete_async as *const (),         // 0x58
    delete_result as *const (),        // 0x60
    container_info as *const (),       // 0x68
    enumerate_containers as *const (), // 0x70
    missing::<15> as *const (),        // 0x78 by name prefix
    create_container as *const (),     // 0x80
    close_container as *const (),      // 0x88
    missing::<18> as *const (),        // 0x90 all blob info
    enumerate_blobs as *const (),      // 0x98 by name prefix
    read_blobs as *const (),           // 0xa0
    read_async as *const (),           // 0xa8
    read_result as *const (),          // 0xb0
    create_update as *const (),        // 0xb8
    close_update as *const (),         // 0xc0
    write_blob as *const (),           // 0xc8
    delete_blob as *const (),          // 0xd0
    missing::<27> as *const (),        // 0xd8 submit (blocking)
    submit_async as *const (),         // 0xe0
    submit_result as *const (),        // 0xe8
]);

#[cfg(test)]
mod tests {
    use std::io::BufRead;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;
    use crate::modules::xgameruntime::method;

    fn block() -> AsyncBlock {
        AsyncBlock {
            queue: std::ptr::null(),
            context: std::ptr::null_mut(),
            callback: None,
            internal: [0; 4],
        }
    }

    static STEPS: AtomicU32 = AtomicU32::new(0);

    /// In a child process of the crash test, stops for good at the step
    /// `VICTORY_SAVE_STOP` names and says so.
    pub(super) fn crash_point() {
        let Ok(stop) = std::env::var("VICTORY_SAVE_STOP") else {
            return;
        };
        if stop.parse() == Ok(STEPS.fetch_add(1, Ordering::SeqCst) + 1) {
            println!("STOPPED");
            let _ = std::io::stdout().flush();
            loop {
                std::thread::sleep(std::time::Duration::from_secs(60));
            }
        }
    }

    type Hook = Box<dyn FnMut(u32) -> std::io::Result<()>>;
    thread_local! {
        /// Run at each step of this thread's saves, with the step's number.
        static HOOK: std::cell::RefCell<Option<(u32, Hook)>> = const { std::cell::RefCell::new(None) };
        /// A blob path whose presence the host cannot tell.
        static UNKNOWN: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    }

    pub(super) fn step() -> std::io::Result<()> {
        crash_point();
        HOOK.with_borrow_mut(|hook| {
            hook.as_mut().map_or(Ok(()), |(n, hook)| {
                *n += 1;
                hook(*n)
            })
        })
    }

    pub(super) fn unknown(path: &Path) -> std::io::Result<()> {
        match UNKNOWN.with_borrow(|p| p.as_deref() == Some(path)) {
            true => Err(std::io::ErrorKind::PermissionDenied.into()),
            false => Ok(()),
        }
    }

    /// Runs `save` with `hook` at its steps; returns how many there were.
    fn with_hook(hook: impl FnMut(u32) -> std::io::Result<()> + 'static, save: impl FnOnce()) -> u32 {
        HOOK.set(Some((0, Box::new(hook))));
        save();
        HOOK.take().unwrap().0
    }

    /// The per-user quota and the host disk fail with their own errors.
    #[test]
    fn a_full_disk_is_not_the_quota() {
        let mb = 1 << 20;
        assert_eq!(no_room(2 * mb, 0, 0, mb), Some(OUT_OF_LOCAL_STORAGE));
        assert_eq!(no_room(2 * mb, 0, QUOTA - mb, 100 * mb), Some(QUOTA_EXCEEDED));
        // Replacing a blob of the same size fits a full quota.
        assert_eq!(no_room(mb, mb, QUOTA, 100 * mb), None);
        assert_eq!(no_room(mb, 0, 0, mb), None);
    }

    fn update(root: &Path, display: &str, changes: &[(&str, Option<&str>)]) -> HRESULT {
        Update {
            name: "Slot".into(),
            dir: container_dir(root, "Slot"),
            display: Some(display.into()),
            changes: changes
                .iter()
                .map(|(n, d)| (n.to_string(), d.map(|d| d.as_bytes().to_vec())))
                .collect(),
        }
        .submit()
    }

    /// The container `Slot`: display name and blobs.
    fn state(root: &Path) -> Option<(String, Vec<(String, String)>)> {
        let c = Provider { root: root.into() }.container("Slot");
        let display = current_named(&c.dir, "Slot").unwrap()?.display;
        let blobs = read(&c, None).unwrap();
        let text = |(n, d): (String, Vec<u8>)| (n, String::from_utf8(d).unwrap());
        Some((display, blobs.into_iter().map(text).collect()))
    }

    fn old_state() -> Option<(String, Vec<(String, String)>)> {
        Some(("one".into(), vec![("a".into(), "old a".into()), ("b".into(), "old b".into())]))
    }

    /// Run by the crash test in a child process; does nothing otherwise.
    #[test]
    fn crash_child() {
        let (Ok(root), Ok(op)) = (std::env::var("VICTORY_SAVE_CHILD"), std::env::var("VICTORY_SAVE_OP")) else {
            return;
        };
        let root = PathBuf::from(root);
        if op == "switch" {
            return manifest_alone(&root);
        }
        let hr = if op == "update" {
            update(&root, "two", &[("a", Some("new a")), ("b", None), ("c", Some("new c"))])
        } else {
            delete(&root, "Slot")
        };
        assert_eq!(hr, S_OK);
        println!("FINISHED");
    }

    /// Kills a process in the middle of an update (and of a deletion) at
    /// every step: what is left is the whole old container or the whole
    /// new one.
    #[test]
    fn a_kill_at_any_step_leaves_old_or_new() {
        let new = blobs("two", &[("a", "new a"), ("c", "new c")]);
        for (op, damaged, after) in [
            ("update", false, new.clone()),
            ("update", true, new),
            ("delete", false, None),
            ("delete", true, None),
        ] {
            let mut seen = (0, 0);
            for stop in 1.. {
                assert!(stop < 50, "it never finishes");
                let dir = tempfile::tempdir().unwrap();
                let root = dir.path();
                old_slot(root, damaged);
                let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "modules::xgamesave::tests::crash_child", "--nocapture"])
                    .args(["--test-threads=1"])
                    .env("VICTORY_SAVE_CHILD", root)
                    .env("VICTORY_SAVE_OP", op)
                    .env("VICTORY_SAVE_STOP", stop.to_string())
                    .stdout(std::process::Stdio::piped())
                    .spawn()
                    .unwrap();
                let out = std::io::BufReader::new(child.stdout.take().unwrap());
                let mut finished = false;
                for line in out.lines() {
                    let line = line.unwrap();
                    if line.contains("STOPPED") {
                        break;
                    }
                    finished |= line.contains("FINISHED");
                }
                let _ = child.kill();
                child.wait().unwrap();
                let left = state(root);
                if left == old_state() {
                    seen.0 += 1;
                } else {
                    assert_eq!(left, after, "{op}, killed at step {stop}");
                    seen.1 += 1;
                }
                assert_eq!(state(root), left, "{op}, killed at step {stop}: second load");
                if finished {
                    break;
                }
            }
            assert!(seen.0 > 0 && seen.1 > 1, "{op}: {seen:?}");
        }
    }

    /// A kept blob that cannot be hard-linked (NTFS allows 1024 links to a
    /// file) is copied into the new version with its exact bytes.
    #[cfg(windows)]
    #[test]
    fn a_kept_blob_past_the_link_limit_is_copied() {
        let dir = tempfile::tempdir().unwrap();
        let links = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(
            update(root, "one", &[("a", Some("old a")), ("b", Some("old b"))]),
            S_OK
        );
        const NTFS: &str = "the temp folder must be on NTFS, which allows 1024 links to a file";
        let old_b = container_dir(root, "Slot").join("v1").join("1");
        for i in 0..1023 {
            // Under Wine the temp folder is a Linux file system, whose link
            // limit differs: the test needs NTFS and skips elsewhere.
            if let Err(e) = std::fs::hard_link(&old_b, links.path().join(i.to_string())) {
                eprintln!("{NTFS} ({e}); skipped");
                return;
            }
        }
        let Err(full) = std::fs::hard_link(&old_b, links.path().join("full")) else {
            eprintln!("{NTFS} (no limit reached); skipped");
            return;
        };
        assert_eq!(full.kind(), std::io::ErrorKind::TooManyLinks, "{NTFS}");

        assert_eq!(update(root, "two", &[("a", Some("new a"))]), S_OK);

        let new = (
            "two".into(),
            vec![("a".into(), "new a".into()), ("b".into(), "old b".into())],
        );
        assert_eq!(state(root), Some(new));
        assert!(!old_b.exists());
        assert_eq!(std::fs::read(links.path().join("0")).unwrap(), b"old b");
    }

    #[test]
    fn names_are_exact() {
        for name in ["Save_1", "slot/2", "a.b c%", "\u{e9}t\u{e9}"] {
            let file = file_name(name);
            assert!(!file.contains(['.', '/', ' ']), "{file}");
            assert_eq!(decode(&file).as_deref(), Some(name));
        }
        assert_eq!(decode("x.new"), None);
        for good in ["Profile/Slot_1", "a/b/Save-2.sav", "x", &"a".repeat(256)] {
            assert!(valid_container(good), "{good}");
        }
        for bad in ["a b", "", "a/", "a.", "a..b", "a.b/c", "a-b/c", &"a".repeat(257)] {
            assert!(!valid_container(bad), "{bad}");
        }

        // Containers and blobs differing only in case, reserved device
        // names, characters the host forbids, long names: all distinct.
        let dir = tempfile::tempdir().unwrap();
        let p = Provider { root: dir.path().into() };
        let long = "n".repeat(300);
        let blobs = ["A", "a", "CON", "nul.txt", "x/y:z*?\"<>|", long.as_str(), "end. "];
        for container in ["Save", "save", "SAVE/CON.x"] {
            let c = p.container(container);
            let u = Update {
                name: c.name.clone(),
                dir: c.dir.clone(),
                display: None,
                changes: blobs
                    .iter()
                    .map(|b| (b.to_string(), Some(format!("{container}:{b}").into_bytes())))
                    .collect(),
            };
            assert_eq!(u.submit(), S_OK, "{container}");
        }
        let _saves = saves_lock();
        let names: Vec<String> = containers(dir.path()).into_iter().map(|c| c.0).collect();
        drop(_saves);
        assert_eq!(names, ["SAVE/CON.x", "Save", "save"]);
        for container in ["Save", "save", "SAVE/CON.x"] {
            let read = read(&p.container(container), None).unwrap();
            let mut expected: Vec<_> = blobs
                .iter()
                .map(|b| (b.to_string(), format!("{container}:{b}").into_bytes()))
                .collect();
            expected.sort();
            assert_eq!(read, expected, "{container}");
        }
    }

    #[test]
    fn the_old_layout_moves_over() {
        let saves = tempfile::tempdir().unwrap();
        let root = saves.path().join(format!("{:016X}", xuser::XUID)).join("scid");
        let old = root.join("Player");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("Save%20Game%20Data"), b"data").unwrap();
        std::fs::write(old.join("Save%20Game%20Header"), b"header").unwrap();
        std::fs::write(old.join("Save%20Game%20Data.new"), b"half").unwrap();
        std::fs::write(old.join(".display"), b"Chapter 1").unwrap();
        let p = Provider::open(saves.path(), Some("scid")).unwrap();
        assert!(!old.exists());
        let c = p.container("Player");
        let blobs = read(&c, None).unwrap();
        assert_eq!(
            blobs,
            [
                ("Save Game Data".into(), b"data".to_vec()),
                ("Save Game Header".into(), b"header".to_vec())
            ]
        );
        let v = current_named(&c.dir, "Player").unwrap().unwrap();
        assert_eq!((v.dir.file_name(), v.display.as_str()), (Some("v1".as_ref()), "Chapter 1"));
    }

    /// An empty configuration id names none. As a folder name it would be
    /// the folder every configuration lives in, whose folders then look
    /// like containers of the old layout and are converted away.
    #[test]
    fn an_empty_configuration_id_is_the_default_one() {
        let saves = tempfile::tempdir().unwrap();
        let scid = Provider::open(saves.path(), Some("scid")).unwrap();
        assert_eq!(update(&scid.root, "one", &[("a", Some("kept"))]), S_OK);
        let kept = Some(("one".into(), vec![("a".into(), "kept".into())]));
        assert_eq!(state(&scid.root), kept);

        let empty = Provider::open(saves.path(), Some("")).unwrap();
        assert!(scid.root.is_dir(), "another configuration's saves are gone");
        assert_eq!(state(&scid.root), kept);
        let default = Provider::open(saves.path(), None).unwrap();
        assert_eq!(empty.root, default.root);

        // Named configurations stay apart, from it and from each other.
        assert_ne!(empty.root, scid.root);
        assert_eq!(state(&empty.root), None);
        let other = Provider::open(saves.path(), Some("other")).unwrap();
        assert_eq!(state(&other.root), None);
        assert_eq!(state(&scid.root), kept);
    }

    #[test]
    fn saves_persist_across_providers() {
        let this: This = &OBJECT;
        let saves = tempfile::tempdir().unwrap();
        let provider = give(Provider::open(saves.path(), Some("scid")).unwrap());

        // Write two blobs through an update.
        let mut container = std::ptr::null_mut();
        type Create = extern "system" fn(
            This,
            *const Provider,
            *const c_char,
            *mut *mut Container,
        ) -> HRESULT;
        let create = method::<Create>(&OBJECT, 0x80);
        assert_eq!(
            create(this, provider, c"bad name".as_ptr(), &mut container),
            INVALID_CONTAINER_NAME
        );
        assert_eq!(
            create(this, provider, c"Slot_1".as_ptr(), &mut container),
            S_OK
        );
        let mut update = std::ptr::null_mut();
        type Update_ =
            extern "system" fn(This, *const Container, *const c_char, *mut *mut Update) -> HRESULT;
        assert_eq!(
            method::<Update_>(&OBJECT, 0xb8)(this, container, c"Chapter 1".as_ptr(), &mut update),
            S_OK
        );
        type Write =
            extern "system" fn(This, *mut Update, *const c_char, *const u8, usize) -> HRESULT;
        let write = method::<Write>(&OBJECT, 0xc8);
        assert_eq!(
            write(this, update, c"world".as_ptr(), b"hello".as_ptr(), 5),
            S_OK
        );
        assert_eq!(
            write(this, update, c"player.dat".as_ptr(), b"xy".as_ptr(), 2),
            S_OK
        );
        assert_eq!(
            write(this, update, c"gone".as_ptr(), b"z".as_ptr(), 1),
            S_OK
        );
        type Delete = extern "system" fn(This, *mut Update, *const c_char) -> HRESULT;
        assert_eq!(method::<Delete>(&OBJECT, 0xd0)(this, update, c"gone".as_ptr()), S_OK);
        type Submit = extern "system" fn(This, *const Update, *mut AsyncBlock) -> HRESULT;
        let mut b = block();
        assert_eq!(method::<Submit>(&OBJECT, 0xe0)(this, update, &mut b), S_OK);
        assert_eq!(xasync::XAsyncGetStatus(&mut b, true), S_OK);
        close_update(this, update);
        close_container(this, container);
        close_provider(this, provider);

        // A new provider sees the container and reads both blobs back.
        let provider = give(Provider::open(saves.path(), Some("scid")).unwrap());
        extern "system" fn seen(info: *const ContainerInfo, context: *mut c_void) -> bool {
            // SAFETY: valid during the callback; the context is the test's vector.
            let (info, out) = unsafe {
                (
                    &*info,
                    &mut *context.cast::<Vec<(String, String, u32, u64)>>(),
                )
            };
            out.push((
                text(info.name).unwrap(),
                text(info.display_name).unwrap(),
                info.blob_count,
                info.total_size,
            ));
            true
        }
        let mut found: Vec<(String, String, u32, u64)> = Vec::new();
        let context = (&raw mut found).cast();
        assert_eq!(
            enumerate_containers(this, provider, context, Some(seen)),
            S_OK
        );
        assert_eq!(found, [("Slot_1".into(), "Chapter 1".into(), 2, 7)]);

        let mut container = std::ptr::null_mut();
        assert_eq!(
            create_container(this, provider, c"Slot_1".as_ptr(), &mut container),
            S_OK
        );
        let mut b = block();
        let wanted = [c"world".as_ptr(), c"player.dat".as_ptr()];
        assert_eq!(
            read_async(this, container, wanted.as_ptr(), 2, &mut b),
            S_OK
        );
        assert_eq!(xasync::XAsyncGetStatus(&mut b, true), S_OK);
        let mut size = 0;
        assert_eq!(xasync::XAsyncGetResultSize(&mut b, &mut size), S_OK);
        assert_eq!(
            size,
            2 * BLOB + "world\0hello".len() + "player.dat\0xy".len()
        );
        let mut buffer = vec![0u64; size.div_ceil(8)];
        let mut count = 0;
        assert_eq!(
            read_result(this, &mut b, 8, buffer.as_mut_ptr().cast(), &mut count),
            BUFFER_TOO_SMALL
        );
        assert_eq!(
            read_result(this, &mut b, size, buffer.as_mut_ptr().cast(), &mut count),
            S_OK
        );
        assert_eq!(count, 2);
        let blob = |i: usize| {
            // SAFETY: the layout the call wrote.
            unsafe {
                let entry = buffer.as_ptr().cast::<u8>().add(i * BLOB);
                let name = text(entry.cast::<*const c_char>().read_unaligned()).unwrap();
                let len = entry.add(8).cast::<u32>().read_unaligned() as usize;
                let data = std::slice::from_raw_parts(
                    entry.add(16).cast::<*const u8>().read_unaligned(),
                    len,
                );
                (name, data.to_vec())
            }
        };
        assert_eq!(blob(0), ("world".into(), b"hello".to_vec()));
        assert_eq!(blob(1), ("player.dat".into(), b"xy".to_vec()));

        let missing = [c"nothing".as_ptr()];
        let mut one = 1;
        let mut small = [0u8; 8];
        let read_now = method::<
            extern "system" fn(
                This,
                *const Container,
                *const *const c_char,
                *mut u32,
                usize,
                *mut u8,
            ) -> HRESULT,
        >(&OBJECT, 0xa0);
        assert_eq!(
            read_now(
                this,
                container,
                missing.as_ptr(),
                &mut one,
                8,
                small.as_mut_ptr()
            ),
            BLOB_NOT_FOUND
        );
        assert_eq!(
            read_now(
                this,
                container,
                wanted.as_ptr(),
                &mut 2,
                8,
                small.as_mut_ptr()
            ),
            BUFFER_TOO_SMALL
        );

        // Quota counts the blobs; deleting the container frees it.
        let mut b = block();
        assert_eq!(quota_async(this, provider, &mut b), S_OK);
        let mut left = 0i64;
        assert_eq!(quota_result(this, &mut b, &mut left), S_OK);
        assert!(left as u64 <= QUOTA - 7);
        let mut b = block();
        assert_eq!(
            delete_async(this, provider, c"Slot_1".as_ptr(), &mut b),
            S_OK
        );
        assert_eq!(delete_result(this, &mut b), S_OK);
        found.clear();
        let context = (&raw mut found).cast();
        assert_eq!(
            enumerate_containers(this, provider, context, Some(seen)),
            S_OK
        );
        assert!(found.is_empty());
        close_container(this, container);
        close_provider(this, provider);
    }

    /// Only `v<N>` as `commit` writes it is a version: `v01` and the like
    /// are neither read, counted nor removed (#870).
    #[test]
    fn a_noncanonical_folder_does_not_remove_a_committed_save() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(update(root, "one", &[("a", Some("old a")), ("b", Some("old b"))]), S_OK);
        let slot = container_dir(root, "Slot");
        for stray in ["v01", "v001", "v+1", "v0", "v02"] {
            std::fs::create_dir(slot.join(stray)).unwrap();
        }
        assert_eq!(state(root), old_state());
        assert!(slot.join("v1").is_dir());
        for stray in ["v01", "v001", "v+1", "v0", "v02"] {
            assert!(slot.join(stray).exists(), "{stray} was removed");
        }
    }

    /// A newer version folder that does not read (an empty folder, a file,
    /// a broken manifest) neither hides the committed save, nor removes it,
    /// nor blocks the next update, which goes above it.
    #[test]
    fn an_unreadable_newer_version_does_not_cost_the_save() {
        type Make = fn(&Path);
        let strays: [(&str, Make); 3] = [
            ("empty folder", |p| std::fs::create_dir(p).unwrap()),
            ("file", |p| std::fs::write(p, b"not a version").unwrap()),
            ("broken manifest", |p| {
                std::fs::create_dir(p).unwrap();
                std::fs::write(p.join(MANIFEST), [9, 0, 0, 0, b'x']).unwrap();
            }),
        ];
        for (what, make) in strays {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            assert_eq!(update(root, "one", &[("a", Some("old a")), ("b", Some("old b"))]), S_OK);
            let slot = container_dir(root, "Slot");
            make(&slot.join("v2"));

            assert_eq!(state(root), old_state(), "{what}: read");
            assert!(slot.join("v1").is_dir(), "{what}: v1 was removed");

            assert_eq!(update(root, "two", &[("a", Some("new a"))]), S_OK, "{what}: update");
            let blobs = vec![("a".into(), "new a".into()), ("b".into(), "old b".into())];
            let after = Some(("two".into(), blobs));
            assert_eq!(state(root), after, "{what}: after the update");
            assert!(slot.join("v3").is_dir(), "{what}: the update did not go above v2");
            // Read again: the new version stays the container.
            assert_eq!(state(root), after, "{what}: second read");
        }
    }

    /// With no readable version at all, reads and updates fail and nothing
    /// is removed.
    #[test]
    fn no_readable_version_is_refused_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(update(root, "one", &[("a", Some("old a"))]), S_OK);
        let slot = container_dir(root, "Slot");
        std::fs::write(slot.join("v1").join(MANIFEST), [1, 2, 3]).unwrap();
        let c = Provider { root: root.into() }.container("Slot");
        assert_eq!(read(&c, None).err(), Some(NO_ACCESS));
        assert_eq!(update(root, "two", &[("a", Some("new a"))]), NO_ACCESS);
        assert!(slot.join("v1").join("0").is_file());
        assert!(!slot.join("v2").exists());
    }

    type State = Option<(String, Vec<(String, String)>)>;

    fn blobs(display: &str, blobs: &[(&str, &str)]) -> State {
        let blobs = blobs.iter().map(|(n, d)| (n.to_string(), d.to_string()));
        Some((display.into(), blobs.collect()))
    }

    /// How a version made by hand is damaged.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Harm {
        Whole,
        /// Blob `a` or `b` is missing.
        Lost(usize),
        LostBoth,
        /// Blob `a` is a folder.
        Folder,
        /// No manifest.
        Bare,
        /// A manifest cut short.
        Broken,
    }
    const HARMS: [Harm; 7] = [
        Harm::Whole,
        Harm::Lost(0),
        Harm::Lost(1),
        Harm::LostBoth,
        Harm::Folder,
        Harm::Bare,
        Harm::Broken,
    ];

    /// Writes version `number` of `Slot` by hand: blobs `a` and `b`, damaged
    /// as `harm` says.
    fn plant(slot: &Path, number: u64, harm: Harm) {
        let dir = slot.join(format!("v{number}"));
        std::fs::create_dir_all(&dir).unwrap();
        let mut names = manifest("Slot", &format!("d{number}"), &["a", "b"]);
        for i in 0..2 {
            std::fs::write(dir.join(i.to_string()), format!("{number}-{i}")).unwrap();
        }
        match harm {
            Harm::Whole => {}
            Harm::Lost(i) => std::fs::remove_file(dir.join(i.to_string())).unwrap(),
            Harm::LostBoth => (0..2).for_each(|i| std::fs::remove_file(dir.join(i.to_string())).unwrap()),
            Harm::Folder => {
                std::fs::remove_file(dir.join("0")).unwrap();
                std::fs::create_dir(dir.join("0")).unwrap();
            }
            Harm::Bare => return,
            Harm::Broken => names.truncate(names.len() - 1),
        }
        std::fs::write(dir.join(MANIFEST), names).unwrap();
    }

    fn versions(slot: &Path) -> Vec<u64> {
        let mut all: Vec<u64> = std::fs::read_dir(slot)
            .unwrap()
            .filter_map(|e| version_number(e.unwrap().file_name().to_str().unwrap()))
            .collect();
        all.sort();
        all
    }

    /// Every mix of three versions: the newest whole one is taken, the
    /// newest readable one if none is whole; only what is older than a
    /// whole one that was taken goes, and a new save always goes through.
    #[test]
    fn the_newest_whole_version_is_the_save() {
        for mix in 0..HARMS.len().pow(3) {
            let harm = |n: u64| HARMS[mix / HARMS.len().pow(n as u32 - 1) % HARMS.len()];
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let slot = container_dir(root, "Slot");
            (1..=3).for_each(|n| plant(&slot, n, harm(n)));
            let what = [harm(1), harm(2), harm(3)];

            let whole = (1..=3).rev().find(|&n| harm(n) == Harm::Whole);
            let readable = (1..=3).rev().find(|&n| !matches!(harm(n), Harm::Bare | Harm::Broken));
            let Some(taken) = whole.or(readable) else {
                assert!(current(&slot).is_err(), "{what:?}");
                assert_eq!(versions(&slot), [1, 2, 3], "{what:?}");
                continue;
            };
            for _ in 0..2 {
                let v = current(&slot).unwrap().unwrap();
                assert_eq!(v.dir, slot.join(format!("v{taken}")), "{what:?}");
                assert_eq!((v.whole, v.highest), (whole.is_some(), 3), "{what:?}");
                let kept: Vec<u64> = (whole.unwrap_or(1)..=3).collect();
                assert_eq!(versions(&slot), kept, "{what:?}: versions kept");
            }

            // The blobs that are there read, the others fail alone.
            let c = Provider { root: root.into() }.container("Slot");
            for (i, name) in ["a", "b"].into_iter().enumerate() {
                let there = match harm(taken) {
                    Harm::Lost(lost) => lost != i,
                    Harm::LostBoth => false,
                    Harm::Folder => i == 1,
                    _ => true,
                };
                let blob = read(&c, Some(vec![name.into()]));
                let expected = format!("{taken}-{i}").into_bytes();
                assert_eq!(blob.ok(), there.then(|| vec![(name.into(), expected)]), "{what:?}");
            }

            // A save goes above all of them, with the blobs that are left.
            assert_eq!(update(root, "new", &[("c", Some("new c"))]), S_OK, "{what:?}");
            let left = (0..2).filter(|&i| match harm(taken) {
                Harm::Lost(lost) => lost != i,
                Harm::LostBoth => false,
                Harm::Folder => i == 1,
                _ => true,
            });
            let mut after: Vec<_> = left
                .map(|i| (["a", "b"][i].to_string(), format!("{taken}-{i}")))
                .collect();
            after.push(("c".into(), "new c".into()));
            assert_eq!(state(root), Some(("new".into(), after)), "{what:?}");
            assert_eq!(versions(&slot), [4], "{what:?}");
        }
    }

    /// The newest version lacks a blob: the older whole one is the save,
    /// and stays on disk over any number of loads.
    #[test]
    fn a_damaged_newest_version_does_not_cost_the_whole_one() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let slot = old_slot(root, true);
        for _ in 0..3 {
            assert_eq!(state(root), old_state());
            let _saves = saves_lock();
            assert_eq!(containers(root), [("Slot".into(), slot.clone())]);
            assert_eq!(used_bytes(root), 10);
            assert_eq!(versions(&slot), [1, 2]);
        }
    }

    /// `Slot` as `old_state` says; with a newer, damaged version if
    /// `damaged`.
    fn old_slot(root: &Path, damaged: bool) -> PathBuf {
        assert_eq!(update(root, "one", &[("a", Some("old a")), ("b", Some("old b"))]), S_OK);
        let slot = container_dir(root, "Slot");
        if damaged {
            plant(&slot, 2, Harm::Lost(1));
        }
        slot
    }

    /// A save that fails at any step (a full disk, a failed sync) leaves
    /// the whole version before it, and the next save works.
    #[test]
    fn a_failure_at_any_step_leaves_the_old_save() {
        for damaged in [false, true] {
            let mut failed = 0;
            for stop in 1.. {
                assert!(stop < 50, "it never finishes");
                let dir = tempfile::tempdir().unwrap();
                let root = dir.path().to_owned();
                let slot = old_slot(&root, damaged);
                let mut hr = S_OK;
                let steps = with_hook(
                    move |n| if n == stop { Err(std::io::ErrorKind::StorageFull.into()) } else { Ok(()) },
                    || hr = update(&root, "two", &[("a", Some("new a")), ("c", Some("new c"))]),
                );
                let new = blobs("two", &[("a", "new a"), ("b", "old b"), ("c", "new c")]);
                if hr == S_OK {
                    assert_eq!(state(&root), new, "{stop}");
                } else {
                    failed += 1;
                    assert_eq!(hr, OUT_OF_LOCAL_STORAGE, "{stop}");
                    assert!(slot.join("v1").join(MANIFEST).is_file(), "{stop}");
                    assert_eq!(state(&root), old_state(), "{stop}");
                    assert_eq!(update(&root, "two", &[("a", Some("new a")), ("c", Some("new c"))]), S_OK);
                    assert_eq!(state(&root), new, "{stop}: again");
                }
                if steps < stop {
                    break;
                }
            }
            // Two new blobs of four steps, a kept one, the manifest of
            // three, and the one before the rename.
            assert_eq!(failed, 13, "{damaged}");
        }
    }

    /// A blob that is not on disk as written is not committed, and does
    /// not cost the version before it.
    #[test]
    fn a_blob_cut_short_is_not_committed() {
        for lose in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().to_owned();
            let slot = old_slot(&root, false);
            let blob = slot.join("v2.new").join("0");
            let mut hr = S_OK;
            let steps = with_hook(
                move |n| match n {
                    8 if lose => std::fs::remove_file(&blob),
                    8 => std::fs::write(&blob, b"new"),
                    _ => Ok(()),
                },
                || hr = update(&root, "two", &[("a", Some("new a"))]),
            );
            assert_eq!(steps, 8, "the last step before the check");
            assert_eq!(hr, NO_ACCESS);
            assert_eq!(state(&root), old_state());
            assert_eq!(versions(&slot), [1]);
        }
    }

    /// A blob the host cannot tell about for now: nothing older is taken
    /// and nothing goes; a lone version reads and saves as before.
    #[test]
    fn a_passing_error_costs_no_version() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let slot = container_dir(root, "Slot");
        for (newest, unknown) in [(Harm::Whole, "v2"), (Harm::Lost(1), "v1")] {
            let _ = std::fs::remove_dir_all(&slot);
            plant(&slot, 1, Harm::Whole);
            plant(&slot, 2, newest);
            UNKNOWN.set(Some(slot.join(unknown).join("0")));
            assert!(current(&slot).is_err());
            assert_eq!(update(root, "new", &[("c", Some("new c"))]), NO_ACCESS);
            assert_eq!(versions(&slot), [1, 2]);
            UNKNOWN.set(None);
            let display = if newest == Harm::Whole { "d2" } else { "d1" };
            assert_eq!(state(root).unwrap().0, display);
        }

        let _ = std::fs::remove_dir_all(&slot);
        plant(&slot, 1, Harm::Whole);
        UNKNOWN.set(Some(slot.join("v1").join("0")));
        assert_eq!(state(root), blobs("d1", &[("a", "1-0"), ("b", "1-1")]));
        assert_eq!(update(root, "new", &[("c", Some("new c"))]), S_OK);
        UNKNOWN.set(None);
        assert_eq!(
            state(root),
            blobs("new", &[("a", "1-0"), ("b", "1-1"), ("c", "new c")])
        );
    }

    /// Empty blobs are whole, and so is the largest one; one byte more is
    /// refused and costs nothing.
    #[test]
    fn empty_and_huge_blobs_are_whole() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let slot = old_slot(root, false);
        assert_eq!(update(root, "empty", &[("a", Some("")), ("b", Some(""))]), S_OK);
        assert_eq!(state(root), blobs("empty", &[("a", ""), ("b", "")]));
        assert!(current(&slot).unwrap().unwrap().whole);

        let huge = "x".repeat(MAX_UPDATE);
        assert_eq!(update(root, "huge", &[("a", Some(&huge))]), S_OK);
        assert_eq!(state(root), blobs("huge", &[("a", &huge), ("b", "")]));
        let more = "y".repeat(MAX_UPDATE + 1);
        assert_eq!(update(root, "more", &[("a", Some(&more))]), UPDATE_TOO_BIG);
        assert_eq!(update(root, "more", &[("a", Some(&huge)), ("c", Some("y"))]), UPDATE_TOO_BIG);
        assert_eq!(state(root), blobs("huge", &[("a", &huge), ("b", "")]));
        assert!(current(&slot).unwrap().unwrap().whole);
        assert_eq!(versions(&slot), [3]);

        // No blobs at all is whole too.
        assert_eq!(update(root, "none", &[("a", None), ("b", None)]), S_OK);
        assert_eq!(state(root), blobs("none", &[]));
        assert!(current(&slot).unwrap().unwrap().whole);
    }

    /// Loads while saves go on see one whole save each, never an older one
    /// than before.
    #[test]
    fn loads_during_saves_see_whole_saves_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // Large kept blobs: a load takes longer than a save, which only
        // links them.
        let kept = ["c", "d", "e"];
        let large = "x".repeat(MAX_UPDATE);
        for name in kept {
            assert_eq!(update(root, "0", &[(name, Some(&large))]), S_OK);
        }
        assert_eq!(update(root, "0", &[("a", Some("0")), ("b", Some("0"))]), S_OK);
        let during = AtomicU32::new(0);
        let saving = std::sync::atomic::AtomicBool::new(true);
        std::thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| {
                    let c = Provider { root: root.into() }.container("Slot");
                    let (mut last, mut loads) = (0, 0);
                    while saving.load(Ordering::SeqCst) || loads < 3 {
                        let blobs = read(&c, None).unwrap();
                        assert_eq!(blobs.len(), 2 + kept.len());
                        assert_eq!((blobs[0].0.as_str(), blobs[1].0.as_str()), ("a", "b"));
                        assert_eq!(blobs[0].1, blobs[1].1);
                        assert!(blobs[2..].iter().all(|(_, d)| d.len() == MAX_UPDATE));
                        let now: u32 = std::str::from_utf8(&blobs[0].1).unwrap().parse().unwrap();
                        assert!(now >= last, "{now} after {last}");
                        last = now;
                        assert_eq!(containers_locked(root), 1);
                        loads += 1;
                        during.fetch_add(1, Ordering::SeqCst);
                    }
                });
            }
            for i in 1..=100 {
                let i = i.to_string();
                assert_eq!(update(root, &i, &[("a", Some(&i)), ("b", Some(&i))]), S_OK);
                std::thread::sleep(std::time::Duration::from_millis(5)); // let a load in
            }
            assert!(during.load(Ordering::SeqCst) > 20, "no loads during the saves");
            saving.store(false, Ordering::SeqCst);
        });
        let (display, blobs) = state(root).unwrap();
        assert_eq!((display.as_str(), blobs.len()), ("100", 2 + kept.len()));
        assert_eq!(versions(&container_dir(root, "Slot")).len(), 1);
    }

    fn containers_locked(root: &Path) -> usize {
        let _saves = saves_lock();
        containers(root).len()
    }

    /// `Slot` in the old layout, with blobs `a` and `b`.
    fn old_files(root: &Path) -> PathBuf {
        let old = root.join("Slot");
        std::fs::create_dir(&old).unwrap();
        std::fs::write(old.join("a"), b"old a").unwrap();
        std::fs::write(old.join("b"), b"old b").unwrap();
        std::fs::write(old.join(".display"), b"one").unwrap();
        old
    }

    /// An old file that does not read: nothing goes, reads and saves are
    /// refused; all of it converts once it reads.
    #[test]
    fn an_old_file_that_does_not_read_costs_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let old = old_files(root);
        let c = Provider { root: root.into() }.container("Slot");
        for _ in 0..2 {
            UNKNOWN.set(Some(old.join("b")));
            assert_eq!(containers_locked(root), 0);
            assert_eq!(read(&c, None).err(), Some(NO_ACCESS));
            assert_eq!(update(root, "two", &[("c", Some("new c"))]), NO_ACCESS);
            assert_eq!(delete(root, "Slot"), NO_ACCESS);
            assert_eq!(containers_locked(root), 0);
            assert_eq!(std::fs::read(old.join("a")).unwrap(), b"old a");
            assert_eq!(std::fs::read(old.join("b")).unwrap(), b"old b");
            assert!(!c.dir.exists());
        }
        UNKNOWN.set(None);
        // Another name of the same letters is another container.
        let other = Provider { root: root.into() }.container("slot");
        assert_eq!(read(&other, None).err(), Some(BLOB_NOT_FOUND));
        // A display name that does not read counts too.
        std::fs::rename(old.join(".display"), root.join("display.x")).unwrap();
        std::fs::create_dir(old.join(".display")).unwrap();
        assert_eq!(update(root, "two", &[("c", Some("new c"))]), NO_ACCESS);
        std::fs::remove_dir(old.join(".display")).unwrap();
        std::fs::rename(root.join("display.x"), old.join(".display")).unwrap();

        // The save itself converts: no listing came before it.
        assert_eq!(update(root, "two", &[("c", Some("new c"))]), S_OK);
        let after = blobs("two", &[("a", "old a"), ("b", "old b"), ("c", "new c")]);
        assert_eq!(state(root), after);
        assert_eq!(containers_locked(root), 1);
        assert_eq!(state(root), after);
        assert!(!old.exists());
    }

    /// A read alone converts too, all of the old files.
    #[test]
    fn a_read_converts_the_old_layout() {
        let dir = tempfile::tempdir().unwrap();
        old_files(dir.path());
        let c = Provider { root: dir.path().into() }.container("Slot");
        assert_eq!(read(&c, None).unwrap().len(), 2);
        assert_eq!(state(dir.path()), old_state());
    }

    /// A conversion that lost blobs gets them back from the old files.
    #[test]
    fn a_damaged_conversion_is_restored() {
        for harm in [Harm::Lost(0), Harm::Lost(1), Harm::LostBoth, Harm::Whole] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let old = old_files(root);
            let slot = container_dir(root, "Slot");
            plant(&slot, 1, harm);
            assert_eq!(containers_locked(root), 1);
            let (a, b) = match harm {
                Harm::Lost(0) => ("old a", "1-1"),
                Harm::Lost(_) => ("1-0", "old b"),
                Harm::LostBoth => ("old a", "old b"),
                _ => ("1-0", "1-1"),
            };
            assert_eq!(state(root), blobs("d1", &[("a", a), ("b", b)]), "{harm:?}");
            assert!(!old.exists());
        }
    }

    /// Old files that cannot restore a damaged conversion stay: a save sets
    /// them aside, a deletion takes them along. They are never mixed into a
    /// later save.
    #[test]
    fn old_files_of_a_damaged_conversion_stay() {
        for number in [1, 2] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let slot = container_dir(root, "Slot");
            let make = || {
                let old = old_files(root);
                if number == 1 {
                    std::fs::remove_file(old.join("a")).unwrap();
                }
                plant(&slot, number, Harm::Lost(0));
                assert_eq!(containers_locked(root), 1);
                assert!(old.join("b").is_file());
                old
            };
            let old = make();
            let c = Provider { root: root.into() }.container("Slot");
            assert_eq!(read(&c, Some(vec!["b".into()])).unwrap()[0].1, format!("{number}-1").as_bytes());
            assert_eq!(update(root, "two", &[("c", Some("new c"))]), S_OK);
            let b = format!("{number}-1");
            let after = blobs("two", &[("b", b.as_str()), ("c", "new c")]);
            for _ in 0..2 {
                assert_eq!(containers_locked(root), 1);
                assert_eq!(state(root), after);
                assert!(!old.exists());
                assert_eq!(std::fs::read(root.join("Slot.kept0").join("b")).unwrap(), b"old b");
            }

            // Again: what is already aside is not replaced.
            assert_eq!(delete(root, "Slot"), S_OK);
            make();
            assert_eq!(update(root, "two", &[("c", Some("new c"))]), S_OK);
            for aside in ["Slot.kept0", "Slot.kept1"] {
                assert_eq!(std::fs::read(root.join(aside).join("b")).unwrap(), b"old b");
            }

            assert_eq!(delete(root, "Slot"), S_OK);
            make();
            assert_eq!(delete(root, "Slot"), S_OK);
            assert_eq!(containers_locked(root), 0);
            assert_eq!(state(root), None);
            assert!(!old.exists());
        }
    }

    /// Another container's folder is not taken for a conversion.
    #[test]
    fn a_conversion_never_replaces_another_container() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let old = old_files(root);
        let slot = container_dir(root, "Slot");
        commit(&slot, 5, "Other", "", &[("x", Source::Data(b"x"))]).unwrap();
        for _ in 0..2 {
            containers_locked(root);
            assert_eq!(update(root, "two", &[("c", Some("new c"))]), NO_ACCESS);
            assert_eq!(versions(&slot), [5]);
            assert!(old.join("a").is_file());
        }
    }

    /// With the switch off, the newest readable manifest is the save again,
    /// and what is older goes.
    #[test]
    fn the_switch_goes_back_to_the_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let done = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "modules::xgamesave::tests::crash_child", "--nocapture"])
            .env("VICTORY_SAVE_WHOLE", "0")
            .env("VICTORY_SAVE_CHILD", dir.path())
            .env("VICTORY_SAVE_OP", "switch")
            .output()
            .unwrap();
        assert!(done.status.success(), "{done:?}");
        assert!(dir.path().join("checked").exists());
    }

    /// Run by the test above in a child process.
    fn manifest_alone(root: &Path) {
        let slot = container_dir(root, "Slot");
        for mix in 0..HARMS.len().pow(2) {
            let harms = [HARMS[mix % HARMS.len()], HARMS[mix / HARMS.len()]];
            let _ = std::fs::remove_dir_all(&slot);
            plant(&slot, 1, harms[0]);
            plant(&slot, 2, harms[1]);
            let reads = |n: &u64| !matches!(harms[*n as usize - 1], Harm::Bare | Harm::Broken);
            let Some(taken) = [2, 1].into_iter().find(reads) else {
                assert!(current(&slot).is_err());
                continue;
            };
            assert_eq!(current(&slot).unwrap().unwrap().dir, slot.join(format!("v{taken}")));
            assert_eq!(versions(&slot), (taken..=2).collect::<Vec<_>>(), "{harms:?}");
        }
        std::fs::write(root.join("checked"), b"").unwrap();
    }
}
