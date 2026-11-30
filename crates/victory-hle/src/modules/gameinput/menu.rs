//! The settings menu of keyboard and mouse play, in the key guide's box
//! (F1): the mouse's feel and the keys. One list; nothing here asks the host.

use super::guide::{MEANS, Row};
use super::kbm::{Bindings, Feel, Layer, Pad, WHEEL_DOWN, WHEEL_UP, action_of, file_key, fixed};

const ESC: u8 = 0x1B;
const ENTER: u8 = 0x0D;
const UP: u8 = 0x26;
const DOWN: u8 = 0x28;
const LEFT: u8 = 0x25;
const RIGHT: u8 = 0x27;
const CAPS: u8 = 0x14;
const CLICK: u8 = 0x01;

/// The lines before the keys: sensitivity, up and down, aiming, invert, reset.
const FIRST: usize = 5;

/// What the keys can be given to: name, and what it does in the two layers.
fn actions() -> impl Iterator<Item = (&'static str, &'static str, &'static str, &'static str)> {
    let pad = MEANS.iter().filter_map(|&(pad, shown, foot, vehicle)| match pad {
        Pad::Named(name) => Some((name, shown, foot, vehicle)),
        _ => None,
    });
    pad.chain([("Phone", "", "Phone, out and away", "Phone, out and away"), ("Map", "", "Map, in and out", "Map, in and out")])
}

/// What the host is to do.
#[derive(Debug, PartialEq)]
pub(super) enum Do {
    Nothing,
    Close,
    Layer,
    /// The feel changed.
    Feel(Feel),
    /// These lines go into the key file.
    Keys(Vec<String>),
    /// The key file's own keys go: the defaults again.
    Reset,
}

#[derive(Default)]
pub(super) struct Menu {
    pub(super) open: bool,
    row: usize,
    /// The next key pressed is for this line.
    waiting: bool,
    /// Asked once more before all keys are reset.
    sure: bool,
    said: String,
}

impl Menu {
    pub(super) fn opened(&mut self) {
        *self = Menu { open: true, ..Menu::default() };
    }

    pub(super) fn say(&mut self, what: &str) {
        self.said = what.to_owned();
    }

    fn lines() -> usize {
        FIRST + actions().count()
    }

    /// A key, mouse button or wheel notch that was just pressed.
    pub(super) fn press(&mut self, key: u8, feel: Feel, layer: Layer, bindings: &Bindings) -> Do {
        self.said.clear();
        if std::mem::take(&mut self.waiting) {
            return self.bind(key, layer, bindings);
        }
        let sure = std::mem::take(&mut self.sure);
        match key {
            ESC => return Do::Close,
            CAPS => return Do::Layer,
            UP | WHEEL_UP => self.row = (self.row + Self::lines() - 1) % Self::lines(),
            DOWN | WHEEL_DOWN => self.row = (self.row + 1) % Self::lines(),
            LEFT | RIGHT if self.row < 4 => return Do::Feel(self.moved(feel, key == RIGHT)),
            ENTER | CLICK => match self.row {
                3 => return Do::Feel(self.moved(feel, true)),
                4 if sure => return Do::Reset,
                4 => {
                    self.sure = true;
                    self.say("All keys to the defaults? Enter again");
                }
                0..=2 => self.say("Left and right change it"),
                _ => {
                    self.waiting = true;
                    self.say("Press the new key (Esc: no change)");
                }
            },
            _ => self.say("Arrows choose, Enter changes"),
        }
        Do::Nothing
    }

    fn moved(&self, mut feel: Feel, up: bool) -> Feel {
        match self.row {
            0 => feel.sens = feel.sens.moved(up),
            1 => feel.y = feel.y.moved(up),
            2 => feel.aim = feel.aim.moved(up),
            _ => feel.invert = !feel.invert,
        }
        feel
    }

    fn bind(&mut self, key: u8, layer: Layer, bindings: &Bindings) -> Do {
        if key == ESC {
            self.say("No change");
            return Do::Nothing;
        }
        let Some(name) = file_key(key).filter(|_| !fixed(key)) else {
            self.say("That key cannot be changed");
            return Do::Nothing;
        };
        let Some((action, ..)) = actions().nth(self.row - FIRST) else { return Do::Nothing };
        let bit = action_of(action);
        // The keys it had, and all they did (a key that enters a vehicle also
        // changes the layer).
        let had: Vec<u8> =
            (0x01..=0xFE_u8).filter(|&k| !fixed(k) && bindings.of(layer, k) & bit != 0).collect();
        if had == [key] {
            self.say("It has that key already");
            return Do::Nothing;
        }
        let does = had.iter().map(|&k| bindings.of(layer, k)).max_by_key(|d| d.count_ones()).unwrap_or(bit);
        let before = bindings.of(layer, key);
        let of = layer.file_name();
        let mut lines: Vec<String> = had
            .iter()
            .filter(|&&k| k != key)
            .filter_map(|&k| Some(format!("{of}.{} = None", file_key(k)?)))
            .collect();
        lines.push(format!("{of}.{name} = {}", super::kbm::action_names(does)));
        self.said = match before & !does {
            0 => format!("{name} it is"),
            other => format!("{name} it is, no longer {}", super::kbm::action_names(other)),
        };
        Do::Keys(lines)
    }

    /// The menu's title and rows.
    pub(super) fn text(&self, feel: Feel, layer: Layer, bindings: &Bindings) -> (String, Vec<Row>) {
        let mark = |i: usize, name: &str| format!("{}{name}", if i == self.row { ">" } else { " " });
        let row = |i: usize, name: &str, key: &str, does: String| (mark(i, name), key.to_owned(), does);
        let mut rows = vec![
            row(0, "Mouse", "", feel.sens.slider("Sensitivity")),
            row(1, "Mouse", "", feel.y.slider("Up and down")),
            row(2, "Mouse", "", feel.aim.slider("While aiming")),
            row(3, "Mouse", "", format!("Up looks down: {}", if feel.invert { "yes" } else { "no" })),
            row(4, "Keys", "", "All to the defaults".to_owned()),
        ];
        rows.extend(actions().enumerate().map(|(n, (action, shown, foot, vehicle))| {
            let i = FIRST + n;
            let keys = match self.waiting && i == self.row {
                true => "...".to_owned(),
                false => bindings.keys_of(layer, Pad::Named(action)),
            };
            row(i, shown, &keys, if layer == Layer::Foot { foot } else { vehicle }.to_owned())
        }));
        let said = match self.said.as_str() {
            "" => "F1 or Esc closes, Caps Lock: layout",
            said => said,
        };
        rows.push((String::new(), String::new(), said.to_owned()));
        (format!("Settings, {}", layer.name()), rows)
    }
}

#[cfg(test)]
#[path = "menu_tests.rs"]
mod tests;
