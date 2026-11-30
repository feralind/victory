use std::sync::{Arc, Mutex};

use super::super::kbm::{Bindings, MouseSettings};
use super::super::{B, MENU, RIGHT_STICK};
use super::*;

const ESC: u8 = 0x1B;
const F2: u8 = 0x71;
const WINDOW: usize = 7;
const PICTURE: Rect = (100, 200, 1380, 920);
const MIDDLE: (i32, i32) = (740, 560);

struct World {
    /// In front, with a picture.
    front: Option<(usize, Rect)>,
    /// Lying over the picture.
    covered: bool,
    cursor: Option<(i32, i32)>,
    mouse: [bool; 5],
    raw: Option<(i32, i32)>,
    raw_failed: bool,
    wheel: i32,
    can_place: bool,
    places: u32,
    clip: Option<Rect>,
    hidden: bool,
    hides: Vec<(bool, Option<usize>)>,
    layers: Vec<&'static str>,
    guides: Vec<(String, Vec<Row>)>,
    /// The title of each notice.
    notices: Vec<String>,
    kept: Vec<u32>,
    menus: Vec<bool>,
    keys_file: Option<String>,
    written: bool,
    file: Option<&'static str>,
    pad: Option<PadState>,
    now: Duration,
}

struct Fake(Arc<Mutex<World>>);

impl Desk for Fake {
    fn window(&mut self) -> Option<(usize, Rect)> {
        self.0.lock().unwrap().front
    }
    fn cursor(&mut self) -> Option<(i32, i32)> {
        self.0.lock().unwrap().cursor
    }
    fn over(&mut self, window: usize, _: (i32, i32)) -> bool {
        assert_eq!(window, WINDOW);
        !self.0.lock().unwrap().covered
    }
    fn mouse(&mut self) -> [bool; 5] {
        self.0.lock().unwrap().mouse
    }
    fn raw(&mut self) -> Option<(i32, i32)> {
        self.0.lock().unwrap().raw.take()
    }
    fn raw_failed(&mut self) -> bool {
        self.0.lock().unwrap().raw_failed
    }
    fn wheel(&mut self) -> i32 {
        std::mem::take(&mut self.0.lock().unwrap().wheel)
    }
    fn place(&mut self, at: (i32, i32)) -> Option<(i32, i32)> {
        let mut world = self.0.lock().unwrap();
        world.places += 1;
        if !world.can_place {
            return None;
        }
        world.cursor = Some(at);
        world.cursor
    }
    fn clip(&mut self) -> Option<Rect> {
        self.0.lock().unwrap().clip
    }
    fn set_clip(&mut self, to: Option<Rect>) {
        self.0.lock().unwrap().clip = to;
    }
    fn hide(&mut self, hidden: bool, window: Option<usize>) {
        let mut world = self.0.lock().unwrap();
        world.hidden = hidden;
        world.hides.push((hidden, window));
    }
    fn now(&mut self) -> Duration {
        let mut world = self.0.lock().unwrap();
        world.now += Duration::from_millis(8);
        world.now
    }
    fn layer(&mut self, layer: Layer) {
        self.0.lock().unwrap().layers.push(layer.name());
    }
    fn guide(&mut self, title: &str, rows: &[Row]) {
        self.0.lock().unwrap().guides.push((title.to_owned(), rows.to_vec()));
    }
    fn notice(&mut self) {
        let mut world = self.0.lock().unwrap();
        let title = world.guides.last().unwrap().0.clone();
        world.notices.push(title);
    }
    fn keep(&mut self, feel: Feel) {
        self.0.lock().unwrap().kept.push(feel.sens.percent());
    }
    fn menu(&mut self, open: bool) {
        self.0.lock().unwrap().menus.push(open);
    }
    fn keys_text(&mut self) -> Option<String> {
        self.0.lock().unwrap().keys_file.clone()
    }
    fn write_keys(&mut self, text: &str) -> bool {
        let mut world = self.0.lock().unwrap();
        if world.written {
            world.keys_file = Some(text.to_owned());
        }
        world.written
    }
    fn rebound(&mut self, _: Duration) -> Option<Bindings> {
        self.0.lock().unwrap().file.take().map(|file| Bindings::new(file).0)
    }
}

struct Run {
    play: Play<Fake>,
    world: Arc<Mutex<World>>,
    active: bool,
}

impl Run {
    fn new(way: Option<&str>) -> Run {
        let world = Arc::new(Mutex::new(World {
            front: Some((WINDOW, PICTURE)),
            covered: false,
            cursor: Some((400, 400)),
            mouse: [false; 5],
            raw: None,
            raw_failed: false,
            wheel: 0,
            can_place: true,
            places: 0,
            clip: None,
            hidden: false,
            hides: Vec::new(),
            layers: Vec::new(),
            guides: Vec::new(),
            notices: Vec::new(),
            kept: Vec::new(),
            menus: Vec::new(),
            keys_file: Some(String::new()),
            written: true,
            file: None,
            pad: None,
            now: Duration::from_secs(5),
        }));
        let kbm = Kbm::new(Bindings::new("").0, MouseSettings::new(|_| None));
        let mut run = Run {
            play: Play::new(kbm, Motion::new(way), Fake(Arc::clone(&world))),
            world,
            active: true,
        };
        assert_eq!(run.world.lock().unwrap().guides.len(), 1, "before the first step");
        run.step(&[]);
        run
    }
    /// The mouse held by a click, and the button let go.
    fn held(way: Option<&str>) -> Run {
        let mut run = Run::new(way);
        run.click();
        run.assert_held();
        run
    }
    fn step(&mut self, keys: &[u8]) -> PadState {
        let pad = self.world.lock().unwrap().pad;
        let pad = self.play.step(keys, pad, self.active);
        // The three never part: that is what traps a pointer.
        let world = self.world.lock().unwrap();
        assert_eq!(self.play.holding.is_some(), self.play.kbm.locked);
        assert_eq!(world.hidden, self.play.kbm.locked);
        assert!(self.play.kbm.locked || world.clip.is_none(), "clipped, but not held");
        pad
    }
    fn click(&mut self) {
        self.set(|w| w.mouse[0] = true);
        self.step(&[]);
        self.set(|w| w.mouse[0] = false);
        for _ in 0..20 {
            self.step(&[]);
        }
    }
    fn set(&mut self, change: impl FnOnce(&mut World)) {
        change(&mut self.world.lock().unwrap());
    }
    fn assert_held(&self) {
        let world = self.world.lock().unwrap();
        assert_eq!((world.clip, world.hidden), (Some(PICTURE), true));
    }
    fn assert_free(&self) {
        let world = self.world.lock().unwrap();
        assert_eq!((world.clip, world.hidden), (None, false));
        assert_eq!(world.hides.last().map(|h| h.0), Some(false));
        assert!(!self.play.kbm.locked && self.play.holding.is_none());
    }
    /// Counts of raw movement turn the view.
    fn turns(&mut self) -> bool {
        self.set(|w| w.raw = Some((50, 0)));
        self.step(&[]).right_x > 0.0
    }
}

#[test]
fn a_click_holds_hides_and_clips_once() {
    let mut run = Run::held(None);
    run.set(|w| {
        assert_eq!((w.cursor, w.places), (Some(MIDDLE), 1));
        assert_eq!(w.hides, [(true, Some(WINDOW))]);
    });
    assert!(run.turns());
    // A dropped clip is put back within about a second.
    run.set(|w| w.clip = Some((0, 0, 5000, 5000)));
    for _ in 0..130 {
        run.step(&[]);
    }
    run.assert_held();
}

#[test]
fn everything_that_must_gives_the_pointer_back_at_once() {
    type Change = fn(&mut Run);
    let cases: [(&str, Change); 6] = [
        ("another program in front", |r| r.set(|w| w.front = None)),
        ("another window of ours in front", |r| r.set(|w| w.front = Some((WINDOW + 1, PICTURE)))),
        ("no cursor", |r| r.set(|w| w.cursor = None)),
        ("a controller plays", |r| r.active = false),
        ("Esc", |_| ()),
        ("F2", |_| ()),
    ];
    for (why, change) in cases {
        let mut run = Run::held(Some("1"));
        assert!(run.turns(), "{why}");
        change(&mut run);
        // (Whatever is held at that moment.)
        run.set(|w| w.mouse[0] = true);
        let pad = run.step(match why {
            "Esc" => &[ESC],
            "F2" => &[F2],
            _ => b"R",
        });
        run.assert_free();
        assert_eq!((pad.right_x, pad.right_trigger), (0.0, 0.0), "{why}");
        // And it stays free, with no more asked of the host.
        run.set(|w| w.mouse[0] = false);
        run.active = true;
        run.set(|w| {
            w.front = Some((WINDOW, PICTURE));
            w.cursor = Some(MIDDLE);
        });
        for _ in 0..200 {
            run.step(&[]);
            run.assert_free();
        }
        run.set(|w| assert_eq!((w.places, w.hides.len()), (1, 2), "{why}"));
        // What the mouse moves meanwhile turns nothing, then or later.
        assert!(!run.turns(), "{why}");
        run.click();
        run.assert_held();
        assert_eq!(run.step(&[]).right_x, 0.0, "{why}");
        assert!(run.turns(), "{why}");
    }
}

#[test]
fn a_lost_focus_asks_nothing_of_the_window_in_front() {
    let mut run = Run::held(None);
    run.set(|w| w.front = None);
    run.step(&[]);
    run.set(|w| assert_eq!(w.hides, [(true, Some(WINDOW)), (false, None)]));
}

#[test]
fn a_controller_that_plays_keeps_keys_and_mouse_out() {
    let mut run = Run::new(None);
    run.active = false;
    run.set(|w| w.mouse = [true; 5]);
    for _ in 0..50 {
        assert_eq!(run.step(b"RF"), PadState::default());
    }
    run.set(|w| assert!(w.hides.is_empty() && w.clip.is_none() && w.places == 0));
}

#[test]
fn a_click_on_a_window_over_the_picture_takes_nothing() {
    let mut run = Run::new(None);
    run.set(|w| w.covered = true);
    run.click();
    run.set(|w| assert!(w.hides.is_empty() && w.places == 0 && w.clip.is_none()));
    run.set(|w| w.covered = false);
    run.click();
    run.assert_held();
}

#[test]
fn a_click_outside_the_picture_takes_nothing() {
    for at in [(99, 400), (1380, 400), (400, 199), (400, 920)] {
        let mut run = Run::new(None);
        run.set(|w| w.cursor = Some(at));
        run.click();
        run.set(|w| assert!(w.hides.is_empty() && w.places == 0, "{at:?}"));
    }
}

#[test]
fn mouse_buttons_and_the_wheel_count_only_while_it_is_held() {
    let mut run = Run::new(None);
    run.set(|w| {
        w.mouse[2] = true;
        w.wheel = 120;
    });
    assert_eq!(run.step(b"R").buttons, B, "the keys do");
    run.set(|w| w.mouse[2] = false);
    let mut run = Run::held(None);
    run.set(|w| w.mouse[2] = true);
    assert_eq!(run.step(&[]).buttons, RIGHT_STICK);
    assert_eq!(run.step(&[ESC]).buttons & MENU, MENU);
}

#[test]
fn raw_input_needs_no_cursor() {
    // The cursor cannot be put anywhere: held all the same, raw input turns.
    let mut run = Run::new(None);
    run.set(|w| w.can_place = false);
    run.click();
    run.assert_held();
    assert!(run.turns());
    assert_eq!(run.play.motion.way, Some(Way::Raw));
    // With raw input gone as well there is nothing to hold it for.
    for way in [None, Some("0"), Some("1")] {
        let mut run = Run::new(way);
        run.set(|w| {
            w.can_place = false;
            w.raw_failed = true;
        });
        run.click();
        run.set(|w| assert!(w.clip.is_none() && !w.hidden && w.hides.is_empty(), "{way:?}"));
    }
}

#[test]
fn raw_events_seen_while_the_mouse_is_free_settle_the_way() {
    let mut run = Run::new(None);
    run.turns();
    assert_eq!(run.play.motion.way, Some(Way::Raw));
    let mut run = Run::new(Some("0"));
    run.turns();
    assert_eq!(run.play.motion.way, Some(Way::Warp), "asked for");
}

#[test]
fn a_cursor_moving_freely_decides_nothing() {
    let mut run = Run::new(None);
    for i in 0..200 {
        run.set(|w| w.cursor = Some((400 + i, 400)));
        run.step(&[]);
    }
    assert_eq!(run.play.motion.way, None);
}

#[test]
fn the_fallback_counts_every_movement_and_puts_the_cursor_back_now_and_then() {
    let mut run = Run::held(Some("0"));
    let (mut turned, mut moved) = (0, 0);
    for _ in 0..300 {
        run.set(|w| {
            let at = w.cursor.unwrap();
            w.cursor = Some((at.0 + 7, at.1));
        });
        moved += 1;
        turned += i32::from(run.step(&[]).right_x > 0.0);
        run.set(|w| assert!(w.cursor.unwrap().0 <= MIDDLE.0 + 720 / 4 + 7));
    }
    assert_eq!(turned, moved);
    // The middle at first, and after each quarter of the picture's height.
    run.set(|w| assert_eq!(w.places, 1 + 300 / 26));
    // Nothing turns once it is still.
    for _ in 0..20 {
        run.step(&[]);
    }
    assert_eq!(run.step(&[]).right_x, 0.0);
}

#[test]
fn a_cursor_that_will_not_be_put_turns_no_still_view() {
    // The host says the cursor is in the middle; it is not.
    for way in [None, Some("0")] {
        let mut run = Run::held(way);
        run.set(|w| w.cursor = Some((400, 400)));
        for i in 0..500 {
            assert_eq!(run.step(&[]).right_x, 0.0, "{way:?} {i}");
        }
        if way.is_none() {
            assert_eq!(run.play.motion.way, None);
            // And raw input works when the hand moves.
            assert!(run.turns());
        }
    }
}

#[test]
fn the_panel_is_told_the_layout() {
    let mut run = Run::new(None);
    run.step(&[0x14]);
    run.step(&[]);
    run.set(|w| assert_eq!(w.layers, ["on foot", "vehicle"]));
}

#[test]
fn caps_lock_f1_and_f2_are_not_the_titles_while_playing() {
    let down = vec![0x14, b'W', F2, ESC, 0x70, 0x72];
    assert_eq!(for_title(down.clone(), true), [b'W', ESC, 0x72]);
    assert_eq!(for_title(down.clone(), false), down);
}

fn titles(run: &Run) -> Vec<String> {
    run.world.lock().unwrap().guides.iter().map(|g| g.0.clone()).collect()
}

const FOOT: &str = "Keyboard and mouse, on foot";
const VEHICLE: &str = "Keyboard and mouse, vehicle";

#[test]
fn the_guide_is_told_each_change_once() {
    let mut run = Run::new(None);
    assert_eq!(titles(&run), [FOOT], "at the start");
    // Caps Lock; the enter key, when it is let go.
    run.step(&[0x14]);
    assert_eq!(titles(&run), [FOOT, VEHICLE], "a layer change is told at once");
    for keys in [&b""[..], b"F", b"F"] {
        run.step(keys);
    }
    assert_eq!(titles(&run).len(), 2);
    run.step(&[]);
    assert_eq!(titles(&run), [FOOT, VEHICLE, FOOT]);
    // A controller; then keys again.
    let push = PadState { buttons: B, ..Default::default() };
    run.set(|w| w.pad = Some(PadState::default()));
    run.step(&[]);
    run.set(|w| w.pad = Some(push));
    run.step(&[]);
    run.step(&[]);
    run.set(|w| w.pad = None);
    run.step(b"W");
    run.step(b"W");
    assert_eq!(titles(&run), [FOOT, VEHICLE, FOOT, "Controller", FOOT]);
    // Shown for a moment at each change of the layer alone, with its new name.
    run.set(|w| assert_eq!(w.notices, [VEHICLE, FOOT]));
}

#[test]
fn polls_alone_tell_the_guide_nothing() {
    let mut run = Run::held(None);
    for i in 0..2000_i32 {
        let drift = 0.1 + 0.3 * (i % 2) as f32;
        run.set(|w| {
            w.pad = Some(PadState { left_x: drift, right_y: -drift, ..Default::default() });
            w.raw = Some((i % 3 - 1, 1 - i % 3));
        });
        run.step(&[]);
    }
    assert_eq!(titles(&run), [FOOT]);
}

#[test]
fn other_keys_are_told_the_guide() {
    let mut run = Run::new(None);
    run.set(|w| w.file = Some("foot.Q = None\nfoot.F9 = RB"));
    run.step(&[]);
    run.step(&[]);
    let guides = run.world.lock().unwrap().guides.clone();
    assert_eq!(guides.len(), 2);
    let key = |i: usize| guides[i].1.iter().find(|r| r.0 == "RB").unwrap().1.clone();
    assert_eq!((key(0), key(1)), ("Q".to_owned(), "F9".to_owned()));
    // Written without a change of any key: nothing to tell.
    run.set(|w| w.file = Some("foot.Q = None\n# the same\nfoot.F9 = RB"));
    run.step(&[]);
    assert_eq!(titles(&run).len(), 2);
}

/// The whole way a controller's player goes: the mouse lies there, held.
#[test]
fn only_a_hand_takes_the_guide_back_from_a_controller() {
    let mut run = Run::held(None);
    run.set(|w| w.pad = Some(PadState::default()));
    run.step(&[]);
    run.set(|w| w.pad = Some(PadState { right_trigger: 1.0, ..Default::default() }));
    run.step(&[]);
    assert_eq!(titles(&run), [FOOT, "Controller"]);
    // F3 shows the panel; unbound keys, a nudge, an unheld wheel.
    for keys in [&[0x72][..], &[], &[0xA5]] {
        run.step(keys);
    }
    run.set(|w| w.raw = Some((20, 20)));
    run.step(&[]);
    // Another window's keys, and a click beside the picture.
    run.set(|w| w.front = None);
    run.step(b"W");
    run.set(|w| (w.front, w.cursor) = (Some((WINDOW, PICTURE)), Some((1, 1))));
    run.step(&[]);
    run.set(|w| w.mouse[0] = true);
    run.step(&[]);
    run.step(&[]);
    // (Dragged in.)
    run.set(|w| w.cursor = Some(MIDDLE));
    run.step(&[]);
    run.set(|w| w.mouse[0] = false);
    run.step(&[]);
    // Away with Alt and Tab.
    run.step(&[0xA4]);
    run.step(&[0xA4, 0x09]);
    run.step(&[]);
    assert_eq!(titles(&run), [FOOT, "Controller"]);
    run.click();
    assert_eq!(titles(&run), [FOOT, "Controller", FOOT]);
}

#[test]
fn page_up_and_down_slide_the_sensitivity() {
    let mut run = Run::new(Some("1"));
    let percent = |run: &Run| run.play.kbm.feel.sens.percent();
    // A press is a step, and is kept once it is let go.
    run.step(&[PAGE_UP]);
    run.step(&[PAGE_UP]);
    assert_eq!((percent(&run), run.world.lock().unwrap().kept.len()), (110, 0));
    assert_eq!(run.world.lock().unwrap().notices, ["Mouse sensitivity [###-------] 110%"]);
    run.step(&[]);
    assert_eq!(run.world.lock().unwrap().kept, [110]);
    // Held it goes on; the other way back.
    for _ in 0..150 {
        run.step(&[PAGE_DOWN]);
    }
    assert!((10..=60).contains(&percent(&run)), "{}", percent(&run));
    run.step(&[]);
    // The guide's own title comes back, once.
    let before = run.world.lock().unwrap().guides.len();
    for _ in 0..600 {
        run.step(&[]);
    }
    let guides = run.world.lock().unwrap().guides[before..].to_vec();
    assert_eq!(guides.len(), 1);
    assert!(guides[0].0.starts_with("Keyboard and mouse"));
    assert_eq!(run.world.lock().unwrap().kept.len(), 2);
    // Not for another window, and not where the key file has them.
    let now = percent(&run);
    run.set(|w| w.front = None);
    run.step(&[PAGE_UP]);
    run.set(|w| {
        w.front = Some((WINDOW, PICTURE));
        w.file = Some("all.PageUp = A");
    });
    run.step(&[]);
    run.step(&[PAGE_UP]);
    assert_eq!(percent(&run), now);
    assert_eq!(for_title(vec![PAGE_UP, b'W'], true), [b'W']);
    assert_eq!(for_title(vec![PAGE_UP, b'W'], false), [PAGE_UP, b'W']);
}

#[test]
fn nothing_reaches_the_title_while_the_menu_is_open() {
    let mut run = Run::held(Some("1"));
    assert!(run.step(b"W").left_y > 0.0);
    // Opened with W held: let go at once.
    assert_eq!(run.step(&[b'W', F1]), PadState::default());
    run.step(&[b'W', F1]);
    assert_eq!(run.world.lock().unwrap().menus, [true]);
    for _ in 0..20 {
        run.set(|w| {
            w.mouse = [true, true, false, false, false];
            w.raw = Some((100, 100));
            w.wheel = 120;
        });
        assert_eq!(run.step(&[b'W', b' ', b'R', 0x0D]), PadState::default());
        assert!(run.play.hides(b'W') && run.play.hides(b'X'));
    }
    run.set(|w| (w.mouse, w.raw) = ([false; 5], None));
    run.step(b"W");
    // Esc closes it, and pauses nothing; held keys wait for a new press.
    for _ in 0..30 {
        assert_eq!(run.step(&[b'W', ESC]), PadState::default());
        assert!(run.play.hides(ESC) && run.play.hides(b'W'));
    }
    assert_eq!(run.world.lock().unwrap().menus, [true, false]);
    run.assert_held();
    assert_eq!(run.step(b"W"), PadState::default());
    assert!(!run.play.hides(ESC));
    run.step(&[]);
    assert!(run.step(b"W").left_y > 0.0);
    assert!(!run.play.hides(b'W'));
    // The guide is the keys' again.
    assert!(run.world.lock().unwrap().guides.last().unwrap().0.starts_with("Keyboard and mouse"));
}

#[test]
fn the_menu_closes_with_f1_and_when_another_window_comes() {
    let mut run = Run::held(Some("1"));
    for close in [true, false] {
        run.step(&[]);
        run.step(&[F1]);
        run.step(&[]);
        assert!(run.play.menu.open);
        if close {
            run.step(&[F1]);
        } else {
            run.set(|w| w.front = None);
            run.step(&[]);
        }
        assert!(!run.play.menu.open);
        run.step(&[]);
    }
    run.assert_free();
    // Not opened for another program.
    run.step(&[F1]);
    assert!(!run.play.menu.open);
}

#[test]
fn a_key_given_in_the_menu_counts_at_once_and_is_written() {
    let mut run = Run::held(Some("1"));
    let tap = |run: &mut Run, key: u8| {
        run.step(&[key]);
        run.step(&[]);
    };
    tap(&mut run, F1);
    // To the line of A: five lines, then RT LT RB LB A.
    (0..9).for_each(|_| tap(&mut run, 0x28));
    tap(&mut run, 0x0D);
    tap(&mut run, b'O');
    assert!(run.world.lock().unwrap().keys_file.as_deref().unwrap().contains("foot.O = A"));
    tap(&mut run, F1);
    assert_eq!(run.step(b"O").buttons, super::super::A);
    // Not written: said, and nothing changed.
    run.step(&[]);
    run.set(|w| w.written = false);
    tap(&mut run, F1);
    (0..9).for_each(|_| tap(&mut run, 0x28));
    tap(&mut run, 0x0D);
    tap(&mut run, b'U');
    let said = run.world.lock().unwrap().guides.last().unwrap().1.last().unwrap().2.clone();
    assert_eq!(said, "The key file cannot be written");
    tap(&mut run, F1);
    for _ in 0..20 {
        run.step(&[]);
    }
    assert_eq!(run.step(b"U").buttons, 0);
}
