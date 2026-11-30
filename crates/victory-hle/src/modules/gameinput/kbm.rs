//! Keyboard and mouse as the stand-in pad (`VICTORY_KBM=1`): key layouts for
//! on foot and in a vehicle, the mouse as the right stick, and when the mouse
//! is held by the window. Nothing here asks the host: [`Kbm::step`] gets what
//! the host saw and gives the pad back, so every rule is tested.

use std::io::Read;
use std::time::Duration;

use super::{
    A, B, DOWN, LEFT, LEFT_SHOULDER, LEFT_STICK, MENU, PadState, RIGHT, RIGHT_SHOULDER,
    RIGHT_STICK, UP, VIEW, X, Y,
};

/// What a key can do, beside the pad's buttons (bits below these).
const BUTTONS: u32 = 0x3FFF;
const LT: u32 = 1 << 16;
const RT: u32 = 1 << 17;
const L_UP: u32 = 1 << 18;
const L_DOWN: u32 = 1 << 19;
const L_LEFT: u32 = 1 << 20;
const L_RIGHT: u32 = 1 << 21;
const R_UP: u32 = 1 << 22;
const R_DOWN: u32 = 1 << 23;
const R_LEFT: u32 = 1 << 24;
const R_RIGHT: u32 = 1 << 25;
/// The key changes the layer when it is let go.
const LAYER: u32 = 1 << 26;
/// The phone: taken out with the D-pad's up, put away with B.
const PHONE: u32 = 1 << 27;

/// The map: opened with View, left with B.
const MAP: u32 = 1 << 28;

const ACTIONS: [(&str, u32); 27] = [
    ("Menu", MENU),
    ("View", VIEW),
    ("A", A),
    ("B", B),
    ("X", X),
    ("Y", Y),
    ("Up", UP),
    ("Down", DOWN),
    ("Left", LEFT),
    ("Right", RIGHT),
    ("LB", LEFT_SHOULDER),
    ("RB", RIGHT_SHOULDER),
    ("L3", LEFT_STICK),
    ("R3", RIGHT_STICK),
    ("LT", LT),
    ("RT", RT),
    ("LUp", L_UP),
    ("LDown", L_DOWN),
    ("LLeft", L_LEFT),
    ("LRight", L_RIGHT),
    ("RUp", R_UP),
    ("RDown", R_DOWN),
    ("RLeft", R_LEFT),
    ("RRight", R_RIGHT),
    ("Layer", LAYER),
    ("Phone", PHONE),
    ("Map", MAP),
];

const ESC: u8 = 0x1B;
pub(super) const TAB: u8 = 0x09;
const CAPS: u8 = 0x14;
pub(super) const F1: u8 = 0x70;
/// The sensitivity, more and less, unless the key file binds them.
pub(super) const PAGE_UP: u8 = 0x21;
pub(super) const PAGE_DOWN: u8 = 0x22;
const F2: u8 = 0x71;
pub(super) const ALT: [u8; 2] = [0xA4, 0xA5];
const WIN: [u8; 2] = [0x5B, 0x5C];
const MOUSE_LEFT: u8 = 0x01;
const MOUSE_RIGHT: u8 = 0x02;
/// The mouse buttons' virtual keys, in the order of [`Input::mouse`].
pub(super) const MOUSE_KEYS: [u8; 5] = [MOUSE_LEFT, MOUSE_RIGHT, 0x04, 0x05, 0x06];
/// Codes no keyboard has, for the wheel.
pub(super) const WHEEL_UP: u8 = 0x0A;
pub(super) const WHEEL_DOWN: u8 = 0x0B;

/// Keys by name (letters, digits, `F1` to `F12` and `0x..` codes beside them).
const KEYS: &[(&str, &[u8])] = &[
    ("Space", &[0x20]),
    ("Shift", &[0xA0, 0xA1]),
    ("LShift", &[0xA0]),
    ("RShift", &[0xA1]),
    ("Ctrl", &[0xA2, 0xA3]),
    ("LCtrl", &[0xA2]),
    ("RCtrl", &[0xA3]),
    ("Alt", &[0xA4, 0xA5]),
    ("LAlt", &[0xA4]),
    ("RAlt", &[0xA5]),
    ("Tab", &[TAB]),
    ("Esc", &[ESC]),
    ("Enter", &[0x0D]),
    ("Backspace", &[0x08]),
    ("CapsLock", &[CAPS]),
    ("Up", &[0x26]),
    ("Down", &[0x28]),
    ("Left", &[0x25]),
    ("Right", &[0x27]),
    ("Insert", &[0x2D]),
    ("Delete", &[0x2E]),
    ("Home", &[0x24]),
    ("End", &[0x23]),
    ("PageUp", &[0x21]),
    ("PageDown", &[0x22]),
    ("Num0", &[0x60]),
    ("Num1", &[0x61]),
    ("Num2", &[0x62]),
    ("Num3", &[0x63]),
    ("Num4", &[0x64]),
    ("Num5", &[0x65]),
    ("Num6", &[0x66]),
    ("Num7", &[0x67]),
    ("Num8", &[0x68]),
    ("Num9", &[0x69]),
    ("MouseLeft", &[MOUSE_LEFT]),
    ("MouseRight", &[MOUSE_RIGHT]),
    ("MouseMiddle", &[0x04]),
    ("Mouse4", &[0x05]),
    ("Mouse5", &[0x06]),
    ("WheelUp", &[WHEEL_UP]),
    ("WheelDown", &[WHEEL_DOWN]),
];

/// Keys that do the same in both layers and cannot be bound: menus always
/// work, and the mouse can always be freed.
const FIXED: [(u8, u32); 10] = [
    (ESC, MENU),
    (0x0D, A), // Enter
    (0x08, B), // Backspace
    (0x26, UP),
    (0x28, DOWN),
    (0x25, LEFT),
    (0x27, RIGHT),
    (CAPS, 0),
    (F1, 0), // the key guide
    (F2, 0),
];

/// The layouts unless the file says otherwise, and the file written for
/// `VICTORY_KBM_WRITE=1`. How the title's own pad layout uses LB and the
/// triggers in a vehicle is not known for sure: those lines are the ones to
/// change first.
pub(super) const DEFAULTS: &str = "\
# Keys for keyboard and mouse play. One line per key: <layer>.<key> = <pad>
# Layers: foot, vehicle, all (both). Lines with # in front are comments.
# Keys: A-Z, 0-9, F1-F12, Space, Shift, Ctrl, Alt (LShift and RShift and so on
#   for one side), Tab, Insert, Delete, Home, End, PageUp, PageDown, Num0-Num9,
#   MouseLeft, MouseRight, MouseMiddle, Mouse4, Mouse5, WheelUp, WheelDown, or
#   a virtual key code such as 0xBC.
# Pad: A B X Y LB RB LT RT L3 R3 View Menu, Up Down Left Right (D-pad),
#   LUp LDown LLeft LRight (left stick), RUp RDown RLeft RRight (right stick),
#   None. Layer: the key also changes between foot and vehicle when it is let
#   go. Phone: takes the phone out (Up) and, at the next press, puts it away
#   (B); the wheel scrolls meanwhile. Map: opens the map (View), then leaves it
#   (B); the mouse moves it, the wheel zooms, left click is A. Several at once with +, as in  foot.F = Y+Layer
# Not to be changed: Esc (pause, frees the mouse), Enter (A), Backspace (B),
#   the arrow keys (D-pad), Caps Lock (foot or vehicle by hand), F1 (the key guide),
#   F2 (mouse).

all.A = LLeft
all.D = LRight
all.I = RUp
all.K = RDown
all.J = RLeft
all.L = RRight
all.Tab = LB
all.R = B
all.X = X
all.F = Y+Layer
all.C = R3
all.M = Map
all.Z = Down
all.G = Left
all.P = Phone
all.MouseMiddle = R3
all.1 = Up
all.2 = Down
all.3 = Left
all.4 = Right

# On foot
foot.W = LUp
foot.S = LDown
foot.Shift = X
foot.Space = A
foot.Ctrl = L3
foot.Q = RB
foot.E = Right
foot.H = R3
foot.MouseLeft = RT
foot.MouseRight = LT

# In a vehicle
vehicle.W = RT
vehicle.S = LT
vehicle.Space = RB
vehicle.Shift = A
vehicle.Ctrl = L3
vehicle.H = L3
vehicle.Q = Left
vehicle.E = Right
vehicle.WheelUp = Right
vehicle.WheelDown = Left
vehicle.Num8 = LUp
vehicle.Num5 = LDown
";

/// Whether keyboard and mouse play is asked for: `VICTORY_KBM`, or its old
/// name when that is not set.
pub(super) fn asked(kbm: Option<&str>, old: Option<&str>) -> bool {
    match kbm.map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) => super::parse_env_flag(v),
        None => old.is_some_and(super::parse_env_flag),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Layer {
    Foot = 0,
    Vehicle = 1,
}

impl Layer {
    fn other(self) -> Layer {
        match self {
            Layer::Foot => Layer::Vehicle,
            Layer::Vehicle => Layer::Foot,
        }
    }
    pub(super) fn file_name(self) -> &'static str {
        match self {
            Layer::Foot => "foot",
            Layer::Vehicle => "vehicle",
        }
    }
    pub(super) fn name(self) -> &'static str {
        match self {
            Layer::Foot => "on foot",
            Layer::Vehicle => "vehicle",
        }
    }
}

/// What each key does, per layer.
pub(super) struct Bindings([[u32; 256]; 2]);

impl Bindings {
    /// The defaults, with the lines of `file` over them; the lines that say
    /// nothing we know, for the log.
    pub(super) fn new(file: &str) -> (Bindings, Vec<String>) {
        let mut all = Bindings([[0; 256]; 2]);
        let mut unknown = all.read(DEFAULTS);
        debug_assert!(unknown.is_empty(), "{unknown:?}");
        unknown.extend(all.read(file));
        for (key, action) in FIXED {
            all.0[0][usize::from(key)] = action;
            all.0[1][usize::from(key)] = action;
        }
        (all, unknown)
    }

    fn read(&mut self, text: &str) -> Vec<String> {
        let mut unknown = Vec::new();
        for (i, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
            let line = line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let Some((layers, keys, action)) = parse(line) else {
                unknown.push(format!("line {}: {line}", i + 1));
                continue;
            };
            for &layer in layers {
                for &key in &keys {
                    self.0[layer as usize][usize::from(key)] = action;
                }
            }
        }
        unknown
    }

    pub(super) fn of(&self, layer: Layer, key: u8) -> u32 {
        self.0[layer as usize][usize::from(key)]
    }

    /// The key does something, in the title or here (not F1: whoever plays
    /// with a controller looks at the guide with it, too).
    pub(super) fn used(&self, key: u8) -> bool {
        [Layer::Foot, Layer::Vehicle].iter().any(|&layer| self.of(layer, key) != 0)
            || (key != F1 && FIXED.iter().any(|&(fixed, _)| fixed == key))
    }

    /// The keys that push a part of the pad, for the key guide: short names,
    /// letters and digits first.
    pub(super) fn keys_of(&self, layer: Layer, pad: Pad) -> String {
        let action = |name: &str| ACTIONS.iter().find(|(n, _)| *n == name).map_or(0, |(_, bit)| *bit);
        let (mut names, directions) = match pad {
            Pad::Named(name) => (self.names(layer, action(name)), &[][..]),
            Pad::LeftStick => (Vec::new(), &["LUp", "LLeft", "LDown", "LRight"][..]),
            Pad::RightStick => (vec!["Mouse".to_owned()], &["RUp", "RLeft", "RDown", "RRight"][..]),
        };
        // A stick's letters in the order of the hand, then the others.
        let all: Vec<_> = directions.iter().flat_map(|d| self.names(layer, action(d))).collect();
        let (first, rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|n| n.len() == 1);
        names.extend(first.into_iter().chain(rest));
        if names.is_empty() {
            return "-".to_owned();
        }
        names.join(" ")
    }

    fn names(&self, layer: Layer, action: u32) -> Vec<String> {
        let does = |key: u8| self.of(layer, key) & action != 0;
        let mut named = [false; 256];
        let mut names = Vec::new();
        for key in (b'0'..=b'9').chain(b'A'..=b'Z').filter(|&key| does(key)) {
            named[usize::from(key)] = true;
            names.push(char::from(key).to_string());
        }
        let wheel = ("Wheel", &[WHEEL_UP, WHEEL_DOWN][..]);
        for (name, keys) in std::iter::once(wheel).chain(KEYS.iter().copied()) {
            if keys.iter().all(|&key| does(key) && !named[usize::from(key)]) {
                keys.iter().for_each(|&key| named[usize::from(key)] = true);
                names.push(short(name).to_owned());
            }
        }
        for key in (0x01..=0xFE_u8).filter(|&key| does(key) && !named[usize::from(key)]) {
            names.push(match key {
                0x70..=0x7B => format!("F{}", key - 0x6F),
                _ => format!("0x{key:02X}"),
            });
        }
        // The wheel and the mouse behind the keys that are there without it.
        names.sort_by_key(|n| n == "Wheel");
        names
    }
}

/// A part of the pad, for the key guide.
#[derive(Clone, Copy, Debug)]
pub(super) enum Pad {
    Named(&'static str),
    LeftStick,
    RightStick,
}

/// A key's name in the key guide, where it is another one.
fn short(name: &'static str) -> &'static str {
    match name {
        "MouseLeft" => "LMB",
        "MouseRight" => "RMB",
        "MouseMiddle" => "MMB",
        "WheelUp" => "Wheel up",
        "WheelDown" => "Wheel down",
        "Up" => "\u{2191}",
        "Down" => "\u{2193}",
        "Left" => "\u{2190}",
        "Right" => "\u{2192}",
        name => name,
    }
}

/// A key file's text, if it is of a key file's size.
fn read_keys(file: impl Read) -> std::io::Result<String> {
    const MOST: u64 = 64 << 10;
    let mut text = String::new();
    file.take(MOST + 1).read_to_string(&mut text)?;
    if text.len() as u64 > MOST {
        return Err(std::io::Error::other("larger than 64 KB"));
    }
    Ok(text)
}

/// The unknown lines as the log has them: the first few, none of them long.
fn told(mut unknown: Vec<String>) -> Vec<String> {
    const LINES: usize = 20;
    const LENGTH: usize = 100;
    let more = unknown.len().saturating_sub(LINES);
    unknown.truncate(LINES);
    for line in &mut unknown {
        if let Some((end, _)) = line.char_indices().nth(LENGTH) {
            line.truncate(end);
        }
    }
    if more > 0 {
        unknown.push(format!("and {more} more"));
    }
    unknown
}

fn parse(line: &str) -> Option<(&'static [Layer], Vec<u8>, u32)> {
    let (key, action) = line.split_once('=')?;
    let (layer, key) = key.split_once('.')?;
    let layers: &'static [Layer] = match layer.trim().to_ascii_lowercase().as_str() {
        "foot" => &[Layer::Foot],
        "vehicle" => &[Layer::Vehicle],
        "all" => &[Layer::Foot, Layer::Vehicle],
        _ => return None,
    };
    let keys = key_codes(key.trim())?;
    if keys.iter().any(|k| FIXED.iter().any(|(fixed, _)| fixed == k)) {
        return None;
    }
    let mut actions = 0;
    for name in action.split('+').map(str::trim) {
        if !name.eq_ignore_ascii_case("None") {
            actions |= ACTIONS.iter().find(|(n, _)| n.eq_ignore_ascii_case(name))?.1;
        }
    }
    Some((layers, keys, actions))
}

fn key_codes(name: &str) -> Option<Vec<u8>> {
    if let &[c] = name.as_bytes()
        && c.is_ascii_alphanumeric()
    {
        return Some(vec![c.to_ascii_uppercase()]);
    }
    let lower = name.to_ascii_lowercase();
    if let Some(code) = lower.strip_prefix("0x") {
        // (0x10 to 0x12 are never seen: the keys report their side.)
        return u8::from_str_radix(code, 16)
            .ok()
            .filter(|c| (0x08..=0xFE).contains(c) && !(0x10..=0x12).contains(c))
            .map(|c| vec![c]);
    }
    if let Some(n) = lower.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()) {
        return (1..=12).contains(&n).then(|| vec![0x6F + n]);
    }
    KEYS.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, k)| k.to_vec())
}

/// The mouse's sensitivity as it is set while the title runs, in percent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sens(u32);

impl Default for Sens {
    fn default() -> Sens {
        Sens(100)
    }
}

impl Sens {
    const STEP: u32 = 10;
    const MOST: u32 = 500;

    /// A file's text; nonsense is nothing, what is too far is the end.
    pub(super) fn read(text: &str) -> Option<Sens> {
        let percent: u32 = text.trim().trim_end_matches('%').trim().parse().ok()?;
        Some(Sens(percent.clamp(Self::STEP, Self::MOST)))
    }

    #[cfg(test)]
    pub(super) fn percent(self) -> u32 {
        self.0
    }

    fn factor(self) -> f32 {
        self.0 as f32 / 100.0
    }

    /// A step up or down.
    pub(super) fn moved(self, up: bool) -> Sens {
        let to = if up { self.0 + Self::STEP } else { self.0.saturating_sub(Self::STEP) };
        Sens(to.clamp(Self::STEP, Self::MOST))
    }

    /// The slider, as text.
    pub(super) fn slider(self, name: &str) -> String {
        let full = (self.0 * 10).div_ceil(Self::MOST).min(10) as usize;
        format!("{name} [{}{}] {}%", "#".repeat(full), "-".repeat(10 - full), self.0)
    }
}

/// The mouse as it is set while the title runs, on top of its settings.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Feel {
    pub sens: Sens,
    /// Up and down, on top.
    pub y: Sens,
    /// While aiming, on top.
    pub aim: Sens,
    /// The other way than the settings say.
    pub invert: bool,
}

impl Feel {
    /// A file's text: the sensitivity in the first line, the others by name.
    pub(super) fn read(text: &str) -> Feel {
        let mut feel = Feel::default();
        for (i, line) in text.lines().enumerate() {
            let (name, value) = line.trim().split_once(' ').unwrap_or(("", line));
            match name {
                "" if i == 0 => feel.sens = Sens::read(value).unwrap_or_default(),
                "y" => feel.y = Sens::read(value).unwrap_or_default(),
                "aim" => feel.aim = Sens::read(value).unwrap_or_default(),
                "invert" => feel.invert = value.trim() == "1",
                _ => {}
            }
        }
        feel
    }

    pub(super) fn text(&self) -> String {
        let Feel { sens, y, aim, invert } = self;
        format!("{}\ny {}\naim {}\ninvert {}\n", sens.0, y.0, aim.0, u8::from(*invert))
    }
}

/// An action's bit by its name.
pub(super) fn action_of(name: &str) -> u32 {
    ACTIONS.iter().find(|(n, _)| *n == name).map_or(0, |(_, bit)| *bit)
}

/// What a key does, as the key file says it.
pub(super) fn action_names(does: u32) -> String {
    let names: Vec<_> = ACTIONS.iter().filter(|(_, bit)| does & bit != 0).map(|(n, _)| *n).collect();
    if names.is_empty() { "None".to_owned() } else { names.join("+") }
}

/// A key's own name in the key file.
pub(super) fn file_key(key: u8) -> Option<String> {
    let named = KEYS.iter().find(|(_, keys)| **keys == [key]).map(|(name, _)| (*name).to_owned());
    match key {
        b'0'..=b'9' | b'A'..=b'Z' => Some(char::from(key).to_string()),
        0x70..=0x7B => Some(format!("F{}", key - 0x6F)),
        0x10..=0x12 => None,
        _ => named.or_else(|| (0x08..=0xFE).contains(&key).then(|| format!("0x{key:02X}"))),
    }
}

/// The key cannot be given anything else.
pub(super) fn fixed(key: u8) -> bool {
    FIXED.iter().any(|&(fixed, _)| fixed == key)
}

/// A key file's text with these lines at its end, and none before that say
/// something else of the same keys.
pub(super) fn with_lines(text: &str, lines: &[String]) -> String {
    let of = |line: &str| {
        let line = line.split('#').next().unwrap_or("");
        line.split_once('=').map(|(key, _)| key.trim().to_ascii_lowercase())
    };
    let new: Vec<_> = lines.iter().filter_map(|l| of(l)).collect();
    let kept = text.lines().filter(|line| of(line).is_none_or(|key| !new.contains(&key)));
    let all: Vec<&str> = kept.chain(lines.iter().map(String::as_str)).collect();
    all.join("\n") + "\n"
}

/// How the mouse turns the view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct MouseSettings {
    /// Seconds of full deflection per count, across and up.
    x: f32,
    y: f32,
    /// On top while aiming.
    aim: f32,
    /// The stick's shortest push: the title ignores shorter ones.
    deadzone: f32,
    /// How long a movement is spread over, in seconds.
    settle: f32,
    /// The most turned after the mouse rests, in seconds.
    queue: f32,
}

impl MouseSettings {
    /// Counts per second of a mouse of [`Self::DPI`] that push the stick all
    /// the way (7 cm a second). No stick goes
    /// faster: above it only `queue` seconds are turned late.
    const FULL_SPEED: f32 = 2200.0;
    const DPI: f32 = 800.0;

    pub(super) fn new(get: impl Fn(&str) -> Option<String>) -> MouseSettings {
        let number = |name: &str, min: f32, max: f32, default: f32| {
            get(name)
                .and_then(|v| v.trim().parse::<f32>().ok())
                .filter(|v| v.is_finite() && *v > 0.0)
                .map_or(default, |v| v.clamp(min, max))
        };
        let per_count = number("VICTORY_MOUSE_SENS", 0.01, 20.0, 1.0)
            * (Self::DPI / number("VICTORY_MOUSE_DPI", 50.0, 64000.0, Self::DPI))
            / number("VICTORY_MOUSE_FULL_SPEED", 50.0, 100_000.0, Self::FULL_SPEED);
        let up = if get("VICTORY_MOUSE_INVERT_Y").is_some_and(|v| super::parse_env_flag(&v)) {
            1.0
        } else {
            // Counts grow downwards, the stick upwards.
            -1.0
        };
        MouseSettings {
            x: per_count,
            y: per_count * up * number("VICTORY_MOUSE_SENS_Y", 0.01, 20.0, 1.0),
            aim: number("VICTORY_MOUSE_AIM", 0.01, 20.0, 1.0),
            deadzone: get("VICTORY_MOUSE_DEADZONE")
                .and_then(|v| v.trim().parse::<f32>().ok())
                .filter(|v| (0.0..0.95).contains(v))
                .unwrap_or(0.24),
            // Two frames of a title at 30: one that looks twice sees the same
            // movement nearly the same size at any moment it comes.
            settle: number("VICTORY_MOUSE_SETTLE_MS", 1.0, 500.0, 67.0) / 1e3,
            queue: number("VICTORY_MOUSE_QUEUE_MS", 1.0, 1000.0, 67.0) / 1e3,
        }
    }
}

/// The mouse's movement as a stick's push.
///
/// Every count owes the view an angle; the title turns the view by the
/// stick's push times the time it is held. What is owed is paid out over
/// `settle` seconds, long enough for a title at 20 frames a second to see
/// every movement and then exactly 0. Up to full deflection the angle turned
/// is the counts' alone, whatever the rate we are polled at, with no
/// acceleration and nothing left over. Of what is faster than that, no more
/// than `queue` seconds are kept: the view does not turn on after the hand.
#[derive(Default)]
struct MouseLook {
    /// Owed: seconds of full deflection, across and up.
    owed: [f32; 2],
    /// Pace it is paid out at, as a push.
    pace: f32,
    /// The push held since the last step.
    held: f32,
    /// Looks of the title seen, and the time since the last one.
    looks: u32,
    since: f32,
}

/// The title's looks at the pad's state.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Reads {
    /// How many.
    pub count: u32,
    /// Seconds from one to the next; 0: not known.
    pub every: f32,
}

impl Reads {
    /// Looks that follow each other sooner than this are one.
    const ONE: f32 = 0.006;
    /// A title that looks once a frame looks this often; another one looks at
    /// its own pace, and which looks turn the view is not known.
    const FRAME: std::ops::Range<f32> = 0.012..0.15;

    /// A look, `after` seconds after the last one.
    pub(super) fn look(&mut self, after: f32) -> bool {
        if after < Self::ONE {
            return false;
        }
        self.count = self.count.wrapping_add(1);
        self.every = if after > 1.0 {
            0.0
        } else if self.every == 0.0 {
            after
        } else {
            self.every + (after - self.every) * 0.2
        };
        true
    }

    fn by_frame(self) -> bool {
        Self::FRAME.contains(&self.every)
    }
}

impl MouseLook {
    /// A title that looks at the pad once a frame is told at each look what
    /// the mouse moved since the last one, all of it in that frame.
    fn step_at(&mut self, turned: [f32; 2], dt: f32, mouse: &MouseSettings, reads: Reads) -> (f32, f32) {
        if !reads.by_frame() {
            return self.step(turned, dt, mouse);
        }
        self.since += dt;
        if self.looks != reads.count {
            // It took the last push, for as long as the last frame was.
            let held = self.held * self.since.min(reads.every * 2.0);
            let owed = self.owed[0].hypot(self.owed[1]);
            let left = (owed - held).max(0.0);
            // (What is left of a frame longer or shorter than the last.)
            let left = if left < reads.every * 0.004 { 0.0 } else { left };
            self.owed = self.owed.map(|v| if owed > 0.0 { v * left / owed } else { 0.0 });
            (self.looks, self.since) = (reads.count, 0.0);
        }
        self.owed = [self.owed[0] + turned[0], self.owed[1] + turned[1]];
        let owed = self.owed[0].hypot(self.owed[1]);
        let most = reads.every.max(mouse.queue);
        if owed > most {
            self.owed = self.owed.map(|v| v * most / owed);
        }
        let owed = owed.min(most);
        if owed <= 1e-7 {
            (self.owed, self.held) = ([0.0; 2], 0.0);
            return (0.0, 0.0);
        }
        self.held = (owed / reads.every).min(1.0);
        let push = mouse.deadzone + (1.0 - mouse.deadzone) * self.held;
        (self.owed[0] / owed * push, self.owed[1] / owed * push)
    }

    /// `turned`: seconds of full deflection asked for since the last step,
    /// `dt` ago.
    fn step(&mut self, turned: [f32; 2], dt: f32, mouse: &MouseSettings) -> (f32, f32) {
        let MouseSettings { deadzone, settle, queue, .. } = *mouse;
        // What the title saw of the last push is paid.
        let owed = self.owed[0].hypot(self.owed[1]);
        let left = owed - self.held * dt;
        if left > 1e-7 {
            self.owed = self.owed.map(|v| v * left / owed);
        } else {
            self.owed = [0.0; 2];
        }
        if turned != [0.0; 2] {
            self.owed = [self.owed[0] + turned[0], self.owed[1] + turned[1]];
            let owed = self.owed[0].hypot(self.owed[1]);
            if owed > queue {
                self.owed = self.owed.map(|v| v * queue / owed);
            }
            self.pace = owed.min(queue) / settle;
        }
        let owed = self.owed[0].hypot(self.owed[1]);
        if owed <= 1e-7 {
            *self = MouseLook::default();
            return (0.0, 0.0);
        }
        // The last push is as long as the time it will be held for.
        self.held = self.pace.min(1.0).min(owed / dt.clamp(0.001, 0.02));
        // Along the movement, past the title's own dead zone. (Both ways
        // together: pushing each axis past it alone would bend small slants.)
        let push = deadzone + (1.0 - deadzone) * self.held;
        (self.owed[0] / owed * push, self.owed[1] / owed * push)
    }
}

/// What the host saw since the last step.
#[derive(Clone, Debug, Default)]
pub(super) struct Input {
    /// Our window has the focus and the stand-in pad is in use.
    pub focused: bool,
    /// Keys held, by virtual key; no mouse buttons.
    pub keys: Vec<u8>,
    /// [`MOUSE_KEYS`] held.
    pub mouse: [bool; 5],
    /// The cursor is inside the window's picture.
    pub inside: bool,
    /// Counts moved, to the right and down.
    pub moved: (i32, i32),
    /// Wheel movement, 120 a notch, up positive.
    pub wheel: i32,
    /// How the title looks at the pad.
    pub reads: Reads,
    /// Since some fixed time.
    pub now: Duration,
}

/// Keyboard and mouse as a pad.
pub(super) struct Kbm {
    pub(super) bindings: Bindings,
    mouse: MouseSettings,
    /// On top of it, chosen while the title runs.
    pub(super) feel: Feel,
    pub(super) layer: Layer,
    /// The mouse is held by the window and turns the view.
    pub(super) locked: bool,
    focused: bool,
    was_focused: bool,
    last: Option<Duration>,
    /// Keys and mouse buttons down at the last step.
    down: [bool; 256],
    /// Down, but not for us until they are let go.
    ignored: [bool; 256],
    /// A key down that changes the layer when it is let go.
    changing: Option<u8>,
    /// The mouse turned the view before: while it is free, the player is in a
    /// menu or elsewhere.
    has_held: bool,
    /// The pause button was pressed at the last step.
    was_menu: bool,
    /// The phone was taken out with its key and not put away since.
    phone: bool,
    /// The same of the map.
    map: bool,
    look: MouseLook,
    wheel: i32,
    wheel_key: u8,
    wheel_from: Duration,
    /// Buttons stay pressed until then.
    until: [Duration; 32],
}

impl Kbm {
    /// The shortest press: the title looks 20 to 60 times a second.
    const PRESS: Duration = Duration::from_millis(52);
    /// Wheel notches kept for later: one press each.
    const NOTCHES: i32 = 3;

    pub(super) fn new(bindings: Bindings, mouse: MouseSettings) -> Kbm {
        Kbm {
            bindings,
            mouse,
            feel: Feel::default(),
            layer: Layer::Foot,
            locked: false,
            focused: false,
            was_focused: false,
            last: None,
            down: [false; 256],
            ignored: [false; 256],
            changing: None,
            has_held: false,
            was_menu: false,
            phone: false,
            map: false,
            look: MouseLook::default(),
            wheel: 0,
            wheel_key: 0,
            wheel_from: Duration::ZERO,
            until: [Duration::ZERO; 32],
        }
    }

    /// Gives the mouse back.
    pub(super) fn free(&mut self, why: &'static str) {
        if self.locked {
            tracing::info!(why, "mouse freed");
        }
        self.locked = false;
        self.look = MouseLook::default();
        self.wheel = 0;
        self.wheel_key = 0;
        // A button held for the title is let go; the next press counts.
        for key in MOUSE_KEYS {
            self.ignored[usize::from(key)] |= self.down[usize::from(key)];
        }
    }

    /// The mouse cannot be held here: its being free says nothing.
    pub(super) fn cannot_hold(&mut self) {
        self.free("the cursor cannot be moved");
        self.has_held = false;
    }

    /// The player looked at something else: what is held now is not ours
    /// until it is let go.
    pub(super) fn swallow(&mut self, held: &[u8]) {
        for &key in held {
            self.ignored[usize::from(key)] = true;
            self.down[usize::from(key)] = true;
        }
        self.look = MouseLook::default();
    }

    pub(super) fn by_hand(&mut self) {
        self.change_layer("by hand");
    }

    /// Other keys. What is held and does something else now waits for a new
    /// press; the rest goes on.
    pub(super) fn rebind(&mut self, bindings: Bindings) {
        let old = std::mem::replace(&mut self.bindings, bindings);
        let new = &self.bindings;
        let other = |key: u8| [Layer::Foot, Layer::Vehicle].iter().any(|&l| old.of(l, key) != new.of(l, key));
        for key in (0x01..=0xFE_u8).filter(|&key| other(key)) {
            self.ignored[usize::from(key)] |= self.down[usize::from(key)];
        }
        self.changing = self.changing.filter(|&key| !other(key));
    }

    fn change_layer(&mut self, why: &'static str) {
        self.layer = self.layer.other();
        tracing::info!(layer = self.layer.name(), why, "key layout");
    }

    /// What a key does now: the wheel scrolls while the phone is out.
    fn does(&self, key: u8) -> u32 {
        match key {
            WHEEL_UP if self.map => RT,
            WHEEL_DOWN if self.map => LT,
            MOUSE_LEFT if self.map => A,
            MOUSE_RIGHT if self.map => B,
            WHEEL_UP if self.phone => UP,
            WHEEL_DOWN if self.phone => DOWN,
            key => self.bindings.of(self.layer, key),
        }
    }

    /// What the keys held do together.
    fn actions(&self, down: &[bool; 256]) -> u32 {
        (0x01..=0xFE_u8)
            .filter(|&key| {
                let held = down[usize::from(key)] && !self.ignored[usize::from(key)];
                held || key == self.wheel_key
            })
            .fold(0, |all, key| all | self.does(key))
    }

    pub(super) fn step(&mut self, input: &Input) -> PadState {
        if !input.focused {
            if self.focused {
                self.free("focus lost");
                self.changing = None;
                self.was_menu = false;
                (self.phone, self.map) = (false, false);
                self.until = [Duration::ZERO; 32];
            }
            self.focused = false;
            self.last = None;
            return PadState::default();
        }
        let now = input.now;
        let dt = self.last.map_or(super::POLL, |last| now.saturating_sub(last));
        self.last = Some(now);

        let mut down = [false; 256];
        for &key in &input.keys {
            down[usize::from(key)] = true;
        }
        for (key, held) in MOUSE_KEYS.into_iter().zip(input.mouse) {
            down[usize::from(key)] = held;
        }
        let is = |key: u8| down[usize::from(key)];
        let gained = !self.focused;
        self.focused = true;
        if gained {
            // What is held now was pressed for another window.
            self.ignored = down;
            self.down = down;
        }
        for (ignored, down) in self.ignored.iter_mut().zip(down) {
            *ignored &= down;
        }
        let was = std::mem::replace(&mut self.down, down);
        let pressed = |key: u8| is(key) && !was[usize::from(key)];

        // The mouse: freed first, so that nothing below can hold it on.
        let leaving = (is(ESC) && !self.ignored[usize::from(ESC)])
            || WIN.into_iter().any(is)
            || (is(TAB) && ALT.into_iter().any(is));
        if is(TAB) && ALT.into_iter().any(is) {
            self.ignored[usize::from(TAB)] = true;
        }
        let was_locked = self.locked;
        if leaving {
            if self.locked {
                self.free("Esc or window key");
            }
        } else if pressed(F2) {
            if self.locked {
                self.free("F2");
            } else {
                self.locked = true;
            }
        } else if !self.locked && input.inside {
            // A click into the window, or the click that brought it back to
            // the front (but not a button held when it first appeared).
            self.locked = pressed(MOUSE_LEFT) || (gained && self.was_focused && is(MOUSE_LEFT));
        }
        self.was_focused = true;
        if self.locked && !was_locked {
            tracing::info!("mouse held by the window (Esc or F2 frees it)");
            self.look = MouseLook::default();
        }
        for key in MOUSE_KEYS {
            // Only what is pressed while the mouse turns the view reaches the
            // title: not the click that took it, not one on a window frame.
            if is(key) && !(self.locked && was_locked) {
                self.ignored[usize::from(key)] = true;
            }
        }

        // The wheel, a press a notch.
        if self.locked && was_locked {
            self.has_held = true;
            if (input.wheel < 0) != (self.wheel < 0) && input.wheel != 0 {
                self.wheel = 0;
            }
            self.wheel = (self.wheel + input.wheel).clamp(-120 * Self::NOTCHES, 120 * Self::NOTCHES);
            if self.wheel.abs() >= 120 && now >= self.wheel_from + 2 * Self::PRESS {
                self.wheel_key = if self.wheel > 0 { WHEEL_UP } else { WHEEL_DOWN };
                self.wheel -= 120 * self.wheel.signum();
                self.wheel_from = now;
            }
        }
        if self.wheel_key != 0 && now >= self.wheel_from + Self::PRESS {
            self.wheel_key = 0;
        }

        // The layer. (Key states, not key messages: a held key is one press.)
        if pressed(CAPS) && !self.ignored[usize::from(CAPS)] {
            self.change_layer("Caps Lock");
        }
        if let Some(key) = self.changing
            && !is(key)
            && key != self.wheel_key
        {
            self.changing = None;
            self.change_layer("enter or leave key");
        }
        let mut actions = self.actions(&down);
        for key in 0x01..=0xFE_u8 {
            let begun = if key == self.wheel_key {
                now == self.wheel_from
            } else {
                pressed(key) && !self.ignored[usize::from(key)]
            };
            // (Pressed in a menu, where the mouse is free, it means no vehicle.)
            let playing = self.locked || !self.has_held;
            if begun && playing && self.bindings.of(self.layer, key) & LAYER != 0 {
                self.changing = Some(key);
            }
            if begun && self.bindings.of(self.layer, key) & MAP != 0 {
                let press = if self.map { B } else { VIEW };
                (self.phone, self.map) = (false, !self.map);
                self.until[press.trailing_zeros() as usize] = now + Self::PRESS;
            } else if begun && self.map && (key == 0x08 || key == MOUSE_RIGHT) {
                // (What it presses, B, is on its way.)
                self.map = false;
                if key == MOUSE_RIGHT {
                    // Held on it is no aiming.
                    self.ignored[usize::from(key)] = true;
                    self.until[B.trailing_zeros() as usize] = now + Self::PRESS;
                }
            } else if begun && self.bindings.of(self.layer, key) & PHONE != 0 {
                let press = if self.phone { B } else { UP };
                self.phone = !self.phone;
                self.until[press.trailing_zeros() as usize] = now + Self::PRESS;
            } else if begun && self.bindings.of(self.layer, key) & (MENU | LAYER) != 0 {
                // Paused or at a vehicle's door: it is away.
                self.phone = false;
                self.map &= self.bindings.of(self.layer, key) & MENU == 0;
            } else if begun && key == 0x08 {
                // Backspace put it away, or went back in it: the next press
                // takes it out.
                self.phone = false;
            }
        }
        // Whatever pauses frees the mouse: a key, a button or the wheel.
        let menu = actions & MENU != 0;
        if menu && !self.was_menu && self.locked {
            self.free("menu");
            // The press that did it still reaches the title; the mouse's
            // other buttons do not.
            actions = self.actions(&down) | MENU;
        }
        self.was_menu = menu;

        // Short presses last until the title has looked.
        for (bit, until) in self.until.iter_mut().enumerate() {
            let this = 1u32 << bit;
            if this & (BUTTONS | LT | RT) == 0 {
                continue;
            }
            if actions & this != 0 {
                if *until == Duration::ZERO {
                    *until = now + Self::PRESS;
                }
            } else if now < *until {
                actions |= this;
            } else {
                *until = Duration::ZERO;
            }
        }

        let mut pad = pad_of(actions);
        if self.locked && was_locked {
            let aiming = !self.map && (is(MOUSE_RIGHT) && !self.ignored[usize::from(MOUSE_RIGHT)])
                || (self.layer == Layer::Foot && actions & LT != 0);
            let scale = self.feel.sens.factor()
                * if aiming { self.mouse.aim * self.feel.aim.factor() } else { 1.0 };
            let up = self.feel.y.factor() * if self.feel.invert { -1.0 } else { 1.0 };
            let turned = [
                input.moved.0 as f32 * self.mouse.x * scale,
                input.moved.1 as f32 * self.mouse.y * scale * up,
            ];
            let (x, y) = self.look.step_at(turned, dt.as_secs_f32(), &self.mouse, input.reads);
            let turn = if self.map {
                PadState { left_x: x, left_y: y, ..Default::default() }
            } else {
                PadState { right_x: x, right_y: y, ..Default::default() }
            };
            pad = super::merged(pad, turn);
        }
        pad
    }
}

fn pad_of(actions: u32) -> PadState {
    let on = |bit: u32| if actions & bit != 0 { 1.0 } else { 0.0 };
    // A stick pushed two ways at once is still on its circle.
    let stick = |x: f32, y: f32| {
        let length = x.hypot(y).max(1.0);
        (x / length, y / length)
    };
    let (left_x, left_y) = stick(on(L_RIGHT) - on(L_LEFT), on(L_UP) - on(L_DOWN));
    let (right_x, right_y) = stick(on(R_RIGHT) - on(R_LEFT), on(R_UP) - on(R_DOWN));
    PadState {
        buttons: actions & BUTTONS,
        left_trigger: on(LT),
        right_trigger: on(RT),
        left_x,
        left_y,
        right_x,
        right_y,
    }
}

/// Where the mouse's movement comes from (`VICTORY_MOUSE_RAW`: `1` raw input,
/// `0` the cursor put back to the middle, anything else: found out).
///
/// Raw input is the better one: counts of the mouse itself, no pointer
/// acceleration, nothing lost at the edges. Putting the cursor back is the
/// fallback; under Wine with XWayland it may do nothing. Found out: raw events
/// always win, also after the fallback was taken; the fallback is taken when
/// the cursor moved several times and no raw event came, sooner before any
/// came than after. Only one of the two is ever counted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Way {
    Raw,
    Warp,
}

pub(super) struct Motion {
    pub(super) way: Option<Way>,
    /// Nobody asked for a way: raw input is taken whenever it comes.
    auto: bool,
    at: (i32, i32),
    /// How far we put the cursor at last, and when.
    put: Option<((i32, i32), Duration)>,
    /// Cursor movements with no raw event, since when, and the last one.
    moves: u32,
    since: Duration,
    last: Duration,
}

impl Motion {
    /// The fallback needs that many movements over that time...
    const MOVES: u32 = 4;
    const WAIT: Duration = Duration::from_millis(120);
    /// ...and, where raw events came before, so many and so long.
    const MOVES_LATE: u32 = 8;
    const WAIT_LATE: Duration = Duration::from_millis(300);
    /// ...with no pause longer than that between two.
    const PAUSE: Duration = Duration::from_millis(500);
    /// That long the host may still tell the place before or after a put.
    const PUT: Duration = Duration::from_millis(500);
    /// Shorter puts look like movement, and are no harm as such.
    const SHORT: i32 = 32;

    pub(super) fn new(asked: Option<&str>) -> Motion {
        let way = match asked.map(str::trim) {
            Some("0") => Some(Way::Warp),
            Some("1") => Some(Way::Raw),
            _ => None,
        };
        Motion {
            way,
            auto: way.is_none(),
            at: (0, 0),
            put: None,
            moves: 0,
            since: Duration::ZERO,
            last: Duration::ZERO,
        }
    }

    /// The mouse was just locked, with the cursor at `at`.
    pub(super) fn start(&mut self, at: (i32, i32)) {
        self.at = at;
        self.put = None;
        self.moves = 0;
    }

    /// We asked for the cursor, at `from`, to be at `to`, and were told it is
    /// `at` now. That is no movement; and neither is being told otherwise
    /// later (the host may tell a place it only remembers).
    pub(super) fn placed(&mut self, from: (i32, i32), to: (i32, i32), at: (i32, i32), now: Duration) {
        self.at = at;
        let to = if at == from { to } else { at };
        let by = (to.0 - from.0, to.1 - from.1);
        self.put = (by.0.abs().max(by.1.abs()) >= Self::SHORT).then_some((by, now));
    }

    /// A raw event came (also one nobody counts): raw input works.
    pub(super) fn raw_came(&mut self) {
        if self.auto {
            self.way = Some(Way::Raw);
            self.moves = 0;
        }
    }

    /// The cursor's own movement: not what our putting it did.
    fn cursor(&mut self, at: (i32, i32), now: Duration) -> (i32, i32) {
        let by = (at.0 - self.at.0, at.1 - self.at.1);
        self.at = at;
        let Some((put, _)) = self.put.filter(|&(_, when)| now.saturating_sub(when) < Self::PUT) else {
            self.put = None;
            return by;
        };
        // It arrives late, or did not stay: the put is in it, either way on.
        [by, (by.0 - put.0, by.1 - put.1), (by.0 + put.0, by.1 + put.1)]
            .into_iter()
            .min_by_key(|v| i64::from(v.0).pow(2) + i64::from(v.1).pow(2))
            .unwrap_or(by)
    }

    /// The counts moved. `raw`: those of the events that came, if any did.
    pub(super) fn step(&mut self, raw: Option<(i32, i32)>, at: (i32, i32), now: Duration) -> (i32, i32) {
        let by = self.cursor(at, now);
        if raw.is_some() {
            self.raw_came();
        }
        let (moves, wait) = match self.way {
            Some(Way::Raw) if !self.auto || raw.is_some() => return raw.unwrap_or_default(),
            // (Those that came while the mouse was free may be all there are.)
            Some(Way::Raw) => (Self::MOVES_LATE, Self::WAIT_LATE),
            Some(Way::Warp) => return by,
            None => (Self::MOVES, Self::WAIT),
        };
        if by == (0, 0) {
            return by;
        }
        if self.moves == 0 || now.saturating_sub(self.last) > Self::PAUSE {
            self.moves = 0;
            self.since = now;
        }
        self.moves += 1;
        self.last = now;
        if self.moves < moves || now.saturating_sub(self.since) < wait {
            return (0, 0);
        }
        self.way = Some(Way::Warp);
        by
    }
}

/// A whole notch is 120; the window procedure and the poll are two threads.
pub(super) static WHEEL: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// The host's side: files, the cursor and the raw input thread.
#[cfg(windows)]
pub(super) mod live {
    use std::path::{Path, PathBuf};
    use std::sync::LazyLock;
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, Ordering};

    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::Input::{
        GetRawInputData, HRAWINPUT, MOUSE_MOVE_ABSOLUTE, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
        RID_INPUT, RIDEV_INPUTSINK, RIM_TYPEMOUSE, RegisterRawInputDevices,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging as wm;

    use super::super::guide::Settled;
    use super::*;

    /// Whether `VICTORY_KBM` is on.
    pub(crate) fn enabled() -> bool {
        static ON: LazyLock<bool> = LazyLock::new(|| {
            let var = |name: &str| std::env::var(name).ok();
            asked(var("VICTORY_KBM").as_deref(), var("VICTORY_KBM_PC").as_deref())
        });
        *ON
    }

    /// `keys.txt` (`VICTORY_KBM_FILE`, else beside the data folder's parent,
    /// where the launch scripts keep their things).
    fn file() -> Option<PathBuf> {
        if let Some(path) = std::env::var_os("VICTORY_KBM_FILE").filter(|p| !p.is_empty()) {
            return Some(path.into());
        }
        let data = PathBuf::from(std::env::var_os("VICTORY_DATA_DIR")?);
        Some(data.parent()?.parent()?.join("keys.txt"))
    }

    /// The keys as the file says (no file is the default keys).
    fn bindings(path: Option<&Path>) -> std::io::Result<Bindings> {
        let text = match path.map(|path| std::fs::File::open(path).and_then(read_keys)) {
            Some(Ok(text)) => {
                tracing::info!(path = %path.unwrap_or(Path::new("")).display(), "keys from the file");
                text
            }
            Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(e);
            }
            _ => String::new(),
        };
        let (bindings, unknown) = Bindings::new(&text);
        if !unknown.is_empty() {
            tracing::warn!(unknown = ?told(unknown), "key file lines ignored");
        }
        Ok(bindings)
    }

    /// The sensitivity set while the title runs, beside the key file.
    fn sens_file() -> Option<PathBuf> {
        Some(file()?.with_file_name("mouse.txt"))
    }

    /// Keeps it for the next start; the old one stays if it cannot be written.
    pub(crate) fn keep(feel: Feel) {
        let Some(path) = sens_file() else { return };
        let new = path.with_extension("txt.new");
        let kept = std::fs::write(&new, feel.text()).and_then(|()| std::fs::rename(&new, &path));
        match kept {
            Ok(()) => tracing::info!(?feel, "mouse settings kept"),
            Err(e) => tracing::warn!(path = %path.display(), %e, "mouse settings not kept"),
        }
    }

    /// The key file's text; nothing if there is none. `None`: not readable.
    pub(crate) fn keys_text() -> Option<String> {
        match std::fs::File::open(file()?).and_then(read_keys) {
            Ok(text) => Some(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(String::new()),
            Err(_) => None,
        }
    }

    /// Writes the key file, all of it or nothing; the old one stays beside it.
    pub(crate) fn write_keys(text: &str) -> bool {
        let Some(path) = file() else { return false };
        let new = path.with_extension("txt.new");
        if path.exists() && std::fs::copy(&path, path.with_extension("txt.old")).is_err() {
            return false;
        }
        let written = std::fs::write(&new, text).and_then(|()| std::fs::rename(&new, &path));
        if let Err(e) = &written {
            tracing::warn!(path = %path.display(), %e, "key file not written");
        }
        written.is_ok()
    }

    type Stamp = Option<(std::time::SystemTime, u64)>;

    /// Looks whether the key file was written while the title runs.
    pub(crate) struct Watch {
        path: Option<PathBuf>,
        file: Settled<Stamp>,
        /// It could not be read; told once.
        failed: bool,
    }

    impl Watch {
        pub(super) fn of(path: Option<PathBuf>) -> Watch {
            let file = Settled::new(Self::stamp(path.as_deref()));
            Watch { path, file, failed: false }
        }
        fn stamp(path: Option<&Path>) -> Stamp {
            let of = std::fs::metadata(path?).ok()?;
            Some((of.modified().ok()?, of.len()))
        }
        /// The keys, if they were written.
        pub(crate) fn rebound(&mut self, now: Duration) -> Option<Bindings> {
            let path = self.path.as_deref()?;
            let changed = self.file.changed(now, || Self::stamp(Some(path)));
            changed.then(|| self.read()).flatten()
        }
        /// The keys now; if they cannot be read (an editor may hold the file),
        /// it is tried again at the next looks.
        pub(super) fn read(&mut self) -> Option<Bindings> {
            match bindings(self.path.as_deref()) {
                Ok(bindings) => {
                    self.failed = false;
                    Some(bindings)
                }
                Err(e) => {
                    if !std::mem::replace(&mut self.failed, true) {
                        tracing::warn!(%e, "key file not read; tried again each second");
                    }
                    self.file.again();
                    None
                }
            }
        }
    }

    pub(crate) fn load() -> (Kbm, Watch) {
        let path = file();
        if let Some(path) = &path
            && std::env::var("VICTORY_KBM_WRITE").is_ok_and(|v| super::super::parse_env_flag(&v))
            && !path.exists()
        {
            match std::fs::write(path, DEFAULTS) {
                Ok(()) => tracing::info!(path = %path.display(), "key file written"),
                Err(e) => tracing::warn!(path = %path.display(), %e, "key file not written"),
            }
        }
        // (Looked at before it is read: what is written meanwhile is seen.)
        let mut watch = Watch::of(path);
        let bindings = watch.read().unwrap_or_else(|| Bindings::new("").0);
        let mouse = MouseSettings::new(|name| std::env::var(name).ok());
        let mut kbm = Kbm::new(bindings, mouse);
        if let Some(sens) = sens_file().and_then(|path| std::fs::read_to_string(path).ok()) {
            kbm.feel = Feel::read(&sens);
        }
        tracing::info!(?mouse, feel = ?kbm.feel, "keyboard and mouse play");
        (kbm, watch)
    }

    static RAW_X: AtomicI32 = AtomicI32::new(0);
    static RAW_Y: AtomicI32 = AtomicI32::new(0);
    static RAW_CAME: AtomicBool = AtomicBool::new(false);
    /// 0: starting, 1: registered, 2: failed.
    static RAW_STATE: AtomicU8 = AtomicU8::new(0);

    /// Counts since the last call, if any event came.
    pub(crate) fn raw_moved() -> Option<(i32, i32)> {
        RAW_CAME.swap(false, Ordering::Acquire).then(|| {
            (RAW_X.swap(0, Ordering::Relaxed), RAW_Y.swap(0, Ordering::Relaxed))
        })
    }

    pub(crate) fn raw_failed() -> bool {
        RAW_STATE.load(Ordering::Relaxed) == 2
    }

    #[cfg(test)]
    pub(crate) fn raw_registered() -> bool {
        RAW_STATE.load(Ordering::Relaxed) == 1
    }

    /// A thread with a message window of its own that adds up the mouse's
    /// raw movement. The title's window and its messages are not touched.
    pub(crate) fn start_raw() {
        let thread = std::thread::Builder::new().name("raw mouse".into()).spawn(|| {
            let name: Vec<u16> = "STATIC\0".encode_utf16().collect();
            // SAFETY: a message-only window of a system class, on this thread.
            let hwnd: HWND = unsafe {
                wm::CreateWindowExW(
                    0,
                    name.as_ptr(),
                    std::ptr::null(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    wm::HWND_MESSAGE,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                )
            };
            // Mice (generic desktop page, usage 2). "Sink": a message window
            // is never in front; what comes while the mouse is free is
            // dropped by the poll.
            let device = RAWINPUTDEVICE {
                usUsagePage: 1,
                usUsage: 2,
                dwFlags: RIDEV_INPUTSINK,
                hwndTarget: hwnd,
            };
            // SAFETY: one sized device, and our own window.
            let registered = !hwnd.is_null()
                && unsafe {
                    RegisterRawInputDevices(&device, 1, size_of::<RAWINPUTDEVICE>() as u32)
                } != 0;
            RAW_STATE.store(if registered { 1 } else { 2 }, Ordering::Relaxed);
            if !registered {
                tracing::warn!("raw mouse input not available");
                return;
            }
            let mut absolute = None;
            let mut message = wm::MSG::default();
            // SAFETY: this thread's own queue, and room for a message.
            while unsafe { wm::GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) } > 0 {
                if message.message == wm::WM_INPUT {
                    count(message.lParam as HRAWINPUT, &mut absolute);
                }
                // SAFETY: the message just received (the default procedure
                // frees its raw input).
                unsafe { wm::DispatchMessageW(&message) };
            }
        });
        if thread.is_err() {
            RAW_STATE.store(2, Ordering::Relaxed);
        }
    }

    fn count(input: HRAWINPUT, absolute: &mut Option<(i32, i32)>) {
        let mut raw = RAWINPUT::default();
        let mut size = size_of::<RAWINPUT>() as u32;
        // SAFETY: room for `size` bytes; mouse input is never longer.
        let read = unsafe {
            GetRawInputData(
                input,
                RID_INPUT,
                (&raw mut raw).cast(),
                &mut size,
                size_of::<RAWINPUTHEADER>() as u32,
            )
        };
        if read == u32::MAX || read == 0 || raw.header.dwType != RIM_TYPEMOUSE {
            return;
        }
        // SAFETY: its type says mouse.
        let mouse = unsafe { raw.data.mouse };
        let mut by = (mouse.lLastX, mouse.lLastY);
        if mouse.usFlags & MOUSE_MOVE_ABSOLUTE != 0 {
            // A tablet or a remote desktop: places, 65536 to the screen.
            // SAFETY: plain queries.
            let (w, h) = unsafe {
                (wm::GetSystemMetrics(wm::SM_CXSCREEN), wm::GetSystemMetrics(wm::SM_CYSCREEN))
            };
            let at = (
                (i64::from(by.0) * i64::from(w) / 65536) as i32,
                (i64::from(by.1) * i64::from(h) / 65536) as i32,
            );
            let before = absolute.replace(at).unwrap_or(at);
            by = (at.0 - before.0, at.1 - before.1);
        }
        // (A button or the wheel alone moves nothing and proves nothing.)
        if by != (0, 0) {
            RAW_X.fetch_add(by.0, Ordering::Relaxed);
            RAW_Y.fetch_add(by.1, Ordering::Relaxed);
            RAW_CAME.store(true, Ordering::Release);
        }
    }
}

#[cfg(test)]
#[path = "kbm_tests.rs"]
mod tests;
