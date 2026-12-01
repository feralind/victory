//! Skipping the title's Bink movies (`VICTORY_SKIP_BINK`). The title's own
//! Bink DLL stays loaded and opens every movie as before, but a movie that is
//! skipped is put on its last frame before its first one is shown and no
//! frame of it is decoded, so the title's own end-of-movie check ends it at
//! once. Off unless asked for: `1` skips the movies that do not loop (logos,
//! intros), `all` those that loop too (menu backgrounds, which then stay
//! dark).
//!
//! The wrappers cover named imports bound by the loader ([`SkipMovies`])
//! for the executable and its DLLs at startup, and for DLLs loaded later.
//! Each movie is checked on its first player-loop call, after the title
//! has had a chance to set its looping flag with `BinkSetWillLoop`.
//!
//! Written by C-GDev (fork PR 613, 75fe122c; the idea from XCL PR #1053,
//! code written anew for VIctory's loader), as carried in
//! CuteBooty/victory-8gb; moved under `modules` for this tree.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use victory_loader::{ImportResolver, Provenance, Resolution};
use victory_pe::ImportSymbol;

/// Which movies are skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Mode {
    Off,
    /// Movies that play once.
    NotLooping,
    All,
}

fn parse_mode(value: Option<&OsStr>) -> Mode {
    let Some(value) = value.and_then(OsStr::to_str) else {
        return Mode::Off;
    };
    match value.trim() {
        "" | "0" => Mode::Off,
        "1" => Mode::NotLooping,
        v if v.eq_ignore_ascii_case("all") => Mode::All,
        v => {
            tracing::warn!(
                value = v,
                "VICTORY_SKIP_BINK: expected 1 or all; not skipping"
            );
            Mode::Off
        }
    }
}

/// The start of the player's movie structure (`HBINK` points at it).
#[repr(C)]
#[allow(dead_code)] // the layout; not every field is read
struct Movie {
    width: u32,
    height: u32,
    frames: u32,
    /// The frame shown now, from 1.
    frame_num: u32,
    last_frame_num: u32,
    frame_rate: u32,
    frame_rate_div: u32,
    read_error: u32,
    open_flags: u32,
}
const _: () = assert!(std::mem::offset_of!(Movie, open_flags) == 0x20);

/// `open_flags`: the movie starts over after its last frame.
const WILL_LOOP: u32 = 0x80;

/// The wrapped exports, in the order of [`WRAPPERS`].
const NAMES: [&str; 9] = [
    "BinkClose",
    "BinkWait",
    "BinkShouldSkip",
    "BinkDoFrame",
    "BinkDoFrameAsync",
    "BinkDoFrameAsyncMulti",
    "BinkDoFrameAsyncWait",
    "BinkNextFrame",
    "BinkGoto",
];
const CLOSE: usize = 0;

const WRAPPERS: [*const (); NAMES.len()] = [
    close as *const (),
    wait as *const (),
    should_skip as *const (),
    do_frame as *const (),
    do_frame_async as *const (),
    do_frame_async_multi as *const (),
    do_frame_async_wait as *const (),
    next_frame as *const (),
    goto as *const (),
];

/// The DLL's own address of each wrapped export (0 until bound).
static ORIGINALS: [AtomicUsize; NAMES.len()] = [const { AtomicUsize::new(0) }; NAMES.len()];
static BINK_DLL: OnceLock<String> = OnceLock::new();
/// The [`Mode`] the wrappers were bound with.
static MODE: AtomicU8 = AtomicU8::new(Mode::Off as u8);
/// Open movies seen so far, and whether each is skipped.
static MOVIES: Mutex<Option<HashMap<usize, bool>>> = Mutex::new(None);

/// The address an import of `dll!name` found at `address` is bound to:
/// a wrapper when movies are skipped and it is a wrapped Bink export.
fn wrap(dll: &str, name: &str, address: usize) -> usize {
    static FROM_ENV: OnceLock<Mode> = OnceLock::new();
    let mode = *FROM_ENV.get_or_init(|| {
        let mode = parse_mode(std::env::var_os("VICTORY_SKIP_BINK").as_deref());
        if mode != Mode::Off {
            tracing::info!(?mode, "Bink movies are skipped");
        }
        mode
    });
    wrap_with(mode, dll, name, address)
}

fn wrap_with(mode: Mode, dll: &str, name: &str, address: usize) -> usize {
    let is_bink = dll
        .get(..4)
        .is_some_and(|start| start.eq_ignore_ascii_case("bink"));
    if mode == Mode::Off || !is_bink || address == 0 {
        return address;
    }
    let Some(i) = NAMES.iter().position(|&n| n == name) else {
        return address;
    };
    // Keep all of the wrappers' original exports from the same DLL.
    if !BINK_DLL
        .get_or_init(|| dll.to_owned())
        .eq_ignore_ascii_case(dll)
    {
        return address;
    }
    let first = ORIGINALS[i].compare_exchange(0, address, Ordering::AcqRel, Ordering::Acquire);
    if first.is_err_and(|bound| bound != address) {
        tracing::warn!(dll, name, "Bink export address changed after binding");
        return address;
    }
    MODE.store(mode as u8, Ordering::Relaxed);
    WRAPPERS[i] as usize
}

fn movies() -> std::sync::MutexGuard<'static, Option<HashMap<usize, bool>>> {
    MOVIES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether `movie` is skipped, deciding it the first time; a skipped movie
/// is (kept) on its last frame.
fn skipped(movie: *mut Movie) -> bool {
    if movie.is_null() {
        return false;
    }
    let mut movies = movies();
    let movies = movies.get_or_insert_with(HashMap::new);
    let skip = *movies.entry(movie as usize).or_insert_with(|| {
        // SAFETY: the title passes the handle the DLL opened; it points at
        // the movie structure, which starts with `Movie`.
        let m = unsafe { &*movie };
        let looping = m.open_flags & WILL_LOOP != 0;
        let skip = m.frames > 0 && (!looping || MODE.load(Ordering::Relaxed) == Mode::All as u8);
        tracing::info!(
            width = m.width,
            height = m.height,
            frames = m.frames,
            looping,
            skip,
            "Bink movie"
        );
        skip
    });
    if skip {
        // SAFETY: as above; the title reads these fields, the DLL does not
        // run for this movie any more (except to close it).
        unsafe {
            let frames = (*movie).frames;
            (*movie).frame_num = frames;
            (*movie).last_frame_num = frames;
        }
    }
    skip
}

extern "system" fn close(movie: *mut Movie) {
    if let Some(movies) = movies().as_mut() {
        movies.remove(&(movie as usize));
    }
    let address = ORIGINALS[CLOSE].load(Ordering::Acquire);
    // SAFETY: binding installs the original BinkClose before the wrapper.
    let original: extern "system" fn(*mut Movie) = unsafe { std::mem::transmute(address) };
    original(movie);
}

/// Each wrapper returns the skipped result or forwards to the original export.
macro_rules! wrapper {
    ($name:ident, $i:literal, ($($arg:ident: $ty:ty),*), $ret:ty, $skipped:expr) => {
        extern "system" fn $name(movie: *mut Movie $(, $arg: $ty)*) -> $ret {
            if skipped(movie) {
                return $skipped;
            }
            let address = ORIGINALS[$i].load(Ordering::Acquire);
            // SAFETY: binding installs the original export of this signature
            // before the wrapper, at the matching index.
            let original: extern "system" fn(*mut Movie $(, $ty)*) -> $ret =
                unsafe { std::mem::transmute(address) };
            original(movie $(, $arg)*)
        }
    };
}

// A skipped movie is ready immediately and stays on its last frame.
wrapper!(wait, 1, (), i32, 0);
wrapper!(should_skip, 2, (), i32, 0);
wrapper!(do_frame, 3, (), i32, 0);
wrapper!(do_frame_async, 4, (y_thread: u32, other_thread: u32), i32, 1);
wrapper!(do_frame_async_multi, 5, (threads: *mut u32, count: i32), i32, 1);
wrapper!(do_frame_async_wait, 6, (timeout: i32), i32, 1);
wrapper!(next_frame, 7, (), (), ());
wrapper!(goto, 8, (frame: u32, flags: i32), (), ());

/// Resolves through `inner`, binding the title's Bink exports to the
/// wrappers above when `VICTORY_SKIP_BINK` asks for it.
pub struct SkipMovies<'a> {
    pub inner: &'a dyn ImportResolver,
}

impl ImportResolver for SkipMovies<'_> {
    fn resolve(&self, dll: &str, symbol: &ImportSymbol) -> Resolution {
        match (self.inner.resolve(dll, symbol), symbol) {
            (
                Resolution::Found {
                    address,
                    provenance: Provenance::Title,
                },
                ImportSymbol::Name { name, .. },
            ) => Resolution::Found {
                address: wrap(dll, name, address),
                provenance: Provenance::Title,
            },
            (found, _) => found,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_values() {
        let mode = |v: &str| parse_mode(Some(OsStr::new(v)));
        assert_eq!(parse_mode(None), Mode::Off);
        assert_eq!(mode(""), Mode::Off);
        assert_eq!(mode("0"), Mode::Off);
        assert_eq!(mode("1"), Mode::NotLooping);
        assert_eq!(mode("all"), Mode::All);
        assert_eq!(mode(" ALL "), Mode::All);
        assert_eq!(mode("yes"), Mode::Off);
    }

    static CALLS: AtomicUsize = AtomicUsize::new(0);
    static CLOSED: AtomicUsize = AtomicUsize::new(0);

    extern "system" fn dll_wait(_: *mut Movie) -> i32 {
        CALLS.fetch_add(1, Ordering::Relaxed);
        7
    }
    extern "system" fn dll_next(movie: *mut Movie) {
        CALLS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: the test's own movie.
        unsafe { (*movie).frame_num += 1 };
    }
    extern "system" fn dll_close(_: *mut Movie) {
        CLOSED.fetch_add(1, Ordering::Relaxed);
    }
    extern "system" fn dll_do_async(_: *mut Movie, _: *mut u32, _: i32) -> i32 {
        CALLS.fetch_add(1, Ordering::Relaxed);
        7
    }

    fn movie(frames: u32, open_flags: u32) -> Box<Movie> {
        Box::new(Movie {
            width: 1920,
            height: 1080,
            frames,
            frame_num: 1,
            last_frame_num: 0,
            frame_rate: 30,
            frame_rate_div: 1,
            read_error: 0,
            open_flags,
        })
    }

    // The wrappers' state is global, so all of it in one test.
    #[test]
    fn skips_movies_and_passes_the_rest_through() {
        let dll = "Bink2Scarlett.dll";
        // Off, other DLLs and exports that are not wrapped stay as they are.
        assert_eq!(wrap_with(Mode::Off, dll, "BinkWait", 0x1000), 0x1000);
        assert_eq!(wrap_with(Mode::All, "game.dll", "BinkWait", 0x1000), 0x1000);
        assert_eq!(wrap_with(Mode::All, dll, "BinkGetRects", 0x1000), 0x1000);

        for (name, original, wrapper) in [
            ("BinkWait", dll_wait as *const (), wait as *const ()),
            (
                "BinkNextFrame",
                dll_next as *const (),
                next_frame as *const (),
            ),
            ("BinkClose", dll_close as *const (), close as *const ()),
            (
                "BinkDoFrameAsyncMulti",
                dll_do_async as *const (),
                do_frame_async_multi as *const (),
            ),
        ] {
            assert_eq!(
                wrap_with(Mode::NotLooping, dll, name, original as usize),
                wrapper as usize
            );
        }
        // A second Bink DLL keeps its own exports.
        assert_eq!(
            wrap_with(Mode::NotLooping, "bink2other.dll", "BinkWait", 0x2000),
            0x2000
        );

        // A movie that plays once is on its last frame at its first wait,
        // and stays there; the DLL is not called until it is closed.
        let mut intro = movie(300, 0);
        let intro_ptr: *mut Movie = &mut *intro;
        assert_eq!(wait(intro_ptr), 0);
        assert_eq!((intro.frame_num, intro.last_frame_num), (300, 300));
        assert_eq!(do_frame_async_multi(intro_ptr, std::ptr::null_mut(), 0), 1);
        next_frame(intro_ptr);
        assert_eq!(intro.frame_num, 300);
        assert_eq!(CALLS.load(Ordering::Relaxed), 0);

        // A looping one plays.
        let mut menu = movie(120, WILL_LOOP);
        let menu_ptr: *mut Movie = &mut *menu;
        assert_eq!(wait(menu_ptr), 7);
        next_frame(menu_ptr);
        assert_eq!(menu.frame_num, 2);
        assert_eq!(CALLS.load(Ordering::Relaxed), 2);

        close(intro_ptr);
        close(menu_ptr);
        assert_eq!(CLOSED.load(Ordering::Relaxed), 2);
        assert!(movies().as_ref().unwrap().is_empty());

        // With `all`, looping movies are skipped too (decided per movie,
        // when it is first seen).
        wrap_with(Mode::All, dll, "BinkWait", dll_wait as *const () as usize);
        let mut menu = movie(120, WILL_LOOP);
        let menu_ptr: *mut Movie = &mut *menu;
        assert_eq!(wait(menu_ptr), 0);
        assert_eq!(menu.frame_num, 120);
        close(menu_ptr);
        // A null handle (a failed open) goes to the DLL.
        assert_eq!(wait(std::ptr::null_mut()), 7);
    }
}
