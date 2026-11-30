//! The key guide: a box in the lower right corner of what is shown that says
//! which key stands for which button of the pad and what it does, for whoever
//! learns the keys. Its rows come from [`key_guide`] (nothing is shown, and
//! nothing runs, before somebody calls that). F1 shows and hides it while one
//! of our windows has the focus (the key is looked at, never taken). With
//! `VICTORY_KEY_GUIDE=1` it is also shown for the first 15 s of rows, and
//! the title alone for 4 s after each change of it; `always` shows it until
//! F1 hides it. [`notice`] shows the title for 4 s unless it is `0`.
//!
//! Drawn as the numbers' panel is (`super::panel`): the box lies in a buffer
//! in the card's memory, made anew only when what it says or its size
//! changes (1.2 to 1.7 ms for a full one at 1440 lines, measured), and a
//! frame that shows it copies it onto the swap chain's buffer, and with frame
//! generation onto the title's UI layer. Hidden, a frame costs one look at a
//! flag. It is in every build, the panel only in those
//! with diagnostics.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Once, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_F1;

use super::dots::{BOX, CELL, NAME, RATE, VALUE, card_buffer, colours, copy_box, expand, key_pressed, put};
use super::{Host, HostList, transition};

/// A row: the pad's button, the key and what it does.
pub(super) type Entry = (String, String, String);

/// Shown by itself (`VICTORY_KEY_GUIDE=1`): the whole box at first, and the
/// title after a change.
const FIRST: Duration = Duration::from_secs(15);
const CHANGE: Duration = Duration::from_secs(4);
/// The box is not made anew for other rows more often than this.
const AGAIN: Duration = Duration::from_millis(100);
/// A box that could not be made is tried again after this.
const RETRY: Duration = Duration::from_secs(5);
/// How often the key is looked at.
const LOOK: Duration = Duration::from_millis(20);

/// Rows shown at most; with more of them a line of dots follows.
const ROWS: usize = 24;
/// Characters of a column at most (the button, the key, what it does), and
/// those between two.
const COLUMNS: [usize; 3] = [12, 18, 36];
const GAP: usize = 2;
/// Dots around the text, and of the rule below the title.
const RIM: u32 = 5;
const RULE: u32 = 5;
const MORE: &str = "...";

/// Pixels to a dot for a picture that high (2 from 720 lines on, 3 at 1440,
/// 4 at 2160).
fn scale(height: u32) -> u32 {
    match height {
        720..1440 => 2,
        _ => (height / 480).max(1),
    }
}

/// What is shown of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Form {
    Hidden,
    /// The title, a line.
    Title,
    Whole,
}

/// A time it is shown for, from the first frame that could show it on.
#[derive(Clone, Copy)]
enum Timed {
    Off,
    Due(Duration),
    Until(Instant),
}

impl Timed {
    fn running(&mut self, now: Instant) -> bool {
        match *self {
            Timed::Due(time) => {
                *self = Timed::Until(now + time);
                true
            }
            Timed::Until(end) if now < end => true,
            _ => {
                *self = Timed::Off;
                false
            }
        }
    }
}

/// What was given: one whole, so that no frame sees half of a change.
#[derive(Default)]
struct Text {
    title: String,
    rows: Vec<Entry>,
    /// Another one for every change of the two.
    version: u64,
}

/// What was given last, and whether it is shown.
struct State {
    text: Option<Arc<Text>>,
    /// Rows have come, ever.
    begun: bool,
    toggled: bool,
    /// F1 is the caller's.
    called: bool,
    whole: Timed,
    short: Timed,
}

impl State {
    fn empty(&self) -> bool {
        self.text.as_ref().is_none_or(|t| t.rows.is_empty())
    }

    fn form(&mut self, now: Instant) -> Form {
        if self.empty() {
            return Form::Hidden;
        }
        let (whole, short) = (self.whole.running(now), self.short.running(now));
        match (self.toggled || whole, short) {
            (true, _) => Form::Whole,
            (_, true) => Form::Title,
            _ => Form::Hidden,
        }
    }
}

pub(super) struct Guide {
    /// It may be shown: a frame looks at the state.
    maybe: AtomicBool,
    state: Mutex<State>,
}

impl Guide {
    const fn new() -> Guide {
        Guide {
            maybe: AtomicBool::new(false),
            state: Mutex::new(State {
                text: None,
                begun: false,
                toggled: false,
                called: false,
                whole: Timed::Off,
                short: Timed::Off,
            }),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Other rows or another title; `asked`: it shows itself.
    fn set(&self, title: &str, rows: &[Entry], asked: bool) {
        let mut s = self.state();
        let (old_title, old_rows, version) = s.text.as_ref().map_or(("", &[][..], 0), |t| (&t.title, &t.rows, t.version));
        let other_title = old_title != title;
        if !other_title && old_rows == rows {
            return;
        }
        let text = Arc::new(Text { title: title.to_owned(), rows: rows.to_vec(), version: version + 1 });
        if asked && !rows.is_empty() {
            if !s.begun {
                s.whole = Timed::Due(FIRST);
            } else if other_title {
                s.short = Timed::Due(CHANGE);
            }
        }
        s.begun |= !rows.is_empty();
        s.text = Some(text);
        self.maybe.store(true, Ordering::Release);
    }

    /// Shown from the first rows on, until the key is pressed.
    fn stay(&self) {
        self.state().toggled = true;
    }

    /// The title for a while, whoever asked for what.
    fn notice(&self) {
        let mut s = self.state();
        if s.empty() {
            return;
        }
        s.short = Timed::Due(CHANGE);
        self.maybe.store(true, Ordering::Release);
    }

    /// A menu of the caller's is shown, or no longer.
    fn menu(&self, open: bool) {
        let mut s = self.state();
        (s.called, s.toggled) = (true, open);
        (s.whole, s.short) = (Timed::Off, Timed::Off);
        self.maybe.store(true, Ordering::Release);
    }

    /// The key was pressed.
    fn press(&self, now: Instant) {
        let mut s = self.state();
        if s.empty() || s.called {
            return;
        }
        let on = s.form(now) != Form::Whole;
        s.toggled = on;
        if !on {
            (s.whole, s.short) = (Timed::Off, Timed::Off);
        }
        self.maybe.store(true, Ordering::Release);
    }
}

static GUIDE: Guide = Guide::new();

/// F1 was pressed since the last call, with one of our windows in front.
fn pressed(last: &AtomicBool) -> bool {
    #[cfg(test)]
    if tests::F1.swap(false, Ordering::Relaxed) {
        return true;
    }
    key_pressed(VK_F1, last)
}

/// `VICTORY_KEY_GUIDE` asks for the guide until F1 hides it.
fn always(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim().eq_ignore_ascii_case("always"))
}

/// `VICTORY_KEY_GUIDE` asks for the guide at first and the title at changes:
/// not `always` (hidden with F1, it stays so), and not `layout` (notices alone).
fn at_first(value: Option<&str>) -> bool {
    let layout = value.is_some_and(|v| v.trim().eq_ignore_ascii_case("layout"));
    value.is_some_and(|v| v.trim() != "0") && !layout && !always(value)
}

/// `VICTORY_KEY_GUIDE` leaves room for notices.
fn noticed(value: Option<&str>) -> bool {
    value.is_none_or(|v| v.trim() != "0")
}

/// See `victory_gpu::key_guide_notice`.
pub(crate) fn notice() {
    static NOTICED: OnceLock<bool> = OnceLock::new();
    if *NOTICED.get_or_init(|| noticed(std::env::var("VICTORY_KEY_GUIDE").ok().as_deref())) {
        GUIDE.notice();
    }
}

/// See `victory_gpu::key_guide_menu`.
pub(crate) fn menu(open: bool) {
    GUIDE.menu(open);
}

/// See `victory_gpu::key_guide`.
pub(crate) fn key_guide(title: &str, rows: &[Entry]) {
    static ASKED: OnceLock<bool> = OnceLock::new();
    let asked = *ASKED.get_or_init(|| {
        let value = std::env::var("VICTORY_KEY_GUIDE").ok();
        if always(value.as_deref()) {
            GUIDE.stay();
        }
        at_first(value.as_deref())
    });
    GUIDE.set(title, rows, asked);
    if rows.is_empty() {
        return;
    }
    // Looked at on a thread of its own: not on the presenting one, and a short
    // press is seen at any frame rate.
    static WATCHED: Once = Once::new();
    WATCHED.call_once(|| {
        let watch = || {
            let last = AtomicBool::new(false);
            loop {
                if pressed(&last) {
                    GUIDE.press(Instant::now());
                }
                std::thread::sleep(LOOK);
            }
        };
        if let Err(e) = std::thread::Builder::new().name("victory-keyguide".into()).spawn(watch) {
            tracing::warn!(error = %e, "the key guide's key is not looked at");
        }
    });
}

/// Mistakes the tests make on purpose, to see that they are found.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Plant {
    /// Other rows are not shown.
    Stale,
    /// Copied though hidden.
    Hidden,
    /// In the panel's corner.
    Corner,
    /// The keys are a row too low.
    Shifted,
}

#[cfg(not(test))]
fn planted(_: Plant) -> bool {
    false
}

#[cfg(test)]
thread_local! {
    static PLANTED: std::cell::Cell<Option<Plant>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn planted(plant: Plant) -> bool {
    PLANTED.get() == Some(plant)
}

/// `text`, of `most` characters at most.
fn cut(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        return text.to_owned();
    }
    let dots = ".".repeat(2.min(most));
    text.chars().take(most - dots.len()).chain(dots.chars()).collect()
}

/// A box's dots (a colour each, row by row), and how many there are across
/// and down.
#[derive(Debug, PartialEq)]
struct Drawn {
    dots: Vec<u8>,
    size: (u32, u32),
}

/// The box in dots, for `room` dots across and down, of which the first
/// `panel` (the upper left corner) are the panel's; none if it does not fit.
fn drawn(title: &str, rows: &[Entry], form: Form, room: (u32, u32), panel: (u32, u32)) -> Option<Drawn> {
    let most = (room.0.saturating_sub(2 * RIM) / CELL.0) as usize;
    let count = |s: &String| s.chars().count();
    let shown = if form == Form::Whole { &rows[..rows.len().min(ROWS)] } else { &[] };
    let widest = |of: fn(&Entry) -> &String, most: usize| shown.iter().map(|r| count(of(r))).max().unwrap_or(0).min(most);
    let mut columns = [widest(|r| &r.0, COLUMNS[0]), widest(|r| &r.1, COLUMNS[1]), widest(|r| &r.2, COLUMNS[2])];
    let whole = columns.iter().sum::<usize>() + 2 * GAP;
    // Where the picture is narrow what a key does is cut short first.
    columns[2] = columns[2].saturating_sub(whole.saturating_sub(most));
    let all = COLUMNS.iter().sum::<usize>() + 2 * GAP;
    let table = if shown.is_empty() { 0 } else { columns.iter().sum::<usize>() + 2 * GAP };
    let wide = title.chars().count().min(all).min(most).max(table).max(MORE.len());
    if wide > most {
        return None;
    }
    let width = wide as u32 * CELL.0 + 2 * RIM;
    // Beside the panel, or below it.
    let high = if width + panel.0 > room.0 { room.1.saturating_sub(panel.1) } else { room.1 };
    let fixed = 2 * RIM + CELL.1 + if form == Form::Whole { RULE } else { 0 };
    if high < fixed {
        return None;
    }
    let lines = ((high - fixed) / CELL.1) as usize;
    let rows_shown = match shown.len() {
        n if n == rows.len() && n <= lines => n,
        n => n.min(lines.saturating_sub(1)),
    };
    let more = form == Form::Whole && rows_shown < rows.len() && lines > 0;
    let height = fixed + (rows_shown as u32 + u32::from(more)) * CELL.1;
    let size = (width, height);
    let mut dots = vec![BOX; (width * height) as usize];
    let mut text = |text: &str, column: usize, y: u32, colour: u8| {
        put(&mut dots, size, RIM, text, (RIM + column as u32 * CELL.0, y), 1, colour);
    };
    text(&cut(title, wide), 0, RIM, RATE);
    let top = RIM + CELL.1 + RULE;
    for (i, (button, key, does)) in shown[..rows_shown].iter().enumerate() {
        let y = top + i as u32 * CELL.1;
        let low = if planted(Plant::Shifted) { CELL.1 } else { 0 };
        text(&cut(button, columns[0]), 0, y, NAME);
        text(&cut(key, columns[1]), columns[0] + GAP, y + low, VALUE);
        text(&cut(does, columns[2]), columns[0] + columns[1] + 2 * GAP, y, NAME);
    }
    if more {
        text(MORE, 0, top + rows_shown as u32 * CELL.1, NAME);
    }
    if form == Form::Whole {
        let rule = (RIM + CELL.1 + 1) * width;
        dots[(rule + RIM) as usize..(rule + width - RIM) as usize].fill(NAME);
    }
    Some(Drawn { dots, size })
}

/// What the numbers' panel takes of a picture that high, in pixels.
fn panel(_height: u32) -> (u32, u32) {
    #[cfg(feature = "diagnostics")]
    return super::panel::taken(_height);
    #[cfg(not(feature = "diagnostics"))]
    (0, 0)
}

/// What a box was made for: the picture's size and format, what is shown and
/// the rows' version.
#[derive(Clone, Copy, PartialEq)]
struct For {
    size: (u32, u32),
    format: DXGI_FORMAT,
    form: Form,
    version: u64,
}

/// A box in the card's memory.
struct Made {
    of: For,
    /// Where it lies, and how it does (none: it does not fit).
    card: Option<(ID3D12Resource, (u32, u32), u32)>,
    /// It is still to be copied from here.
    upload: Option<ID3D12Resource>,
}

// SAFETY: free-threaded resources, only used under the presenter's lock.
unsafe impl Send for Made {}

impl Made {
    fn new(host: &Host, text: &Text, of: For) -> Option<Made> {
        let scale = scale(of.size.1);
        let panel = panel(of.size.1);
        let panel = (panel.0.div_ceil(scale), panel.1.div_ceil(scale));
        let shades = colours(of.format)?;
        let room = (of.size.0 / scale, of.size.1 / scale);
        let Some(drawn) = drawn(&text.title, &text.rows, of.form, room, panel) else {
            return Some(Made { of, card: None, upload: None });
        };
        let size = (drawn.size.0 * scale, drawn.size.1 * scale);
        let pitch = (size.0 * shades[0].len() as u32).next_multiple_of(256);
        let bytes = u64::from(pitch) * u64::from(size.1);
        let (upload, mapped) = host.upload_buffer(bytes)?;
        // Straight into the mapping (and in order: it is slow to read). New
        // buffers for each text: making them is a small part (0.1 ms) of what it
        // costs, and the card may still read the old ones.
        expand(&drawn.dots, drawn.size, scale, &shades, pitch as usize, |at, row| {
            // SAFETY: a mapped upload buffer of all the rows, which nothing
            // reads yet.
            unsafe { std::ptr::copy_nonoverlapping(row.as_ptr(), mapped.add(at), row.len()) };
        });
        let card = card_buffer(host, bytes)?;
        Some(Made { of, card: Some((card, size, pitch)), upload: Some(upload) })
    }
}

/// A box for pictures of one format.
#[derive(Default)]
struct Spot {
    made: Option<Made>,
    /// It could not be made: not before this again.
    not_before: Option<Instant>,
}

impl Spot {
    /// The box that says `text` onto `picture` (made anew as needed): the
    /// copies recorded.
    fn onto(&mut self, text: &Text, host: &Host, list: &HostList, picture: &ID3D12Resource, of: For, now: Instant) -> u32 {
        // A frame in the air reads the old box: the lists that copy it keep it.
        if self.made.as_ref().is_none_or(|m| m.of != of) {
            if self.not_before.is_some_and(|t| now < t) {
                return 0;
            }
            self.made = Made::new(host, text, of);
            self.not_before = self.made.is_none().then(|| now + RETRY);
        }
        let Some(made) = &mut self.made else {
            static ONCE: Once = Once::new();
            ONCE.call_once(|| {
                tracing::warn!(size = ?of.size, format = of.format.0, "the key guide's box could not be made; tried again every {} s (said once)", RETRY.as_secs());
            });
            return 0;
        };
        let Some((card, size, pitch)) = &made.card else { return 0 };
        let at = match planted(Plant::Corner) {
            true => (0, 0),
            false => (of.size.0 - size.0, of.size.1 - size.1),
        };
        // SAFETY: an open list and live resources, kept by it; the box lies
        // within both.
        unsafe {
            if let Some(upload) = made.upload.take() {
                list.list.CopyResource(card, &upload);
                list.list.ResourceBarrier(&[transition(card, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                list.keep(&upload);
            }
            copy_box(&list.list, card, of.format, *size, *pitch, picture, at, of.size);
        }
        list.keep(card);
        1
    }
}

/// A presenter's boxes.
#[derive(Default)]
pub(super) struct Boxes {
    /// What is shown now, as what and since when: one for all pictures of a
    /// frame.
    said: Option<(Arc<Text>, Form, Instant)>,
    back: Spot,
    /// For the title's UI layer under frame generation, where its format is
    /// not the swap chain's.
    #[cfg(feature = "diagnostics")]
    over: Spot,
}

impl Boxes {
    /// Records the copy of the box, if it is shown, onto `back`, a buffer of
    /// the swap chain of that size and format in the state to be copied into,
    /// and onto the title's UI layer, as the panel's (`super::panel`).
    pub(super) fn draw(&mut self, host: &Host, list: &HostList, back: &ID3D12Resource, size: (u32, u32), format: DXGI_FORMAT) {
        if GUIDE.maybe.load(Ordering::Acquire) {
            self.draw_of(&GUIDE, host, list, back, size, format, Instant::now());
        }
    }

    /// What `guide` says in this frame, if it is shown. Other rows alone may
    /// wait a moment.
    fn say(&mut self, guide: &Guide, now: Instant) -> Option<(Arc<Text>, Form)> {
        let mut s = guide.state();
        let mut form = s.form(now);
        if form == Form::Hidden {
            guide.maybe.store(false, Ordering::Release);
            self.said = None;
            if !planted(Plant::Hidden) || s.empty() {
                return None;
            }
            form = Form::Whole;
        }
        let text = s.text.as_ref()?;
        let stays = self.said.as_ref().is_some_and(|(said, as_what, since)| {
            *as_what == form
                && (said.version == text.version || planted(Plant::Stale) || now.saturating_duration_since(*since) < AGAIN)
        });
        if !stays {
            self.said = Some((text.clone(), form, now));
        }
        self.said.as_ref().map(|(text, form, _)| (text.clone(), *form))
    }

    /// The copies it recorded.
    #[allow(clippy::too_many_arguments)]
    fn draw_of(
        &mut self,
        guide: &Guide,
        host: &Host,
        list: &HostList,
        back: &ID3D12Resource,
        size: (u32, u32),
        format: DXGI_FORMAT,
        now: Instant,
    ) -> u32 {
        if !guide.maybe.load(Ordering::Acquire) && !planted(Plant::Hidden) {
            return 0;
        }
        let Some((text, form)) = self.say(guide, now) else { return 0 };
        // Not the title's: the frame recorder leaves it out.
        #[cfg(feature = "diagnostics")]
        let _ours = crate::replay::record::unrecorded();
        let of = For { size, format, form, version: text.version };
        let copies = self.back.onto(&text, host, list, back, of, now);
        #[cfg(feature = "diagnostics")]
        return copies + self.draw_over(&text, host, list, of, now);
        #[cfg(not(feature = "diagnostics"))]
        copies
    }

    /// Onto the title's UI layer, if one waits for this present. (Where no
    /// present takes it, it is left for a later one with the title's UI in
    /// it and the box over that: as old as each other, and gone with the next
    /// copy.)
    #[cfg(feature = "diagnostics")]
    fn draw_over(&mut self, text: &Text, host: &Host, list: &HostList, of: For, now: Instant) -> u32 {
        #[cfg(test)]
        let layer = tests::UI_LAYER.with(|layer| layer.borrow().clone());
        #[cfg(not(test))]
        let layer = None;
        let Some((layer, read)) = layer.or_else(|| crate::framegen::ui_layer_ahead([of.size.0, of.size.1])) else { return 0 };
        let format = DXGI_FORMAT_R8G8B8A8_UNORM;
        let spot = if of.format == format { &mut self.back } else { &mut self.over };
        // SAFETY: an open list; the layer is live and in `read` between
        // the lists that use it.
        unsafe { list.list.ResourceBarrier(&[transition(&layer, read, D3D12_RESOURCE_STATE_COPY_DEST)]) };
        let copies = spot.onto(text, host, list, &layer, For { format, ..of }, now);
        // SAFETY: as above.
        unsafe { list.list.ResourceBarrier(&[transition(&layer, D3D12_RESOURCE_STATE_COPY_DEST, read)]) };
        list.keep(&layer);
        copies
    }
}

#[cfg(test)]
mod tests {
    fn card() -> Option<&'static Host> {
        let host = super::super::host();
        let wanted = std::env::var_os("VICTORY_TEST_ANY_ADAPTER").is_some_and(|v| v == "1");
        assert!(host.is_some() || !wanted, "no host device: the test would check nothing");
        host
    }
    use super::super::dots::{GLYPH, glyph};
    use super::*;

    #[cfg(feature = "diagnostics")]
    thread_local! {
        pub(super) static UI_LAYER: std::cell::RefCell<Option<(ID3D12Resource, D3D12_RESOURCE_STATES)>> = const { std::cell::RefCell::new(None) };
    }

    const COLUMN_GAP: &str = "  ";

    /// Set: the watched key was pressed.
    pub(super) static F1: AtomicBool = AtomicBool::new(false);

    fn entry(a: &str, b: &str, c: &str) -> Entry {
        (a.into(), b.into(), c.into())
    }

    fn some_rows() -> Vec<Entry> {
        vec![
            entry("RB", "Q", "Throw"),
            entry("D-pad right", "E", "Next weapon (hold: wheel)"),
            entry("L3", "Ctrl", "Crouch"),
            entry("View", "V", "Camera"),
        ]
    }

    fn many(n: usize) -> Vec<Entry> {
        (0..n).map(|i| entry(&format!("B{i}"), &format!("K{i}"), &format!("DOES {i}"))).collect()
    }

    /// The lines a whole box says, as read back.
    fn lines(title: &str, rows: &[Entry]) -> Vec<String> {
        let wide = |of: fn(&Entry) -> &String| rows.iter().take(ROWS).map(|r| of(r).len()).max().unwrap_or(0);
        let (a, b) = (wide(|r| &r.0), wide(|r| &r.1));
        let row = |r: &Entry| format!("{:a$}{COLUMN_GAP}{:b$}{COLUMN_GAP}{}", r.0, r.1, r.2).to_uppercase();
        let mut out = vec![title.to_uppercase()];
        out.extend(rows.iter().take(ROWS).map(|r| row(r).trim_end().to_owned()));
        if rows.len() > ROWS {
            out.push(MORE.into());
        }
        out
    }

    /// What lies on a picture: where, and what it says.
    #[derive(Debug, PartialEq)]
    struct Seen {
        left: usize,
        top: usize,
        right: usize,
        bottom: usize,
        lines: Vec<String>,
    }

    /// Reads the box on a picture of `size`: what is not `before` there. Its
    /// corner pixel is the box's colour, every other colour text.
    fn seen(picture: &[u32], before: &[u32], (width, height): (usize, usize)) -> Option<Seen> {
        let differs = |x: usize, y: usize| picture[y * width + x] != before[y * width + x];
        let (mut left, mut top, mut right, mut bottom) = (width, height, 0, 0);
        for y in 0..height {
            for x in 0..width {
                if differs(x, y) {
                    (left, top, right, bottom) = (left.min(x), top.min(y), right.max(x + 1), bottom.max(y + 1));
                }
            }
        }
        if right == 0 {
            return None;
        }
        let k = scale(height as u32) as usize;
        let ground = picture[top * width + left];
        let dot = |x: usize, y: usize| {
            let (x, y) = (left + x * k, top + y * k);
            let lit = x < right && y < bottom && picture[y * width + x] != ground;
            // All of a dot's pixels are alike.
            for i in 0..k * k {
                let (px, py) = (x + i % k, y + i / k);
                if px < right && py < bottom {
                    assert_eq!(picture[py * width + px] != ground, lit, "a dot is torn at {px}, {py}");
                }
            }
            lit
        };
        let letter = |x: usize, y: usize| {
            let bits: [u8; 7] = std::array::from_fn(|gy| (0..GLYPH.0 as usize).fold(0, |n, gx| n << 1 | u8::from(dot(x + gx, y + gy))));
            (b' '..=b'_').find(|c| glyph(*c) == bits).map_or('?', char::from)
        };
        let rim = RIM as usize;
        let cells = ((right - left) / k - 2 * rim) / CELL.0 as usize;
        let count = ((bottom - top) / k - 2 * rim) / CELL.1 as usize;
        let lines = (0..count)
            .map(|i| {
                let y = rim + i * CELL.1 as usize + if i > 0 { RULE as usize } else { 0 };
                let line: String = (0..cells).map(|c| letter(rim + c * CELL.0 as usize, y)).collect();
                line.trim_end().to_owned()
            })
            .collect();
        Some(Seen { left, top, right, bottom, lines })
    }

    fn row_pitch(width: u32) -> u32 {
        (width * 4).next_multiple_of(256)
    }

    /// A picture of its own on the card, filled in `list` and left to be
    /// copied into, and what is in it.
    fn picture(host: &Host, list: &HostList, (width, height): (u32, u32), format: DXGI_FORMAT) -> (ID3D12Resource, Vec<u32>) {
        let pitch = row_pitch(width);
        let bytes = u64::from(pitch) * u64::from(height);
        let (from, filled) = host.upload_buffer(bytes).expect("a buffer");
        let mut before = Vec::new();
        let mut padded = Vec::new();
        for y in 0..height {
            for x in 0..pitch / 4 {
                let pixel = 0x4080_C001 ^ (x & 0xFF) << 8 ^ (y & 0xFF) << 16;
                padded.push(pixel);
                if x < width {
                    before.push(pixel);
                }
            }
        }
        // SAFETY: a mapping of `bytes` bytes; a plain creation; an open list
        // that keeps both.
        unsafe {
            std::ptr::copy_nonoverlapping(padded.as_ptr().cast::<u8>(), filled, bytes as usize);
            let mut texture: Option<ID3D12Resource> = None;
            host.device
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                        Width: u64::from(width),
                        Height: height,
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        Format: format,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        ..Default::default()
                    },
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                    &mut texture,
                )
                .expect("a texture");
            let texture = texture.expect("a texture");
            copy_box(&list.list, &from, format, (width, height), pitch, &texture, (0, 0), (width, height));
            list.keep(&from);
            list.keep(&texture);
            (texture, before)
        }
    }

    /// Records the copy of `texture`, in `state`, into a buffer.
    fn copied_back(host: &Host, list: &HostList, texture: &ID3D12Resource, state: D3D12_RESOURCE_STATES, (width, height): (u32, u32), format: DXGI_FORMAT) -> ID3D12Resource {
        let pitch = row_pitch(width);
        let back = host.read_back_buffer(u64::from(pitch) * u64::from(height)).expect("a buffer");
        // SAFETY: an open list that keeps both; the locations borrow them.
        unsafe {
            list.list.ResourceBarrier(&[transition(texture, state, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            let source = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(texture),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&back),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: format, Width: width, Height: height, Depth: 1, RowPitch: pitch },
                    },
                },
            };
            list.list.CopyTextureRegion(&to, 0, 0, 0, &source, None);
            list.list.ResourceBarrier(&[transition(texture, D3D12_RESOURCE_STATE_COPY_SOURCE, state)]);
        }
        list.keep(texture);
        list.keep(&back);
        back
    }

    /// The pixels in a buffer of [`copied_back`], once the card has run it.
    fn pixels(back: &ID3D12Resource, (width, height): (u32, u32)) -> Vec<u32> {
        let pitch = row_pitch(width) as usize / 4;
        let mut data = std::ptr::null_mut();
        // SAFETY: a mapping of the rows' bytes, read before it ends.
        unsafe {
            back.Map(0, None, Some(&mut data)).expect("mapped");
            let read = std::slice::from_raw_parts(data.cast::<u32>(), pitch * height as usize);
            let picture = read.chunks(pitch).flat_map(|row| &row[..width as usize]).copied().collect();
            back.Unmap(0, None);
            picture
        }
    }

    fn run(host: &Host, list: &HostList) {
        list.close();
        host.execute(&[list]);
        super::super::settle_now(super::super::WHY_SYNC);
    }

    /// A picture of its own on the card, with the guide drawn onto it: the
    /// copies recorded, what it was before, and what it is.
    fn frame(host: &Host, boxes: &mut Boxes, guide: &Guide, size: (u32, u32), format: DXGI_FORMAT, now: Instant) -> (u32, Vec<u32>, Vec<u32>) {
        let list = host.new_list().expect("a host list");
        let (texture, before) = picture(host, &list, size, format);
        let copies = boxes.draw_of(guide, host, &list, &texture, size, format, now);
        let back = copied_back(host, &list, &texture, D3D12_RESOURCE_STATE_COPY_DEST, size, format);
        run(host, &list);
        (copies, before, pixels(&back, size))
    }

    /// The whole way on the card at one size: hidden, shown, other rows,
    /// hidden again. What is wrong, if something is.
    fn walk(host: &Host, size: (u32, u32), format: DXGI_FORMAT) -> Result<(), String> {
        let whole = (size.0 as usize, size.1 as usize);
        let guide = Guide::new();
        let mut boxes = Boxes::default();
        let mut now = Instant::now();
        let check = |what: &str, boxes: &mut Boxes, now: Instant, wanted: Option<Vec<String>>| {
            let (copies, before, picture) = frame(host, boxes, &guide, size, format, now);
            let found = seen(&picture, &before, whole);
            if copies != u32::from(wanted.is_some()) {
                return Err(format!("{what}: {copies} copies"));
            }
            let Some(wanted) = wanted else {
                return if found.is_none() { Ok(()) } else { Err(format!("{what}: {found:?}")) };
            };
            let Some(found) = found else { return Err(format!("{what}: nothing is there")) };
            if (found.right, found.bottom) != whole {
                return Err(format!("{what}: not in its corner: {found:?}"));
            }
            let panel = panel(size.1);
            if found.left < panel.0 as usize && found.top < panel.1 as usize {
                return Err(format!("{what}: over the panel: {found:?}"));
            }
            if found.lines != wanted { Err(format!("{what}: {:?} and not {wanted:?}", found.lines)) } else { Ok(()) }
        };
        check("nothing given", &mut boxes, now, None)?;
        let rows = some_rows();
        guide.set("Keyboard and mouse", &rows, false);
        check("given, not asked for", &mut boxes, now, None)?;
        check("no box was made", &mut boxes, now, None)?;
        if boxes.back.made.is_some() && !planted(Plant::Hidden) {
            return Err("hidden, and a box was made".into());
        }
        guide.press(now);
        check("the key was pressed", &mut boxes, now, Some(lines("Keyboard and mouse", &rows)))?;
        check("the frame after", &mut boxes, now, Some(lines("Keyboard and mouse", &rows)))?;
        // Other rows, more of them than it shows.
        let more = many(ROWS + 3);
        guide.set("On foot", &more, false);
        check("a moment: as it was", &mut boxes, now, Some(lines("Keyboard and mouse", &rows)))?;
        now += AGAIN;
        check("other rows", &mut boxes, now, Some(lines("On foot", &more)))?;
        guide.press(now);
        check("pressed again", &mut boxes, now, None)?;
        // Shown by itself, the title alone.
        guide.set("In a car", &more, true);
        check("another title", &mut boxes, now, Some(vec!["IN A CAR".into()]))?;
        now += CHANGE;
        check("4 s later", &mut boxes, now, None)
    }

    /// On the card: the box is where it belongs and says what it was given,
    /// at the sizes and formats of a swap chain.
    #[test]
    fn the_guide_is_drawn_on_the_card() {
        let Some(host) = card() else { return };
        for size in [(1280, 720), (1920, 1080), (2560, 1440)] {
            walk(host, size, DXGI_FORMAT_R8G8B8A8_UNORM).unwrap_or_else(|e| panic!("{size:?}: {e}"));
        }
        for format in [DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R10G10B10A2_UNORM] {
            walk(host, (1920, 1080), format).unwrap_or_else(|e| panic!("{format:?}: {e}"));
        }
    }

    /// A menu of the caller's shows it, and F1 is the caller's from then on.
    #[test]
    fn a_callers_menu_shows_and_hides_it_and_the_key_does_not() {
        let guide = Guide::new();
        guide.set("a", &[("A".into(), "B".into(), "C".into())], false);
        let now = Instant::now();
        guide.press(now);
        assert!(guide.state().form(now) == Form::Whole, "before: the key");
        guide.menu(true);
        guide.press(now);
        assert!(guide.state().form(now) == Form::Whole);
        guide.menu(false);
        assert!(guide.state().form(now) == Form::Hidden);
        guide.press(now);
        assert!(guide.state().form(now) == Form::Hidden);
    }

    /// Each planted mistake is found by the same walk.
    #[test]
    fn planted_mistakes_are_found_on_the_card() {
        let Some(host) = card() else { return };
        for plant in [Plant::Stale, Plant::Hidden, Plant::Corner, Plant::Shifted] {
            PLANTED.set(Some(plant));
            let found = walk(host, (1920, 1080), DXGI_FORMAT_R8G8B8A8_UNORM);
            PLANTED.set(None);
            println!("{plant:?}: {found:?}");
            assert!(found.is_err(), "{plant:?} was not found");
        }
    }

    /// The colours are the shades: the title's, keys white, the rest dim.
    #[test]
    fn keys_are_the_brightest_on_the_card() {
        let Some(host) = card() else { return };
        let guide = Guide::new();
        let now = Instant::now();
        guide.set("T", &[entry("I", "I", "I")], true);
        let (_, _, picture) = frame(host, &mut Boxes::default(), &guide, (1920, 1080), DXGI_FORMAT_R8G8B8A8_UNORM, now);
        let shades = colours(DXGI_FORMAT_R8G8B8A8_UNORM).unwrap();
        let shade = |n: u8| u32::from_le_bytes(shades[usize::from(n)][..].try_into().unwrap());
        // One letter a column, two spaces between: 7 cells wide; its rows are
        // the title's, a rule and one more.
        let (width, height) = (2 * (7 * CELL.0 + 2 * RIM), 2 * (2 * CELL.1 + RULE + 2 * RIM));
        let at = |column: u32, y: u32| {
            let (x, y) = (1920 - width + 2 * (RIM + column * CELL.0 + 2), 1080 - height + 2 * y);
            picture[(y * 1920 + x) as usize]
        };
        assert_eq!(at(0, RIM), shade(RATE), "the title");
        let row = RIM + CELL.1 + RULE;
        assert_eq!((at(0, row), at(3, row), at(6, row)), (shade(NAME), shade(VALUE), shade(NAME)));
    }

    #[test]
    fn it_shows_itself_only_when_asked_and_for_its_times() {
        let (guide, t) = (Guide::new(), Instant::now());
        let form = |after: u64| guide.state().form(t + Duration::from_secs(after));
        guide.set("PAD", &[], true);
        assert_eq!(form(0), Form::Hidden);
        guide.press(t);
        guide.set("PAD", &some_rows(), true);
        // 15 s from the first frame on, however late that is.
        assert_eq!((form(100), form(114), form(115)), (Form::Whole, Form::Whole, Form::Hidden));
        // Other rows alone show nothing; another title shows itself for 4 s.
        guide.set("PAD", &many(3), true);
        assert_eq!(form(116), Form::Hidden);
        guide.set("KEYS", &many(3), true);
        assert_eq!((form(120), form(123), form(124)), (Form::Title, Form::Title, Form::Hidden));
        // The key: the whole box until it is pressed again, which ends the times too.
        guide.set("PAD", &many(3), true);
        assert_eq!(form(130), Form::Title);
        guide.press(t + Duration::from_secs(131));
        assert_eq!((form(131), form(1000)), (Form::Whole, Form::Whole));
        guide.press(t + Duration::from_secs(1000));
        assert_eq!(form(1000), Form::Hidden);
        // Not asked: only the key.
        let guide = Guide::new();
        guide.set("PAD", &some_rows(), false);
        guide.set("KEYS", &some_rows(), false);
        assert_eq!(guide.state().form(t), Form::Hidden);
        guide.press(t);
        assert_eq!(guide.state().form(t), Form::Whole);
        // Always: from the first rows until the key, which then works as ever.
        let stays = Guide::new();
        stays.stay();
        assert_eq!(stays.state().form(t), Form::Hidden);
        stays.set("PAD", &some_rows(), false);
        let late = t + Duration::from_secs(5000);
        assert_eq!(stays.state().form(late), Form::Whole);
        stays.press(late);
        assert_eq!(stays.state().form(late), Form::Hidden);
        stays.set("KEYS", &some_rows(), false);
        assert_eq!(stays.state().form(late), Form::Hidden);
        stays.press(late);
        assert_eq!(stays.state().form(late), Form::Whole);
        assert!(always(Some(" Always")) && !always(Some("1")) && !always(None));
        // The same again is no change.
        let version = guide.state().text.as_ref().unwrap().version;
        guide.set("KEYS", &some_rows(), true);
        assert_eq!(guide.state().text.as_ref().unwrap().version, version);
    }

    #[test]
    fn a_notice_is_the_title_for_its_time() {
        let (guide, t) = (Guide::new(), Instant::now());
        let form = |after: u64| guide.state().form(t + Duration::from_secs(after));
        // Nothing to say yet.
        guide.notice();
        guide.set("FOOT", &some_rows(), false);
        assert_eq!(form(0), Form::Hidden);
        // Shown though nobody asked for titles, and again each time.
        for at in [10, 12, 50] {
            guide.maybe.store(false, Ordering::Relaxed);
            guide.notice();
            assert!(guide.maybe.load(Ordering::Relaxed), "a frame looks");
            assert_eq!(form(at), Form::Title);
        }
        assert_eq!((form(53), form(54)), (Form::Title, Form::Hidden));
        // The whole guide says it already, and goes with the key alone.
        guide.press(t + Duration::from_secs(60));
        guide.notice();
        assert_eq!((form(60), form(100)), (Form::Whole, Form::Whole));
        guide.press(t + Duration::from_secs(100));
        assert_eq!(form(100), Form::Hidden);
        // Also after a guide that was always shown was hidden.
        guide.notice();
        assert_eq!(form(101), Form::Title);
        guide.set("FOOT", &[], false);
        assert_eq!(form(101), Form::Hidden);
        assert!(noticed(None) && noticed(Some("1")) && noticed(Some("always")) && noticed(Some("")));
        let first = [None, Some("0"), Some(" 0"), Some("always"), Some("Layout"), Some("1")].map(at_first);
        assert_eq!(first, [false, false, false, false, false, true]);
        assert!(noticed(Some("layout")));
        assert!(!noticed(Some("0")) && !noticed(Some(" 0 ")));
    }

    #[test]
    fn it_fits_beside_or_below_the_panel() {
        // Cut to the height there is, with the line of dots.
        let of = |room, panel| drawn("T", &many(30), Form::Whole, room, panel);
        let fixed = 2 * RIM + CELL.1 + RULE;
        let full = of((1000, 1000), (200, 200)).unwrap().size;
        assert_eq!(full.1, fixed + (ROWS as u32 + 1) * CELL.1);
        // Beside the panel it may be as high as the picture, else not.
        assert_eq!(of((full.0 + 200, full.1), (200, 200)).unwrap().size.1, full.1);
        let narrow = of((full.0 + 199, full.1), (200, 200)).unwrap().size;
        assert!(narrow.1 + 200 <= full.1 && narrow.1 > fixed, "{narrow:?}");
        // Long texts are cut, and no room is no box.
        let long = [entry(&"a".repeat(50), &"b".repeat(50), &"c".repeat(99))];
        let wide = drawn(&"t".repeat(200), &long, Form::Whole, (1000, 1000), (0, 0)).unwrap().size;
        assert_eq!(wide.0, (COLUMNS.iter().sum::<usize>() + 2 * GAP) as u32 * CELL.0 + 2 * RIM);
        assert!(drawn("T", &long, Form::Whole, (250, 1000), (0, 0)).unwrap().size.0 <= 250);
        assert_eq!(of((20, 20), (0, 0)), None);
        // Every room gives a box that fits it and stays off the panel, or none.
        for (w, h) in (0..400).step_by(13).flat_map(|w| (0..300).step_by(7).map(move |h| (w, h))) {
            for form in [Form::Title, Form::Whole] {
                if let Some(d) = drawn("KEYBOARD", &many(30), form, (w, h), (100, 90)) {
                    assert!(d.size.0 <= w && d.size.1 <= h, "{w} {h} {:?}", d.size);
                    assert!(d.size.0 + 100 <= w || d.size.1 + 90 <= h, "{w} {h} {:?}", d.size);
                }
            }
        }
        assert_eq!(cut("abcdef", 4), "ab..");
        assert_eq!(scale(1080), 2);
        assert_eq!(scale(1440), 3);
        assert_eq!([480, 719, 720, 900, 2160].map(scale), [1, 1, 2, 2, 4]);
        // A title longer than the picture is wide is cut.
        let title = drawn(&"t".repeat(70), &some_rows(), Form::Title, (250, 200), (0, 0)).unwrap().size;
        assert_eq!(title, (40 * CELL.0 + 2 * RIM, CELL.1 + 2 * RIM));
    }

    /// A box that cannot be made is tried again, not at each frame.
    #[test]
    fn a_box_that_was_not_made_comes_later_on_the_card() {
        let Some(host) = card() else { return };
        let (guide, size, now) = (Guide::new(), (1280, 720), Instant::now());
        let mut boxes = Boxes::default();
        guide.set("T", &some_rows(), false);
        guide.press(now);
        let mut copies = |format, after| frame(host, &mut boxes, &guide, size, format, now + after).0;
        let (bad, good) = (DXGI_FORMAT_R32_UINT, DXGI_FORMAT_R8G8B8A8_UNORM);
        assert_eq!(copies(bad, Duration::ZERO), 0);
        assert_eq!(copies(good, RETRY / 2), 0);
        assert_eq!(copies(good, RETRY), 1);
    }

    /// The whole way from `key_guide` and the key's thread to the swap
    /// chain's buffer, in a window that is never shown.
    #[test]
    fn what_key_guide_is_given_is_presented_on_the_card() {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_OVERLAPPED};
        use windows::core::w;
        let Some(host) = card() else { return };
        let (size, format) = ((1280, 720), DXGI_FORMAT_R8G8B8A8_UNORM);
        // SAFETY: a plain window of a class of the system's, not shown.
        let window = unsafe {
            CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WS_OVERLAPPED, 0, 0, 1280, 720, None, None, None, None)
        }
        .expect("a window");
        let presenter = host.presenter_on(window, size.0, size.1, format).expect("a swap chain");
        *host.presenter.lock().unwrap() = Some(presenter);
        let list = host.new_list().expect("a host list");
        let (texture, before) = picture(host, &list, size, format);
        // SAFETY: an open list and a live texture.
        unsafe { list.list.ResourceBarrier(&[transition(&texture, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]) };
        run(host, &list);
        let shown = |frame: u64| {
            let back: ID3D12Resource = {
                let presenter = host.presenter.lock().unwrap();
                let chain = &presenter.as_ref().unwrap().swap_chain;
                // SAFETY: a live swap chain.
                unsafe { chain.GetBuffer(chain.GetCurrentBackBufferIndex()) }.expect("a buffer")
            };
            assert!(host.present(&texture, D3D12_RESOURCE_STATE_COPY_SOURCE.0 as u32, frame).is_some(), "not presented");
            super::super::settle_now(super::super::WHY_SYNC);
            let list = host.new_list().expect("a host list");
            let read = copied_back(host, &list, &back, D3D12_RESOURCE_STATE_PRESENT, size, format);
            run(host, &list);
            seen(&pixels(&read, size), &before, (size.0 as usize, size.1 as usize))
        };
        assert_eq!(shown(1), None, "nothing given");
        let keys = some_rows();
        crate::key_guide("Keyboard and mouse", &keys);
        assert_eq!(shown(2), None, "given, not asked for");
        crate::key_guide_notice();
        assert_eq!(shown(3).expect("a notice").lines, ["KEYBOARD AND MOUSE"]);
        F1.store(true, Ordering::Relaxed);
        let until = Instant::now() + Duration::from_secs(5);
        while !GUIDE.state().toggled && Instant::now() < until {
            std::thread::sleep(LOOK);
        }
        let found = shown(4).expect("the key was pressed");
        assert_eq!(found.lines, lines("Keyboard and mouse", &keys));
        assert_eq!((found.right, found.bottom), (1280, 720));
        // Another device is used: the guide changes with it.
        let pad = [entry("RB", "", "Throw"), entry("A", "", "Run")];
        std::thread::sleep(AGAIN);
        crate::key_guide("Controller", &pad);
        assert_eq!(shown(5).expect("still shown").lines, lines("Controller", &pad));
        crate::key_guide("Controller", &[]);
        assert_eq!(shown(6), None, "no rows");
        super::super::settle_now(super::super::WHY_SYNC);
        *host.presenter.lock().unwrap() = None;
        // SAFETY: the window made above, on this thread; its swap chain is gone.
        unsafe { DestroyWindow(window) }.expect("destroyed");
    }

    /// Under frame generation the box is on the title's UI layer too, and
    /// both always say the same.
    #[cfg(feature = "diagnostics")]
    #[test]
    fn the_guide_is_on_the_ui_layer_on_the_card() {
        let Some(host) = card() else { return };
        let size = (1280, 720);
        let layer_format = DXGI_FORMAT_R8G8B8A8_UNORM;
        for format in [layer_format, DXGI_FORMAT_B8G8R8A8_UNORM] {
            let (guide, mut boxes, mut now) = (Guide::new(), Boxes::default(), Instant::now());
            // The copies, and what is on the picture and the layer.
            let mut frame = |now: Instant, with_layer: bool| {
                let list = host.new_list().expect("a host list");
                let (back, before) = picture(host, &list, size, format);
                let layer = with_layer.then(|| {
                    let (ui, _) = picture(host, &list, size, layer_format);
                    let state = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE
                        | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
                    // SAFETY: an open list and a live texture.
                    unsafe { list.list.ResourceBarrier(&[transition(&ui, D3D12_RESOURCE_STATE_COPY_DEST, state)]) };
                    (ui, state)
                });
                UI_LAYER.with(|slot| slot.replace(layer.clone()));
                let copies = boxes.draw_of(&guide, host, &list, &back, size, format, now);
                UI_LAYER.with(|slot| slot.replace(None));
                let back = copied_back(host, &list, &back, D3D12_RESOURCE_STATE_COPY_DEST, size, format);
                let layer = layer.map(|(ui, state)| copied_back(host, &list, &ui, state, size, layer_format));
                run(host, &list);
                list.reset();
                let say = |b: &ID3D12Resource| seen(&pixels(b, size), &before, (size.0 as usize, size.1 as usize)).map(|s| s.lines);
                (copies, say(&back), say(layer.as_ref().unwrap_or(&back)))
            };
            assert_eq!(frame(now, true), (0, None, None));
            let (old, new) = (some_rows(), many(9));
            let (old_lines, new_lines) = (Some(lines("ON FOOT", &old)), Some(lines("IN A CAR", &new)));
            guide.set("On foot", &old, false);
            guide.press(now);
            assert_eq!(frame(now, true), (2, old_lines.clone(), old_lines.clone()));
            // Text changes while no layer waits for some frames, and one does
            // again a moment later.
            guide.set("In a car", &new, false);
            now += AGAIN / 2;
            assert_eq!(frame(now, false), (1, old_lines.clone(), old_lines.clone()));
            assert_eq!(frame(now, true), (2, old_lines.clone(), old_lines));
            now += AGAIN / 2;
            assert_eq!(frame(now, false), (1, new_lines.clone(), new_lines.clone()));
            assert_eq!(frame(now, true), (2, new_lines.clone(), new_lines));
            guide.press(now);
            assert_eq!(frame(now, true), (0, None, None));
        }
    }
}
