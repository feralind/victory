//! What the key guide says (`victory_gpu::key_guide`): which key is which
//! button of the pad, for the keys in use or for a controller, whichever was
//! used last. Nothing here asks the host.

use std::time::Duration;

use super::PadState;
use super::kbm::{Bindings, Layer, Pad};

/// The pad's button, the key and what it does.
pub(super) type Row = (String, String, String);

/// What was used last.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Device {
    Keys,
    Controller,
}

/// Button, what it does on foot and in a vehicle, as common third-person pad
/// layouts have it (docs/keyboard-mouse.md).
#[rustfmt::skip]
pub(super) const MEANS: [(Pad, &str, &str, &str); 18] = [
    (Pad::LeftStick, "L stick", "Move", "Steer"),
    (Pad::RightStick, "R stick", "Look", "Look"),
    (Pad::Named("RT"), "RT", "Fire", "Accelerate"),
    (Pad::Named("LT"), "LT", "Aim", "Brake, reverse"),
    (Pad::Named("RB"), "RB", "Cover", "Handbrake"),
    (Pad::Named("LB"), "LB", "Weapon wheel (hold)", "Weapon wheel (hold)"),
    (Pad::Named("A"), "A", "Jump, accept", "Boost"),
    (Pad::Named("B"), "B", "Reload, back", "Reload, back"),
    (Pad::Named("X"), "X", "Run", "X button"),
    (Pad::Named("Y"), "Y", "Interact, enter", "Leave"),
    (Pad::Named("L3"), "L3", "Crouch", "Horn"),
    (Pad::Named("R3"), "R3", "Look behind, special", "Look behind, special"),
    (Pad::Named("Up"), "D-pad up", "Phone", "Phone"),
    (Pad::Named("Down"), "D-pad down", "Radar", "Radar"),
    (Pad::Named("Left"), "D-pad left", "Throw", "D-pad left"),
    (Pad::Named("Right"), "D-pad right", "Interact", "D-pad right"),
    (Pad::Named("View"), "View", "Map", "Map"),
    (Pad::Named("Menu"), "Menu", "Pause", "Pause"),
];

/// The guide's title and rows.
pub(super) fn text(device: Device, layer: Layer, bindings: &Bindings) -> (String, Vec<Row>) {
    let row = |button: &str, key: &str, does: &str| (button.to_owned(), key.to_owned(), does.to_owned());
    let mut rows: Vec<Row> = MEANS
        .iter()
        .map(|&(pad, button, foot, vehicle)| match device {
            Device::Keys => {
                let does = if layer == Layer::Foot { foot } else { vehicle };
                row(button, &bindings.keys_of(layer, pad), does)
            }
            // (A controller's player changes no layout: both are told.)
            Device::Controller if foot == vehicle => row(button, "", foot),
            Device::Controller => row(button, "", &format!("{foot} / {vehicle}")),
        })
        .collect();
    let title = match device {
        Device::Keys => {
            rows.push(row("", "Caps Lock", "On foot or vehicle, by hand"));
            rows.push(row("", "F2", "Holds or frees the mouse"));
            let phone = bindings.keys_of(layer, Pad::Named("Phone"));
            rows.push(row("", &phone, "Phone, out and away"));
            let map = bindings.keys_of(layer, Pad::Named("Map"));
            rows.push(row("", &map, "Map (wheel zooms, click: marker)"));
            rows.push(row("", "PgUp PgDn", "Mouse sensitivity, more or less"));
            format!("Keyboard and mouse, {}", layer.name())
        }
        Device::Controller => "Controller".to_owned(),
    };
    rows.push(row("", "F1", "Keys and mouse settings"));
    (title, rows)
}

/// What somebody at the keyboard did since the last step; nothing while
/// another window is in front.
#[derive(Clone, Debug, Default)]
pub(super) struct Hand {
    /// Keys and mouse buttons down that do something.
    pub down: Vec<u8>,
    /// Counts moved, while the mouse turns the view.
    pub moved: (i32, i32),
    pub wheel: i32,
}

/// Finds out what was used last. Only a clear input changes it: a press that
/// begins, a stick that leaves the middle, a hand's movement of the mouse.
/// What lies still, trembles or is held already does not.
pub(super) struct Used {
    pub(super) device: Device,
    /// Down at the last step; `None`: not in front then.
    down: Option<Vec<u8>>,
    /// Pushed at the last step (the sticks and triggers), and the buttons;
    /// `None`: no controller then.
    pushed: Option<([bool; 4], u32)>,
    /// Movement of the mouse and the wheel since.
    moved: (i32, i32),
    wheel: i32,
    since: Duration,
}

impl Used {
    /// A push of a stick or a trigger counts from here on, and is over below
    /// that: one that stays between does nothing.
    const PUSHED: f32 = 0.45;
    const OVER: f32 = 0.3;
    /// Counts (3 mm of a mouse of 800 DPI) within that time are a movement.
    const COUNTS: f32 = 100.0;
    const WITHIN: Duration = Duration::from_millis(300);

    pub(super) fn new() -> Used {
        Used { device: Device::Keys, down: None, pushed: None, moved: (0, 0), wheel: 0, since: Duration::ZERO }
    }

    pub(super) fn step(&mut self, hand: Option<&Hand>, pad: Option<PadState>, now: Duration) {
        let keys = self.hand(hand, now);
        // (Both at once: the controller's press is as clear, and it stays.)
        if self.controller(pad) {
            self.device = Device::Controller;
        } else if keys {
            self.device = Device::Keys;
        }
    }

    fn hand(&mut self, hand: Option<&Hand>, now: Duration) -> bool {
        let Some(hand) = hand else {
            self.down = None;
            (self.moved, self.wheel) = ((0, 0), 0);
            return false;
        };
        let still = self.moved == (0, 0) && self.wheel == 0;
        if still || now.saturating_sub(self.since) > Self::WITHIN {
            (self.moved, self.wheel) = ((0, 0), 0);
            self.since = now;
        }
        // (Fine wheels tell parts of a notch; back again is no notch.)
        if self.wheel.signum() * hand.wheel.signum() < 0 {
            self.wheel = 0;
        }
        self.wheel += hand.wheel;
        self.moved = (self.moved.0 + hand.moved.0, self.moved.1 + hand.moved.1);
        let moved = (self.moved.0 as f32).hypot(self.moved.1 as f32) >= Self::COUNTS;
        let notch = self.wheel.abs() >= 120;
        if moved || notch {
            (self.moved, self.wheel) = ((0, 0), 0);
        }
        // What is held when the window comes to the front was for another one.
        let was = self.down.replace(hand.down.clone());
        let pressed = was.is_some_and(|was| hand.down.iter().any(|key| !was.contains(key)));
        pressed || moved || notch
    }

    fn controller(&mut self, pad: Option<PadState>) -> bool {
        let Some(pad) = pad else {
            self.pushed = None;
            return false;
        };
        let push = [
            pad.left_x.hypot(pad.left_y),
            pad.right_x.hypot(pad.right_y),
            pad.left_trigger,
            pad.right_trigger,
        ];
        let was = self.pushed;
        let on = std::array::from_fn(|i| {
            let held = was.is_some_and(|(was, _)| was[i]);
            push[i] >= if held { Self::OVER } else { Self::PUSHED }
        });
        self.pushed = Some((on, pad.buttons));
        was.is_some_and(|(was, buttons)| {
            pad.buttons & !buttons != 0 || on.iter().zip(was).any(|(on, was)| *on && !was)
        })
    }
}

/// What the guide says now, told once for each change of it.
pub(super) struct Told {
    used: Used,
    last: Option<(String, Vec<Row>)>,
    /// What `last` was made for.
    of: Option<(Device, Layer)>,
    /// How often the rows were put together.
    #[cfg(test)]
    made: u32,
}

impl Told {
    pub(super) fn new() -> Told {
        Told {
            used: Used::new(),
            last: None,
            of: None,
            #[cfg(test)]
            made: 0,
        }
    }

    /// The keys are others now.
    pub(super) fn rebound(&mut self) {
        self.of = None;
    }

    /// Something else was shown: it is told anew.
    pub(super) fn again(&mut self) {
        (self.of, self.last) = (None, None);
    }

    pub(super) fn device(&self) -> Device {
        self.used.device
    }

    /// What is to be told now, if it changed.
    pub(super) fn step(
        &mut self,
        hand: Option<&Hand>,
        pad: Option<PadState>,
        now: Duration,
        layer: Layer,
        bindings: &Bindings,
    ) -> Option<&(String, Vec<Row>)> {
        self.used.step(hand, pad, now);
        let of = (self.used.device, layer);
        if self.of == Some(of) {
            return None;
        }
        self.of = Some(of);
        #[cfg(test)]
        {
            self.made += 1;
        }
        let text = text(self.used.device, layer, bindings);
        if self.last.as_ref() == Some(&text) {
            return None;
        }
        self.last = Some(text);
        self.last.as_ref()
    }
}

/// Whether what is looked at now and then (a file's time and size) has
/// changed and stays so: not while it is being written.
pub(super) struct Settled<T> {
    known: T,
    seen: T,
    next: Duration,
    again: bool,
}

impl<T: PartialEq + Clone> Settled<T> {
    const LOOK: Duration = Duration::from_secs(1);

    pub(super) fn new(known: T) -> Settled<T> {
        Settled { seen: known.clone(), known, next: Duration::ZERO, again: false }
    }

    pub(super) fn changed(&mut self, now: Duration, look: impl FnOnce() -> T) -> bool {
        if now < self.next {
            return false;
        }
        self.next = now + Self::LOOK;
        let is = look();
        let stays = is == self.seen;
        let changed = stays && (is != self.known || self.again);
        if changed {
            self.again = false;
            self.known = is.clone();
        }
        self.seen = is;
        changed
    }

    /// What changed could not be read: it counts as changed at the next look.
    pub(super) fn again(&mut self) {
        self.again = true;
    }
}

#[cfg(test)]
#[path = "guide_tests.rs"]
mod tests;
