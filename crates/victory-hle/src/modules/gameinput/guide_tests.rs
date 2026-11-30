use super::super::{A, KeyState, RIGHT_STICK, Y};
use super::*;

const MS: fn(u64) -> Duration = Duration::from_millis;

fn keys_in(device: Device, layer: Layer, file: &str) -> impl Fn(&str) -> (String, String) {
    let (bindings, unknown) = Bindings::new(file);
    assert!(unknown.is_empty(), "{unknown:?}");
    let (_, rows) = text(device, layer, &bindings);
    move |button| {
        let mut found = rows.iter().filter(|r| r.0 == button);
        let row = found.next().unwrap_or_else(|| panic!("no row {button}"));
        (row.1.clone(), row.2.clone())
    }
}

fn is(key: &str, does: &str) -> (String, String) {
    (key.into(), does.into())
}

#[test]
fn the_rows_are_the_keys_in_use() {
    let foot = keys_in(Device::Keys, Layer::Foot, "");
    assert_eq!(foot("L stick"), is("W A S D", "Move"));
    assert_eq!(foot("R stick"), is("Mouse I J K L", "Look"));
    assert_eq!(foot("RT"), is("LMB", "Fire"));
    assert_eq!(foot("LT"), is("RMB", "Aim"));
    assert_eq!(foot("LB"), is("Tab", "Weapon wheel (hold)"));
    assert_eq!(foot("A"), is("Space Enter", "Jump, accept"));
    assert_eq!(foot("Y"), is("F", "Interact, enter"));
    assert_eq!(foot("L3"), is("Ctrl", "Crouch"));
    assert_eq!(foot("Menu"), is("Esc", "Pause"));
    assert_eq!(foot("D-pad right"), is("4 E \u{2192}", "Interact"));
    let vehicle = keys_in(Device::Keys, Layer::Vehicle, "");
    assert_eq!(vehicle("L stick"), is("A D Num8 Num5", "Steer"));
    assert_eq!(vehicle("RT"), is("W", "Accelerate"));
    assert_eq!(vehicle("LT"), is("S", "Brake, reverse"));
    assert_eq!(vehicle("RB"), is("Space", "Handbrake"));
    assert_eq!(vehicle("LB"), is("Tab", "Weapon wheel (hold)"));
    assert_eq!(vehicle("Y").1, "Leave");
    // Own keys; one side of two; a key without a name; none at all.
    let own = keys_in(
        Device::Keys,
        Layer::Foot,
        "foot.Q = None\nfoot.F9 = RB\nfoot.RShift = X\nall.0xBC = L3\nall.V = None\nall.C = None",
    );
    assert_eq!(own("RB").0, "F9");
    assert_eq!(own("A").0, "Space Enter");
    assert_eq!(own("X").0, "X Shift");
    assert_eq!(own("L3").0, "Ctrl 0xBC");
    assert_eq!(own("LB").0, "Tab");
    assert_eq!(own("View").0, "-");
}

#[test]
fn a_controllers_rows_name_no_keys_and_both_layouts() {
    let (bindings, _) = Bindings::new("");
    let foot = text(Device::Controller, Layer::Foot, &bindings);
    assert_eq!(foot, text(Device::Controller, Layer::Vehicle, &bindings));
    assert_eq!(foot.0, "Controller");
    let pad = keys_in(Device::Controller, Layer::Foot, "");
    assert_eq!(pad("RT"), is("", "Fire / Accelerate"));
    assert_eq!(pad("Menu"), is("", "Pause"));
}

/// The guide shows 24 rows, and cuts what is longer than its columns.
#[test]
fn every_row_fits_the_guide() {
    for device in [Device::Keys, Device::Controller] {
        for layer in [Layer::Foot, Layer::Vehicle] {
            let (title, rows) = text(device, layer, &Bindings::new("").0);
            assert!(rows.len() <= 24 && title.len() <= 36);
            for (button, key, does) in rows {
                let long = [(&button, 12), (&key, 18), (&does, 36)];
                assert!(long.iter().all(|(t, most)| t.chars().count() <= *most), "{button} {key} {does}");
                assert!(device == Device::Controller && !button.is_empty() || !key.is_empty());
            }
        }
    }
}

struct Hands {
    used: Used,
    now: Duration,
}

impl Hands {
    fn new(device: Device) -> Hands {
        let mut hands = Hands { used: Used::new(), now: MS(5000) };
        hands.step(Some(Hand::default()), Some(PadState::default()));
        hands.used.device = device;
        hands
    }
    fn step(&mut self, hand: Option<Hand>, pad: Option<PadState>) -> Device {
        self.now += MS(8);
        self.used.step(hand.as_ref(), pad, self.now);
        self.used.device
    }
    fn pad(&mut self, pad: PadState) -> Device {
        self.step(Some(Hand::default()), Some(pad))
    }
    fn keys(&mut self, down: &[u8]) -> Device {
        self.step(Some(Hand { down: down.to_vec(), ..Default::default() }), Some(PadState::default()))
    }
    fn mouse(&mut self, moved: (i32, i32)) -> Device {
        self.step(Some(Hand { moved, ..Default::default() }), Some(PadState::default()))
    }
}

fn stick(x: f32, y: f32) -> PadState {
    PadState { left_x: x, left_y: y, ..Default::default() }
}

#[test]
fn a_resting_pad_changes_nothing() {
    let mut hands = Hands::new(Device::Keys);
    for i in 0..5000 {
        // Off the middle, and trembling around every mark there is.
        let v = [0.02, 0.2, 0.24, 0.29, 0.31, 0.44][i % 6];
        let rests = PadState { left_trigger: v, right_x: -v, ..stick(v * 0.7, -v * 0.7) };
        assert_eq!(hands.pad(rests), Device::Keys);
    }
}

#[test]
fn every_clear_push_of_a_pad_is_the_controller() {
    for pad in [
        stick(0.5, 0.0),
        stick(-0.4, -0.4),
        PadState { right_y: -0.6, ..Default::default() },
        PadState { left_trigger: 0.5, ..Default::default() },
        PadState { right_trigger: 1.0, ..Default::default() },
        PadState { buttons: A, ..Default::default() },
    ] {
        let mut hands = Hands::new(Device::Keys);
        assert_eq!(hands.pad(pad), Device::Controller, "{pad:?}");
    }
}

#[test]
fn what_stays_pushed_counts_once() {
    let mut hands = Hands::new(Device::Keys);
    let stuck = PadState { buttons: Y, ..stick(0.8, 0.0) };
    assert_eq!(hands.pad(stuck), Device::Controller);
    let key = Hand { down: vec![b'W'], ..Default::default() };
    assert_eq!(hands.step(Some(key.clone()), Some(stuck)), Device::Keys);
    for v in [0.8, 0.44, 0.46, 0.31, 0.5] {
        // Held, it trembles around the mark without being a push again.
        let stuck = PadState { left_x: v, ..stuck };
        assert_eq!(hands.step(Some(key.clone()), Some(stuck)), Device::Keys);
    }
    assert_eq!(hands.step(Some(key.clone()), Some(stick(0.0, 0.0))), Device::Keys);
    assert_eq!(hands.step(Some(key), Some(stuck)), Device::Controller);
}

#[test]
fn a_controller_that_connects_changes_nothing_until_it_is_used() {
    let mut hands = Hands::new(Device::Keys);
    hands.step(Some(Hand::default()), None);
    let held = PadState { buttons: A, ..stick(0.9, 0.0) };
    assert_eq!(hands.pad(held), Device::Keys);
    // And one that goes changes nothing either.
    hands.used.device = Device::Controller;
    assert_eq!(hands.step(Some(Hand::default()), None), Device::Controller);
}

#[test]
fn a_nudged_mouse_changes_nothing() {
    let mut hands = Hands::new(Device::Controller);
    for i in 0..5000 {
        // A trembling desk, a sensor that creeps, a nudge each second.
        let moved = match i % 125 {
            0 => (60, 30),
            n if n % 2 == 0 => (1, 0),
            _ => (-1, 1),
        };
        assert_eq!(hands.mouse(moved), Device::Controller, "{i}");
    }
}

#[test]
fn a_moved_mouse_a_notch_a_button_and_a_key_are_the_keys() {
    let mut hands = Hands::new(Device::Controller);
    let moved: Vec<_> = (0..8).map(|_| hands.mouse((-10, 10))).collect();
    assert_eq!((moved[2], moved[7]), (Device::Controller, Device::Keys));
    let mut hands = Hands::new(Device::Controller);
    let notch = |wheel| Some(Hand { wheel, ..Default::default() });
    assert_eq!(hands.step(notch(30), None), Device::Controller);
    assert_eq!(hands.step(notch(-90), None), Device::Controller, "back is not on");
    assert_eq!(hands.step(notch(-30), None), Device::Keys);
    // Fine wheels: parts of a notch, close together.
    let mut hands = Hands::new(Device::Controller);
    for (part, device) in [(40, Device::Controller), (40, Device::Controller), (40, Device::Keys)] {
        assert_eq!(hands.step(notch(part), None), device);
    }
    let mut hands = Hands::new(Device::Controller);
    for _ in 0..100 {
        hands.now += MS(400);
        assert_eq!(hands.step(notch(100), None), Device::Controller);
    }
    for key in [b'W', 0x01] {
        assert_eq!(Hands::new(Device::Controller).keys(&[key]), Device::Keys);
    }
}

#[test]
fn keys_held_from_another_window_or_held_on_change_nothing() {
    let mut hands = Hands::new(Device::Controller);
    hands.step(None, None);
    for _ in 0..50 {
        assert_eq!(hands.keys(b"W"), Device::Controller);
    }
    assert_eq!(hands.keys(b"WD"), Device::Keys);
    hands.used.device = Device::Controller;
    assert_eq!(hands.keys(b"WD"), Device::Controller);
    assert_eq!(hands.keys(b"D"), Device::Controller);
}

#[test]
fn only_changes_are_told() {
    let (bindings, _) = Bindings::new("");
    let mut told = Told::new();
    let tell = |told: &mut Told, hand: Hand, pad: PadState, layer, at: u64| {
        told.step(Some(&hand), Some(pad), MS(at), layer, &bindings).map(|t| t.0.clone())
    };
    let (hand, rest) = (Hand::default, PadState::default);
    assert_eq!(tell(&mut told, hand(), rest(), Layer::Foot, 0).unwrap(), "Keyboard and mouse, on foot");
    for i in 1..1000 {
        assert_eq!(tell(&mut told, hand(), stick(0.1, 0.1), Layer::Foot, i), None);
    }
    assert_eq!(tell(&mut told, hand(), rest(), Layer::Vehicle, 1001).unwrap(), "Keyboard and mouse, vehicle");
    let push = PadState { buttons: RIGHT_STICK, ..Default::default() };
    assert_eq!(tell(&mut told, hand(), push, Layer::Vehicle, 1002).unwrap(), "Controller");
    // A controller's rows are the same in both layouts.
    assert_eq!(tell(&mut told, hand(), push, Layer::Foot, 1003), None);
    let press = Hand { down: vec![b'W'], ..Default::default() };
    assert_eq!(tell(&mut told, press, rest(), Layer::Foot, 1004).unwrap(), "Keyboard and mouse, on foot");
    // Keys read again that are the same tell nothing.
    told.rebound();
    assert_eq!(tell(&mut told, hand(), rest(), Layer::Foot, 1005), None);
    // The rows are put together for a change alone, not at each poll.
    assert_eq!(told.made, 6);
}

#[test]
fn a_file_is_read_once_when_it_was_written() {
    let mut file = Settled::new(1);
    let mut at = 0;
    let mut look = |is| {
        at += 1000;
        file.changed(MS(at), || is)
    };
    assert_eq!([1, 1, 2, 3, 3, 3].map(&mut look), [false, false, false, false, true, false]);
    // Written and put back; looked at once a second.
    assert_eq!([4, 3, 3].map(&mut look), [false; 3]);
    assert!(!file.changed(MS(at), || panic!("too early")));
    // It could not be read: once more, when it lies still.
    file.again();
    let mut look = |is| {
        at += 1000;
        file.changed(MS(at), || is)
    };
    assert_eq!([3, 3, 4, 4, 4].map(&mut look), [true, false, false, true, false]);
}

/// Not asked for (the tests' environment does not): nothing of it begins.
#[cfg(windows)]
#[test]
fn nothing_is_told_without_the_switch() {
    use super::super::{Source, host::Host, kbm};
    assert!(!kbm::live::enabled());
    let mut host = Host::default();
    let key = KeyState { virtual_key: b'W', ..Default::default() };
    assert_eq!(host.stand_in(&[key], Some(stick(1.0, 0.0)), true).left_y, 1.0);
    assert!(!host.plays());
}
