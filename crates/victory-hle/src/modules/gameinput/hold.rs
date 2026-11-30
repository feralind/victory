//! What keyboard and mouse play does to the host's cursor: held inside the
//! picture and hidden while the mouse turns the view, given back when the
//! rules ([`Kbm`]) or the host say so. The host is behind [`Desk`], so that
//! holding and giving back are tested.

use std::time::Duration;

use super::PadState;
use super::guide::{Hand, Row, Told};
use super::menu::{Do, Menu};
use super::kbm::{
    ALT, Bindings, F1, Feel, Input, Kbm, Layer, MOUSE_KEYS, Motion, PAGE_DOWN, PAGE_UP, Reads, TAB, WHEEL_DOWN, WHEEL_UP, Way,
    with_lines,
};

/// Left, top, right, bottom, on the screen.
pub(super) type Rect = (i32, i32, i32, i32);

/// The screen, or a fake in tests.
pub(super) trait Desk {
    /// The window with the title's picture, if it is in front, and the picture.
    fn window(&mut self) -> Option<(usize, Rect)>;
    fn cursor(&mut self) -> Option<(i32, i32)>;
    /// The window is the one at `at`, not one lying over it.
    fn over(&mut self, window: usize, at: (i32, i32)) -> bool;
    /// The mouse buttons held, as `kbm::MOUSE_KEYS`.
    fn mouse(&mut self) -> [bool; 5];
    /// Raw counts since the last call, if any event came.
    fn raw(&mut self) -> Option<(i32, i32)>;
    fn raw_failed(&mut self) -> bool;
    /// How the title looks at the pad.
    fn reads(&mut self) -> Reads {
        Reads::default()
    }
    /// Wheel movement since the last call.
    fn wheel(&mut self) -> i32;
    /// Puts the cursor there; where it says it is then, `None` if it cannot.
    fn place(&mut self, at: (i32, i32)) -> Option<(i32, i32)>;
    /// What the cursor is held in.
    fn clip(&mut self) -> Option<Rect>;
    fn set_clip(&mut self, to: Option<Rect>);
    /// Hides or shows the cursor over the picture; `window` is told now.
    fn hide(&mut self, hidden: bool, window: Option<usize>);
    /// Since some fixed time.
    fn now(&mut self) -> Duration;
    /// The key layout is this one now.
    fn layer(&mut self, _layer: Layer) {}
    /// What the key guide says from now on.
    fn guide(&mut self, _title: &str, _rows: &[Row]) {}
    /// The guide's title is shown for a moment: the keys changed.
    fn notice(&mut self) {}
    /// The sensitivity was set; for the next start, too.
    fn keep(&mut self, _feel: Feel) {}
    /// The whole guide is shown for the menu, or no longer.
    fn menu(&mut self, _open: bool) {}
    fn keys_text(&mut self) -> Option<String> {
        None
    }
    fn write_keys(&mut self, _text: &str) -> bool {
        false
    }
    /// The keys, if the player wrote others meanwhile.
    fn rebound(&mut self, _now: Duration) -> Option<Bindings> {
        None
    }
}

/// The keys the title sees: with keyboard and mouse play, Caps Lock, F1 (the
/// key guide), F2 and the sensitivity's keys are ours.
pub(super) fn for_title(mut down: Vec<u8>, playing: bool) -> Vec<u8> {
    down.retain(|vk| !(playing && matches!(*vk, 0x14 | F1 | 0x71 | PAGE_UP | PAGE_DOWN)));
    down
}

/// Keyboard and mouse play: the rules and what they need of the host.
pub(super) struct Play<D> {
    kbm: Kbm,
    motion: Motion,
    desk: D,
    told: Option<Way>,
    /// The window the cursor is held in.
    holding: Option<usize>,
    clip_checked: Duration,
    /// Mouse buttons pressed outside the picture and not let go.
    outside: [bool; 5],
    told_guide: Told,
    /// The sensitivity's key held, and when it counts again.
    sliding: Option<(u8, Duration)>,
    /// The guide's title is the slider until then.
    slider_until: Option<Duration>,
    changed: bool,
    menu: Menu,
    /// Keys and buttons down at the last step, and those pressed in the menu
    /// and not let go.
    held: Vec<u8>,
    veiled: Vec<u8>,
    wheel: i32,
}

impl<D: Desk> Play<D> {
    pub(super) fn new(kbm: Kbm, motion: Motion, mut desk: D) -> Play<D> {
        desk.layer(kbm.layer);
        let mut play = Play {
            kbm,
            motion,
            desk,
            told: None,
            holding: None,
            clip_checked: Duration::ZERO,
            outside: [false; 5],
            told_guide: Told::new(),
            sliding: None,
            slider_until: None,
            changed: false,
            menu: Menu::default(),
            held: Vec::new(),
            veiled: Vec::new(),
            wheel: 0,
        };
        play.tell(None, None, Duration::ZERO);
        play
    }

    /// Tells the key guide what changed, if anything did.
    fn tell(&mut self, hand: Option<&Hand>, pad: Option<PadState>, now: Duration) {
        let told = self.told_guide.step(hand, pad, now, self.kbm.layer, &self.kbm.bindings);
        if let Some((title, rows)) = told {
            self.desk.guide(title, rows);
        }
    }

    /// The title is to see no keys at all, or not this one.
    pub(super) fn hides(&self, key: u8) -> bool {
        self.menu.open || self.veiled.contains(&key)
    }

    /// The settings menu: `held`, the keys and buttons down now.
    fn menu(&mut self, held: &[u8], wheel: i32, here: bool) {
        let before = std::mem::replace(&mut self.held, held.to_vec());
        self.veiled.retain(|key| held.contains(key));
        let pressed: Vec<u8> = held.iter().copied().filter(|key| !before.contains(key)).collect();
        if !self.menu.open {
            if here && pressed.contains(&F1) {
                self.menu.opened();
                self.wheel = 0;
                self.kbm.swallow(held);
                self.desk.menu(true);
                self.show_menu();
            }
            return;
        }
        if !here || pressed.contains(&F1) {
            return self.close_menu(held);
        }
        self.wheel += wheel;
        let notch = match self.wheel {
            120.. => Some(WHEEL_UP),
            ..=-120 => Some(WHEEL_DOWN),
            _ => None,
        };
        if notch.is_some() {
            self.wheel = 0;
        }
        let presses: Vec<u8> = pressed.into_iter().chain(notch).collect();
        for &key in &presses {
            let asked = self.menu.press(key, self.kbm.feel, self.kbm.layer, &self.kbm.bindings);
            match asked {
                Do::Nothing => {}
                Do::Close => return self.close_menu(held),
                Do::Layer => {
                    self.kbm.by_hand();
                    self.desk.layer(self.kbm.layer);
                }
                Do::Feel(feel) => {
                    self.kbm.feel = feel;
                    self.desk.keep(feel);
                }
                Do::Keys(lines) => {
                    let text = self.desk.keys_text().map(|text| with_lines(&text, &lines));
                    self.write(text);
                }
                Do::Reset => {
                    self.write(Some("# All keys as they come.\n".to_owned()));
                }
            }
        }
        if !presses.is_empty() {
            self.show_menu();
        }
    }

    fn write(&mut self, text: Option<String>) {
        match text {
            Some(text) if self.desk.write_keys(&text) => {
                self.kbm.rebind(Bindings::new(&text).0);
                self.told_guide.rebound();
            }
            _ => self.menu.say("The key file cannot be written"),
        }
    }

    fn show_menu(&mut self) {
        let (title, rows) = self.menu.text(self.kbm.feel, self.kbm.layer, &self.kbm.bindings);
        self.desk.guide(&title, &rows);
    }

    fn close_menu(&mut self, held: &[u8]) {
        self.menu.open = false;
        self.veiled = held.to_vec();
        self.kbm.swallow(held);
        self.told_guide.again();
        self.desk.menu(false);
    }

    /// The sensitivity's keys: a step a press, and on while held.
    fn slide(&mut self, keys: &[u8], focused: bool, now: Duration) {
        let key = [PAGE_UP, PAGE_DOWN]
            .into_iter()
            .find(|key| focused && keys.contains(key) && !self.kbm.bindings.used(*key));
        let Some(key) = key else {
            self.sliding = None;
            if std::mem::take(&mut self.changed) {
                self.desk.keep(self.kbm.feel);
            }
            if self.slider_until.is_some_and(|until| now >= until) {
                self.slider_until = None;
                self.told_guide.again();
            }
            return;
        };
        let first = match self.sliding {
            Some((held, _)) if held != key => true,
            Some((_, at)) if now < at => return,
            Some(_) => false,
            None => true,
        };
        self.sliding = Some((key, now + Duration::from_millis(if first { 400 } else { 80 })));
        self.kbm.feel.sens = self.kbm.feel.sens.moved(key == PAGE_UP);
        self.changed = true;
        self.slider_until = Some(now + Duration::from_secs(4));
        let rows = super::guide::text(self.told_guide.device(), self.kbm.layer, &self.kbm.bindings).1;
        self.desk.guide(&self.kbm.feel.sens.slider("Mouse sensitivity"), &rows);
        self.desk.notice();
    }

    /// `keys`: held, by virtual key; `pad`: the controllers, if there are any.
    /// Not `active`: something else plays.
    pub(super) fn step(&mut self, keys: &[u8], pad: Option<PadState>, active: bool) -> PadState {
        let now = self.desk.now();
        if let Some(bindings) = self.desk.rebound(now) {
            self.kbm.rebind(bindings);
            self.told_guide.rebound();
        }
        // Another window of the title in front is a lost focus, too.
        let window = self
            .desk
            .window()
            .filter(|&(window, _)| active && self.holding.is_none_or(|held| held == window));
        let cursor = self.desk.cursor();
        let place = window.zip(cursor);
        let raw = self.desk.raw();
        let wheel = self.desk.wheel();
        if self.desk.raw_failed() {
            self.motion.way = Some(Way::Warp);
        } else if raw.is_some() {
            self.motion.raw_came();
        }
        // (What came while the mouse was free moved nothing.)
        let moved = match place {
            Some((_, at)) if self.holding.is_some() => self.motion.step(raw, at, now),
            _ => (0, 0),
        };
        if self.holding.is_some() && self.motion.way != self.told {
            self.told = self.motion.way;
            tracing::info!(way = ?self.told, "mouse movement (raw input, or the cursor put back)");
        }
        let inside = place.is_some_and(|((window, (left, top, right, bottom)), at)| {
            (left..right).contains(&at.0)
                && (top..bottom).contains(&at.1)
                && (self.kbm.locked || self.desk.over(window, at))
        });
        let mouse = self.desk.mouse();
        // (A click outside the picture is none of ours, also when dragged in.)
        for (outside, held) in self.outside.iter_mut().zip(mouse) {
            *outside = held && (*outside || !inside);
        }
        let clicks = MOUSE_KEYS.into_iter().zip(mouse).zip(self.outside);
        let clicks = clicks.filter(|&((_, held), outside)| held && !outside).map(|((key, _), _)| key);
        // (Nor is Tab with Alt: that goes to another window.)
        let leaving = ALT.iter().any(|alt| keys.contains(alt));
        let hand = place.is_some().then(|| Hand {
            down: keys
                .iter()
                .copied()
                .filter(|&key| self.kbm.bindings.used(key) && !(leaving && key == TAB))
                .chain(clicks)
                .collect(),
            moved,
            wheel: if self.holding.is_some() { wheel } else { 0 },
        });
        let held: Vec<u8> = keys
            .iter()
            .copied()
            .chain(MOUSE_KEYS.into_iter().zip(mouse).filter(|&(_, down)| down).map(|(key, _)| key))
            .collect();
        let was_open = self.menu.open;
        self.menu(&held, wheel, place.is_some());
        // (What is pressed in the menu, and what closed it, is the menu's.)
        let ours = was_open || self.menu.open;
        let layer = self.kbm.layer;
        let plays = self.kbm.step(&Input {
            focused: place.is_some(),
            keys: if ours { Vec::new() } else { keys.to_vec() },
            mouse: if ours { [false; 5] } else { mouse },
            inside,
            moved: if ours { (0, 0) } else { moved },
            wheel: if ours { 0 } else { wheel },
            reads: self.desk.reads(),
            now,
        });
        if ours {
            // (The rules saw nothing down: what is, is not pressed later.)
            self.kbm.swallow(&held);
        }
        if !ours {
            self.slide(keys, place.is_some(), now);
            self.tell(hand.as_ref(), pad, now);
        }
        if self.kbm.layer != layer {
            self.desk.layer(self.kbm.layer);
            self.desk.notice();
        }
        self.hold(place, moved, now);
        plays
    }

    /// Holds the cursor in the picture or lets it go, as the rules say.
    fn hold(&mut self, place: Option<((usize, Rect), (i32, i32))>, moved: (i32, i32), now: Duration) {
        if self.kbm.locked
            && let Some(((_, picture), at)) = place
        {
            let (left, top, right, bottom) = picture;
            let middle = (left + (right - left) / 2, top + (bottom - top) / 2);
            let first = self.holding.is_none();
            if first {
                self.motion.start(at);
            }
            // Put to the middle at first, and back to it once it went far
            // from it where that is how movement is found (not after each
            // movement: a put must not look like one).
            let far = (right - left).min(bottom - top) / 4;
            let went = (at.0 - middle.0).abs().max((at.1 - middle.1).abs()) > far;
            if first || (went && moved != (0, 0) && self.motion.way == Some(Way::Warp)) {
                match self.desk.place(middle) {
                    Some(is) => self.motion.placed(at, middle, is, now),
                    None if self.motion.way == Some(Way::Warp) => {
                        self.kbm.cannot_hold();
                    }
                    // Raw input needs no cursor, and may be what works.
                    None => {}
                }
            }
            // The system drops a clip by itself now and then.
            if self.kbm.locked && (first || now.saturating_sub(self.clip_checked) > Duration::from_secs(1)) {
                self.clip_checked = now;
                if first || self.desk.clip() != Some(picture) {
                    self.desk.set_clip(Some(picture));
                }
            }
        }
        let held = self.holding.is_some();
        if held == self.kbm.locked {
            return;
        }
        let window = place.map(|((window, _), _)| window);
        self.holding = window.filter(|_| self.kbm.locked);
        if held {
            self.desk.set_clip(None);
        }
        self.desk.hide(!held, window);
    }
}

#[cfg(test)]
#[path = "hold_tests.rs"]
mod tests;
