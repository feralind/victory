use super::*;

const MS: fn(u64) -> Duration = Duration::from_millis;
const Z: Duration = Duration::ZERO;

/// What the rules are tried at; the default is another.
const SPEED: f32 = 6400.0;

fn plain() -> MouseSettings {
    with(&[])
}

fn with(vars: &'static [(&str, &str)]) -> MouseSettings {
    MouseSettings::new(|name| {
        let given = vars.iter().find(|(n, _)| *n == name).map(|(_, v)| v.to_string());
        given.or_else(|| (name == "VICTORY_MOUSE_FULL_SPEED").then(|| SPEED.to_string()))
    })
}

/// Keyboard and mouse play with a hand on the clock.
struct Run {
    kbm: Kbm,
    at: Input,
}

impl Run {
    fn with(file: &str, mouse: MouseSettings) -> Run {
        let (bindings, unknown) = Bindings::new(file);
        assert!(unknown.is_empty(), "{unknown:?}");
        let mut run = Run {
            kbm: Kbm::new(bindings, mouse),
            at: Input { focused: true, inside: true, now: MS(1000), ..Default::default() },
        };
        run.step();
        run
    }
    fn new() -> Run {
        Run::with("", plain())
    }
    /// The mouse already held.
    fn locked() -> Run {
        let mut run = Run::new();
        run.tap(F2);
        assert!(run.kbm.locked);
        run
    }
    fn step(&mut self) -> PadState {
        self.at.now += MS(8);
        let pad = self.kbm.step(&self.at);
        self.at.moved = (0, 0);
        self.at.wheel = 0;
        pad
    }
    fn hold(&mut self, keys: &[u8]) -> PadState {
        self.at.keys = keys.to_vec();
        self.step()
    }
    /// Everything let go, and every short press over.
    fn rest(&mut self) -> PadState {
        self.at.keys.clear();
        self.at.mouse = [false; 5];
        for _ in 0..30 {
            self.step();
        }
        self.step()
    }
    fn tap(&mut self, key: u8) -> PadState {
        let pad = self.hold(&[key]);
        self.rest();
        pad
    }
    fn press_mouse(&mut self, button: usize) -> PadState {
        self.at.mouse[button] = true;
        self.step()
    }
}

/// One key's pad, in words: buttons, triggers and sticks.
fn says(pad: PadState) -> String {
    let mut out: Vec<String> = ACTIONS
        .iter()
        .filter(|(_, bit)| bit & BUTTONS != 0 && pad.buttons & bit != 0)
        .map(|(name, _)| name.to_string())
        .collect();
    for (name, value) in [
        ("LT", pad.left_trigger),
        ("RT", pad.right_trigger),
        ("LX", pad.left_x),
        ("LY", pad.left_y),
        ("RX", pad.right_x),
        ("RY", pad.right_y),
    ] {
        if value != 0.0 {
            out.push(format!("{name}{value:+}"));
        }
    }
    out.join(" ")
}

const BOTH: &[(u8, &str)] = &[
    (b'A', "LX-1"),
    (b'D', "LX+1"),
    (b'I', "RY+1"),
    (b'K', "RY-1"),
    (b'J', "RX-1"),
    (b'L', "RX+1"),
    (0x09, "LB"),
    (b'R', "B"),
    (b'X', "X"),
    (b'C', "R3"),
    (b'V', ""),
    (b'Z', "Down"),
    (b'G', "Left"),
    (b'1', "Up"),
    (b'2', "Down"),
    (b'3', "Left"),
    (b'4', "Right"),
    (0x1B, "Menu"),
    (0x0D, "A"),
    (0x08, "B"),
    (0x26, "Up"),
    (0x28, "Down"),
    (0x25, "Left"),
    (0x27, "Right"),
    (0xA2, "L3"),
    (0xA3, "L3"),
    (0x71, ""),
    (b'O', ""),
];

#[test]
fn every_key_of_both_layouts() {
    let foot = [
        (b'W', "LY+1"),
        (b'S', "LY-1"),
        (0x20, "A"),
        (0xA0, "X"),
        (0xA1, "X"),
        (b'Q', "RB"),
        (b'E', "Right"),
        (b'H', "R3"),
    ];
    let vehicle = [
        (b'W', "RT+1"),
        (b'S', "LT+1"),
        (0x20, "RB"),
        (0xA0, "A"),
        (0xA1, "A"),
        (b'Q', "Left"),
        (b'E', "Right"),
        (b'H', "L3"),
        (0x68, "LY+1"),
        (0x65, "LY-1"),
    ];
    let mut run = Run::new();
    for (key, expected) in BOTH.iter().chain(&foot) {
        assert_eq!(says(run.tap(*key)), *expected, "on foot, key {key:#x}");
    }
    run.tap(CAPS);
    for (key, expected) in BOTH.iter().chain(&vehicle) {
        assert_eq!(says(run.tap(*key)), *expected, "vehicle, key {key:#x}");
    }
}

#[test]
fn every_mouse_button_of_both_layouts() {
    let mut run = Run::locked();
    for (button, expected) in ["RT+1", "LT+1", "R3", "", ""].into_iter().enumerate() {
        assert_eq!(says(run.press_mouse(button)), expected, "on foot, button {button}");
        assert_eq!(says(run.rest()), "");
    }
    run.tap(CAPS);
    for (button, expected) in ["", "", "R3", "", ""].into_iter().enumerate() {
        assert_eq!(says(run.press_mouse(button)), expected, "vehicle, button {button}");
        assert_eq!(says(run.rest()), "");
    }
}

#[test]
fn two_directions_stay_on_the_sticks_circle() {
    let pad = Run::new().hold(b"WD");
    assert!((pad.left_x.hypot(pad.left_y) - 1.0).abs() < 1e-5 && pad.left_x == pad.left_y);
    assert_eq!(says(Run::new().hold(b"AD")), "");
}

#[test]
fn the_enter_key_changes_the_layer_once_when_let_go() {
    let mut run = Run::new();
    for _ in 0..200 {
        // Held, and repeating: still one press, and not yet let go.
        let pad = run.hold(b"F");
        assert_eq!((pad.buttons, run.kbm.layer), (Y, Layer::Foot));
    }
    run.hold(b"");
    assert_eq!(run.kbm.layer, Layer::Vehicle);
    run.rest();
    assert_eq!(run.kbm.layer, Layer::Vehicle);
    run.tap(b'F');
    assert_eq!(run.kbm.layer, Layer::Foot);
}

#[test]
fn caps_lock_changes_the_layer_once_and_presses_nothing() {
    let mut run = Run::new();
    for _ in 0..200 {
        assert_eq!(says(run.hold(&[CAPS])), "");
        assert_eq!(run.kbm.layer, Layer::Vehicle);
    }
    run.rest();
    assert_eq!(run.kbm.layer, Layer::Vehicle);
    run.tap(CAPS);
    assert_eq!(run.kbm.layer, Layer::Foot);
}

#[test]
fn in_a_menu_with_the_mouse_free_the_enter_key_changes_no_layer() {
    let mut run = Run::locked();
    run.tap(b'F');
    assert_eq!(run.kbm.layer, Layer::Vehicle, "held");
    run.tap(ESC);
    assert!(!run.kbm.locked);
    for _ in 0..3 {
        assert_eq!(run.tap(b'F').buttons, Y, "the press itself counts");
        assert_eq!(run.kbm.layer, Layer::Vehicle);
    }
    // By hand it always does, and taken again the key does.
    run.tap(CAPS);
    assert_eq!(run.kbm.layer, Layer::Foot);
    run.tap(F2);
    run.tap(b'F');
    assert_eq!(run.kbm.layer, Layer::Vehicle);
    // One that began before the mouse was freed is one.
    run.hold(b"F");
    run.hold(&[b'F', ESC]);
    run.rest();
    assert_eq!(run.kbm.layer, Layer::Foot);
    // Nothing can hold the mouse: the key works as without one.
    run.kbm.cannot_hold();
    run.tap(b'F');
    assert_eq!(run.kbm.layer, Layer::Vehicle);
}

#[test]
fn losing_the_focus_with_the_enter_key_down_changes_nothing() {
    let mut run = Run::new();
    run.hold(b"F");
    run.at.focused = false;
    run.hold(b"");
    run.at.focused = true;
    run.rest();
    assert_eq!(run.kbm.layer, Layer::Foot);
}

#[test]
fn keys_held_from_another_window_wait_for_a_new_press() {
    let mut run = Run::new();
    run.at.focused = false;
    run.hold(b"F");
    run.at.focused = true;
    run.at.keys.push(CAPS);
    for _ in 0..20 {
        assert_eq!(says(run.step()), "");
    }
    run.rest();
    assert_eq!(run.kbm.layer, Layer::Foot);
    assert_eq!(says(run.hold(b"R")), "B");
}

#[test]
fn a_click_into_the_window_holds_the_mouse_and_shoots_only_next_time() {
    let mut run = Run::new();
    run.at.inside = false;
    assert_eq!(says(run.press_mouse(0)), "");
    assert!(!run.kbm.locked, "a click outside the picture");
    // Dragged in: still not a click into it.
    run.at.inside = true;
    run.step();
    assert!(!run.kbm.locked);
    run.rest();
    // The other buttons do not take it, and press nothing.
    assert_eq!(says(run.press_mouse(1)), "");
    assert!(!run.kbm.locked);
    run.rest();
    for _ in 0..50 {
        assert_eq!(says(run.press_mouse(0)), "", "the click that takes the mouse");
        assert!(run.kbm.locked);
    }
    run.rest();
    assert_eq!(says(run.press_mouse(0)), "RT+1");
}

#[test]
fn a_click_that_brings_the_window_back_holds_the_mouse() {
    let mut run = Run::new();
    run.at.focused = false;
    run.step();
    run.at.focused = true;
    assert_eq!(says(run.press_mouse(0)), "");
    assert!(run.kbm.locked);
    // But not a button held when the window first appears.
    let (bindings, _) = Bindings::new("");
    let mut first = Kbm::new(bindings, plain());
    let mut at = run.at.clone();
    at.mouse[0] = true;
    first.step(&at);
    assert!(!first.locked);
}

#[test]
fn the_mouse_is_freed_at_once() {
    // Esc, the pause key, the window keys.
    for keys in [&[ESC][..], &[0x5B], &[0x5C], &[0xA4, TAB], &[0xA5, TAB]] {
        let mut run = Run::locked();
        run.at.mouse[0] = true;
        run.step();
        let pad = run.hold(keys);
        assert!(!run.kbm.locked, "{keys:?}");
        assert_eq!((pad.right_x, pad.right_y), (0.0, 0.0));
        assert_eq!(pad.buttons & LEFT_SHOULDER, 0, "Alt+Tab is no Tab");
        // Holding on does not take it back.
        for _ in 0..50 {
            run.step();
            assert!(!run.kbm.locked, "{keys:?}");
        }
    }
    // The focus, whatever is held.
    let mut run = Run::locked();
    run.at.keys = vec![F2];
    run.at.mouse[0] = true;
    run.at.focused = false;
    assert_eq!(run.step(), PadState::default());
    assert!(!run.kbm.locked);
    // Back in front it stays free until a click.
    run.at.mouse[0] = false;
    run.at.focused = true;
    run.rest();
    assert!(!run.kbm.locked);
}

#[test]
fn f2_takes_and_frees_once_a_press() {
    // (Not the key of code 0xC0: a letter on some keyboards, and free to bind.)
    let mut run = Run::with("all.0xC0 = A", plain());
    assert_eq!(says(run.hold(&[0xC0])), "A");
    assert!(!run.kbm.locked);
    let mut run = Run::new();
    for _ in 0..100 {
        run.hold(&[F2]);
        assert!(run.kbm.locked);
    }
    run.rest();
    for _ in 0..100 {
        run.hold(&[F2]);
        assert!(!run.kbm.locked);
    }
    // Esc wins over F2 in the same step.
    run.rest();
    run.hold(&[F2, ESC]);
    assert!(!run.kbm.locked);
    // And while it is held: nothing takes the mouse.
    run.rest();
    run.hold(&[ESC]);
    run.hold(&[F2, ESC]);
    assert!(!run.kbm.locked);
}

#[test]
fn a_button_held_while_the_mouse_is_freed_presses_nothing_after() {
    let mut run = Run::locked();
    run.press_mouse(0);
    run.hold(&[ESC]);
    run.at.keys.clear();
    for _ in 0..40 {
        run.step();
    }
    assert_eq!(says(run.step()), "");
}

#[test]
fn a_short_press_lasts_until_a_title_at_20_frames_has_looked() {
    let mut run = Run::locked();
    run.hold(b"R");
    let mut held = 1;
    while run.hold(b"").buttons & B != 0 {
        held += 1;
    }
    assert!((50..=70).contains(&(held * 8)), "{held} polls");
    // A long one no longer than it is.
    for _ in 0..50 {
        run.hold(b"R");
    }
    assert_eq!(says(run.hold(b"")), "");
}

#[test]
fn a_wheel_notch_is_one_press_the_title_can_see() {
    let mut run = Run::locked();
    run.tap(CAPS);
    let mut presses = |wheel: i32, first: u32| {
        run.at.wheel = wheel;
        let (mut count, mut length, mut was) = (0, 0, 0);
        for _ in 0..100 {
            let now = run.step().buttons;
            if now & first != 0 && was & first == 0 {
                count += 1;
            }
            length += i32::from(now & first != 0);
            assert_eq!(now & !first, 0);
            was = now;
        }
        assert!(length * 8 >= 50 * count && length * 8 <= 70 * count, "{length}");
        count
    };
    assert_eq!(presses(120, RIGHT), 1);
    assert_eq!(presses(-120, LEFT), 1);
    assert_eq!(presses(240, RIGHT), 2);
    assert_eq!(presses(-60, LEFT), 0);
    assert_eq!(presses(-60, LEFT), 1);
    // A spin is not worked off for seconds.
    assert_eq!(presses(12000, RIGHT), 3);
    // Not while the mouse is free.
    let mut run = Run::new();
    run.at.wheel = 120;
    assert_eq!(says(run.step()), "");
}

/// The view a title turns: past its dead zone, the push times its time.
fn turned(push: (f32, f32), deadzone: f32, dt: f32) -> [f64; 2] {
    let length = push.0.hypot(push.1);
    if length <= deadzone {
        return [0.0; 2];
    }
    let past = (length - deadzone) / (1.0 - deadzone) * dt / length;
    [f64::from(push.0 * past), f64::from(push.1 * past)]
}

/// The whole angle of `counts` a poll over `moving` ms and the rest after.
fn angle(counts: f32, moving: u32, poll: u32) -> f64 {
    let s = plain();
    let mut look = MouseLook::default();
    let dt = poll as f32 / 1e3;
    let mut sum = 0.0;
    let mut t = 0;
    while t < moving + 1000 {
        let x = if t < moving { counts * poll as f32 * s.x } else { 0.0 };
        let push = look.step([x, 0.0], dt, &s);
        sum += turned(push, s.deadzone, dt)[0];
        t += poll;
    }
    sum
}

#[test]
fn the_angle_is_the_counts_whatever_the_poll_rate() {
    for poll in [1, 2, 4, 8, 16] {
        for (per_ms, moving) in [(0.05_f32, 160), (0.2, 320), (1.0, 80), (3.2, 160), (6.4, 320), (6.4, 480)] {
            let expected = f64::from(per_ms * moving as f32 / SPEED);
            let got = angle(per_ms, moving, poll);
            assert!((got / expected - 1.0).abs() < 0.02, "{poll} {per_ms}: {got} {expected}");
        }
    }
    // No acceleration: the same way fast and slow.
    let (slow, fast) = (angle(0.1, 800, 8), angle(5.0, 16, 8));
    assert!((slow / fast - 1.0).abs() < 0.02, "{slow} {fast}");
}

#[test]
fn a_late_poll_loses_nothing() {
    let s = plain();
    let mut look = MouseLook::default();
    let (mut sum, mut counts) = (0.0, 0.0);
    let mut dt = 0.008;
    for i in 0..200 {
        let x = if i < 60 { 12.0 } else { 0.0 };
        counts += x;
        let push = look.step([x * s.x, 0.0], dt, &s);
        dt = if i < 60 && i % 7 == 3 { 0.03 } else { 0.008 };
        sum += turned(push, s.deadzone, dt)[0];
    }
    let expected = f64::from(counts / SPEED);
    // (While it moves a late poll is owed for at the next.)
    assert!((sum / expected - 1.0).abs() < 0.06, "{sum} {expected}");
}

#[test]
fn a_flick_is_not_lost_between_a_titles_frames() {
    // A title that looks every 16, 33 or 50 ms, at any moment of the poll.
    for frame in [16_u32, 33, 50] {
        for counts in [1.0_f32, 20.0, 100.0, 400.0] {
            let s = plain();
            let (mut all, mut runs) = (0.0, 0);
            for phase in 0..frame {
                let mut look = MouseLook::default();
                let (mut push, mut seen, mut sum) = ((0.0, 0.0), 0, 0.0);
                for t in 0..1500 {
                    if t % 8 == 0 {
                        let x = if t == 0 { counts * s.x } else { 0.0 };
                        push = look.step([x, 0.0], 0.008, &s);
                    }
                    if t % frame == phase {
                        seen += i32::from(push.0 > s.deadzone);
                        sum += turned(push, s.deadzone, frame as f32 / 1e3)[0];
                    }
                }
                assert!(seen > 0, "{counts} counts, frame {frame}, phase {phase}");
                // At the frame rates that matter each one is right enough.
                let of = sum / f64::from(counts / SPEED);
                assert!(frame == 50 || (0.6..1.2).contains(&of), "{counts} {frame} {phase}: {of}");
                all += sum;
                runs += 1;
            }
            let expected = f64::from(counts / SPEED);
            let mean = all / f64::from(runs);
            assert!((mean / expected - 1.0).abs() < 0.05, "{frame} {counts}: {mean} {expected}");
        }
    }
}

#[test]
fn small_movements_pass_the_dead_zone_and_slants_stay_slants() {
    let mut run = Run::locked();
    run.at.moved = (1, 0);
    let pad = run.step();
    assert!(pad.right_x > 0.24 && pad.right_x < 0.3 && pad.right_y == 0.0, "{pad:?}");
    run.rest();
    run.at.moved = (40, 10);
    let pad = run.step();
    assert!((pad.right_x / pad.right_y + 4.0).abs() < 1e-3, "{pad:?}");
    run.rest();
    // Never past the stick's end.
    run.at.moved = (5000, 5000);
    let pad = run.step();
    assert!((pad.right_x.hypot(pad.right_y) - 1.0).abs() < 1e-5, "{pad:?}");
}

#[test]
fn the_stick_is_exactly_0_soon_after_the_mouse_rests() {
    // Counts a second: slow, ordinary, full speed, and far above it.
    for speed in [400, 1600, 3200, 6400, 10_000, 20_000] {
        let mut run = Run::locked();
        for _ in 0..50 {
            run.at.moved = (speed * 8 / 1000, 0);
            assert!(run.step().right_x > 0.0);
        }
        let mut polls = 0;
        while run.step().right_x != 0.0 {
            polls += 1;
        }
        // Two frames of a title at 30, no more.
        assert!(polls * 8 <= 72, "{speed}: {polls} polls");
        for _ in 0..500 {
            let pad = run.step();
            assert_eq!((pad.right_x, pad.right_y), (0.0, 0.0));
        }
        // Turned around, it turns around.
        for _ in 0..50 {
            run.at.moved = (speed * 8 / 1000, 0);
            run.step();
        }
        let mut polls = 0;
        loop {
            run.at.moved = (-speed * 8 / 1000, 0);
            if run.step().right_x < 0.0 {
                break;
            }
            polls += 1;
        }
        assert!(polls * 8 <= 72, "{speed}: {polls} polls to turn around");
    }
    // However far it went at once.
    let mut run = Run::locked();
    run.at.moved = (1_000_000, 0);
    let mut polls = 0;
    while run.step().right_x != 0.0 {
        polls += 1;
    }
    assert!(polls * 8 <= 72, "{polls} polls");
    // The limit is the user's to choose.
    let mut run = Run::with("", with(&[("VICTORY_MOUSE_QUEUE_MS", "200")]));
    run.tap(F2);
    run.at.moved = (1_000_000, 0);
    let mut polls = 0;
    while run.step().right_x != 0.0 {
        polls += 1;
    }
    assert!((23..=26).contains(&polls), "{polls} polls");
}

#[test]
fn the_mouse_turns_nothing_while_it_is_free() {
    let mut run = Run::new();
    run.at.moved = (100, 100);
    assert_eq!(says(run.step()), "");
    run.hold(&[F2]);
    run.hold(&[]);
    // What it moved before it was taken is not turned either.
    assert_eq!(says(run.step()), "");
}

#[test]
fn right_is_right_up_is_up_and_invert_turns_up_alone() {
    let first = |mouse: MouseSettings| {
        let mut run = Run::with("", mouse);
        run.tap(F2);
        run.at.moved = (30, -20);
        let pad = run.step();
        (pad.right_x, pad.right_y)
    };
    let (x, y) = first(plain());
    assert!(x > 0.0 && y > 0.0);
    assert_eq!(first(with(&[("VICTORY_MOUSE_INVERT_Y", "1")])), (x, -y));
    assert_eq!(first(with(&[("VICTORY_MOUSE_INVERT_Y", "0")])), (x, y));
}

#[test]
fn sensitivities_scale_the_angle() {
    let base = plain();
    let s = with(&[("VICTORY_MOUSE_SENS", "2"), ("VICTORY_MOUSE_SENS_Y", "0.5")]);
    assert_eq!((s.x, s.y), (base.x * 2.0, base.y));
    let dpi = with(&[("VICTORY_MOUSE_DPI", "3200")]);
    assert_eq!(dpi.x, base.x / 4.0);
    let odd = with(&[
        ("VICTORY_MOUSE_SENS", "x"),
        ("VICTORY_MOUSE_SENS_Y", "-1"),
        ("VICTORY_MOUSE_AIM", "nan"),
        ("VICTORY_MOUSE_DEADZONE", "2"),
        ("VICTORY_MOUSE_SETTLE_MS", "0"),
    ]);
    assert_eq!(odd, base);
    assert_eq!(with(&[("VICTORY_MOUSE_DEADZONE", "0")]).deadzone, 0.0);
}

#[test]
fn aiming_uses_its_own_sensitivity() {
    let total = |aim: bool, vehicle: bool| {
        let mut run = Run::with("", with(&[("VICTORY_MOUSE_AIM", "0.5")]));
        run.tap(F2);
        if vehicle {
            run.tap(CAPS);
        }
        run.at.mouse[1] = aim;
        run.step();
        run.at.moved = (64, 0);
        let mut sum = 0.0;
        for _ in 0..60 {
            let pad = run.step();
            sum += turned((pad.right_x, pad.right_y), 0.24, 0.008)[0];
        }
        sum
    };
    for vehicle in [false, true] {
        let (free, aimed) = (total(false, vehicle), total(true, vehicle));
        assert!((aimed / free - 0.5).abs() < 0.01, "{free} {aimed}");
    }
    // The brake is no aiming.
    let mut run = Run::with("", with(&[("VICTORY_MOUSE_AIM", "0.5")]));
    run.tap(F2);
    run.tap(CAPS);
    run.hold(b"S");
    run.at.moved = (8, 0);
    let braking = run.step().right_x;
    let mut run = Run::locked();
    run.at.moved = (8, 0);
    assert_eq!(run.step().right_x, braking);
}

#[test]
fn the_file_changes_keys_and_odd_lines_are_told() {
    let file = "\u{feff}# mine\r\nfoot.Space = A + RB\r\n  VEHICLE.w = lt # slow\nall.0xBC=None\n\
                foot.F = Y\nfoot.Mouse4 = B\nfoot.F5 = Menu\n\
                foot.Esc = A\nall.CapsLock = X\nboat.W = A\nfoot.Blah = A\nfoot.W = Q\nnonsense\n\
                foot.0x10 = A\nfoot.F13 = A\n";
    let (b, unknown) = Bindings::new(file);
    assert_eq!(unknown.len(), 8, "{unknown:?}");
    assert!(unknown[0].starts_with("line 8:"), "{unknown:?}");
    assert_eq!(b.of(Layer::Foot, 0x20), A | RIGHT_SHOULDER);
    assert_eq!(b.of(Layer::Vehicle, 0x20), RIGHT_SHOULDER);
    assert_eq!(b.of(Layer::Vehicle, b'W'), LT);
    assert_eq!(b.of(Layer::Foot, b'W'), L_UP);
    assert_eq!(b.of(Layer::Foot, 0xBC), 0);
    assert_eq!(b.of(Layer::Foot, 0x05), B);
    assert_eq!(b.of(Layer::Foot, 0x74), MENU);
    assert_eq!((b.of(Layer::Foot, ESC), b.of(Layer::Foot, CAPS)), (MENU, 0));
    // Without "Layer" the key only presses.
    let mut run = Run::with("foot.F = Y", plain());
    run.tap(b'F');
    assert_eq!(run.kbm.layer, Layer::Foot);
    // The defaults read without a complaint, and read twice change nothing.
    let (twice, unknown) = Bindings::new(DEFAULTS);
    assert!(unknown.is_empty() && twice.0 == Bindings::new("").0.0, "{unknown:?}");
}

#[test]
fn the_switch_and_its_old_name() {
    assert!(asked(Some("1"), None) && asked(None, Some("1")) && asked(Some(" "), Some("on")));
    assert!(!asked(None, None) && !asked(Some("0"), Some("1")) && !asked(Some("0"), None));
}

#[test]
fn movement_is_raw_input_when_it_comes() {
    let mut m = Motion::new(None);
    m.start((500, 500));
    assert_eq!(m.step(None, (500, 500), MS(0)), (0, 0));
    // The cursor moves first; then raw events: theirs alone from here on.
    assert_eq!(m.step(None, (505, 500), MS(8)), (0, 0));
    assert_eq!(m.step(Some((9, 1)), (512, 500), MS(16)), (9, 1));
    assert_eq!(m.way, Some(Way::Raw));
    assert_eq!(m.step(None, (700, 500), MS(1000)), (0, 0));
}

#[test]
fn movement_is_the_cursors_when_no_raw_event_comes() {
    let mut m = Motion::new(Some("auto"));
    m.start((500, 500));
    // A still mouse decides nothing, nor does a change or two.
    assert_eq!(m.step(None, (500, 500), MS(60_000)), (0, 0));
    for t in 0..100 {
        // (A pause between: not the same movement.)
        assert_eq!(m.step(None, (500 + t, 500), MS(61_000 + 600 * t as u64)), (0, 0));
        assert_eq!(m.way, None);
    }
    for (i, t) in [8, 60, 100].into_iter().enumerate() {
        assert_eq!(m.step(None, (601 + i as i32, 500), MS(200_000 + t)), (0, 0));
        assert_eq!(m.way, None);
    }
    assert_eq!(m.step(None, (610, 503), MS(200_130)), (7, 3));
    assert_eq!(m.way, Some(Way::Warp));
    assert_eq!(m.step(None, (611, 503), MS(200_138)), (1, 0));
    // Raw events that come after all are what counts from here on, alone.
    assert_eq!(m.step(Some((7, 7)), (614, 503), MS(200_146)), (7, 7));
    assert_eq!(m.way, Some(Way::Raw));
    assert_eq!(m.step(None, (700, 503), MS(200_154)), (0, 0));
}

#[test]
fn raw_input_that_stops_is_left_for_the_cursor() {
    let mut m = Motion::new(None);
    // It came while the mouse was free; held, none comes.
    m.raw_came();
    m.start((500, 500));
    let mut at = 500;
    let mut step = |m: &mut Motion, t: u64, raw| {
        at += 1;
        m.step(raw, (at, 500), MS(t))
    };
    let first = (0..100).find(|i| step(&mut m, 1000 + 8 * i, None) != (0, 0));
    assert_eq!((first, m.way), (Some(38), Some(Way::Warp)), "after 300 ms");
    assert_eq!(step(&mut m, 1320, None), (1, 0));
    assert_eq!(step(&mut m, 1328, Some((4, 4))), (4, 4), "and back at once");
    // Where raw events come, now and then one late, nothing is counted twice.
    for i in 0..1000 {
        let raw = (i % 30 == 0).then_some((9, 0));
        assert_eq!(step(&mut m, 2000 + 8 * i, raw), raw.unwrap_or_default(), "{i}");
    }
    // A few odd movements of the cursor alone decide nothing.
    for i in 0..100 {
        assert_eq!(step(&mut m, 20_000 + 600 * i, None), (0, 0));
    }
    assert_eq!(m.way, Some(Way::Raw));
    // Asked for, it stays.
    let mut m = Motion::new(Some("1"));
    m.start((500, 500));
    for i in 0..500 {
        assert_eq!(step(&mut m, 8 * i, None), (0, 0));
    }
    assert_eq!(m.way, Some(Way::Raw));
}

#[test]
fn putting_the_cursor_is_no_movement() {
    const M: (i32, i32) = (960, 540);
    const P: (i32, i32) = (300, 400);
    for way in [None, Some("0")] {
        // (What the host says at once, and then each 8 ms.)
        for (told, later) in [
            // It works, at once, late, or beside it (scaling).
            (M, [M, M, M, M, M, M]),
            (P, [P, P, M, M, M, M]),
            ((961, 541), [(961, 541); 6]),
            // It says so, but the cursor never moved.
            (M, [M, M, P, P, P, P]),
            (P, [P; 6]),
            // It cannot make up its mind.
            (M, [P, M, P, M, P, M]),
        ] {
            let mut m = Motion::new(way);
            m.start(P);
            m.placed(P, M, told, MS(1000));
            for (i, at) in later.into_iter().enumerate() {
                let moved = m.step(None, at, MS(1008 + 8 * i as u64));
                assert_eq!(moved, (0, 0), "{way:?} {told:?} {later:?} {i}");
            }
            assert_eq!(m.moves, 0, "{way:?} {told:?} {later:?}");
        }
    }
    // Movement in between is movement.
    let mut m = Motion::new(Some("0"));
    m.start(P);
    m.placed(P, M, M, MS(0));
    assert_eq!(m.step(None, (M.0 + 5, M.1), MS(8)), (5, 0));
    assert_eq!(m.step(None, (P.0 + 9, P.1), MS(16)), (4, 0));
    // Long after, a far jump is one.
    assert_eq!(m.step(None, M, MS(2000)), (M.0 - P.0 - 9, M.1 - P.1));
}

#[test]
fn the_fallback_never_turns_a_still_view_where_putting_fails() {
    // The host says the cursor is in the middle, for a while.
    let (middle, real) = ((960, 540), (300, 400));
    let mut m = Motion::new(None);
    m.start(real);
    m.placed(real, middle, middle, MS(0));
    let mut t = 8;
    while t < 5000 {
        let at = if t < 100 { middle } else { real };
        assert_eq!(m.step(None, at, MS(t)), (0, 0), "{t}");
        t += 8;
    }
    assert_eq!(m.way, None);
}

#[test]
fn movement_is_what_was_asked_for() {
    let mut m = Motion::new(Some("0"));
    m.start((0, 0));
    assert_eq!(m.step(Some((5, 5)), (2, 0), Z), (2, 0));
    // Raw events do not change what was asked for.
    assert_eq!(m.way, Some(Way::Warp));
    let mut m = Motion::new(Some("1"));
    m.start((0, 0));
    assert_eq!(m.step(None, (2, 0), Z), (0, 0));
    assert_eq!(m.step(Some((5, 5)), (2, 0), MS(8)), (5, 5));
}

#[test]
fn whatever_pauses_frees_the_mouse() {
    let file = "all.Mouse4 = Menu\nall.WheelUp = Menu\nall.T = Menu+A";
    let press = |run: &mut Run, how: u32| {
        match how {
            0 => run.at.mouse[3] = true,
            1 => run.at.wheel = 120,
            _ => run.at.keys = vec![b'T'],
        }
        run.step()
    };
    for how in 0..3 {
        let mut run = Run::with(file, plain());
        run.tap(F2);
        // Firing and turning while it comes.
        run.at.mouse[0] = true;
        run.step();
        run.rest();
        run.at.mouse[0] = true;
        run.at.moved = (50, 0);
        let pad = press(&mut run, how);
        assert!(!run.kbm.locked, "{how}");
        assert!(pad.buttons & MENU != 0, "{how}: the press itself counts");
        assert_eq!((pad.right_x, pad.right_y), (0.0, 0.0), "{how}");
        run.at.keys.clear();
        for _ in 0..30 {
            run.step();
            assert!(!run.kbm.locked, "{how}");
        }
        assert_eq!(says(run.step()), "", "{how}: the fire button held on is not for the title");
        run.rest();
        // Free, the mouse's buttons pause nothing.
        if how < 2 {
            assert_eq!(press(&mut run, how).buttons, 0, "{how}");
        }
    }
    // A Menu key held on frees once: the mouse can be taken again.
    let mut run = Run::with(file, plain());
    run.hold(b"T");
    run.hold(&[b'T', F2]);
    assert!(run.kbm.locked);
    run.hold(b"T");
    assert!(run.kbm.locked);
}

#[test]
fn the_wheel_and_a_mouse_button_change_the_layer_like_a_key() {
    let mut run = Run::with("all.WheelUp = Y+Layer\nall.Mouse4 = Y+Layer", plain());
    run.tap(F2);
    run.at.wheel = 120;
    let mut pressed = 0;
    while run.step().buttons & Y != 0 {
        pressed += 1;
        assert!(pressed < 20);
    }
    run.rest();
    assert_eq!((pressed > 3, run.kbm.layer), (true, Layer::Vehicle));
    for _ in 0..20 {
        assert_eq!(run.press_mouse(3).buttons, Y);
        assert_eq!(run.kbm.layer, Layer::Vehicle);
    }
    run.rest();
    assert_eq!(run.kbm.layer, Layer::Foot);
    // Not while the mouse is free.
    run.tap(F2);
    run.press_mouse(3);
    run.at.wheel = 120;
    run.rest();
    assert_eq!(run.kbm.layer, Layer::Foot);
}

#[test]
fn a_huge_key_file_is_not_read() {
    assert_eq!(read_keys(&b"foot.W = A"[..]).unwrap(), "foot.W = A");
    assert_eq!(read_keys(&vec![b'a'; 64 << 10][..]).unwrap().len(), 64 << 10);
    assert!(read_keys(std::io::repeat(b'a')).is_err());
    assert!(read_keys(&[0xFF, 0xFE][..]).is_err());
    // And few of its lines are told.
    let (_, unknown) = Bindings::new(&format!("{}\n", "\u{e5}".repeat(300)).repeat(50));
    let told = told(unknown);
    assert_eq!((told.len(), told[20].as_str()), (21, "and 30 more"));
    assert!(told.iter().all(|line| line.chars().count() <= 100));
}

/// Listens only: no cursor is moved or held.
#[cfg(windows)]
#[test]
#[ignore = "asks the host for raw mouse input"]
fn the_host_gives_raw_mouse_input() {
    live::start_raw();
    std::thread::sleep(MS(1500));
    assert!(live::raw_registered() && !live::raw_failed());
}

#[cfg(windows)]
#[test]
fn a_key_file_written_meanwhile_is_read() {
    let path = std::env::temp_dir().join(format!("keys-{}.txt", std::process::id()));
    std::fs::remove_file(&path).ok();
    let mut watch = live::Watch::of(Some(path.clone()));
    let mut at = 0;
    let mut look = || {
        at += 1000;
        watch.rebound(MS(at)).map(|b| b.of(Layer::Foot, b'Q'))
    };
    assert_eq!(look(), None);
    std::fs::write(&path, "foot.Q = A").unwrap();
    assert_eq!([look(), look(), look()], [None, Some(A), None]);
    // Too large to be read: the keys stay.
    std::fs::write(&path, vec![b'#'; 70 << 10]).unwrap();
    assert_eq!([look(), look(), look()], [None; 3]);
    std::fs::remove_file(&path).unwrap();
    assert_eq!([look(), look()], [None, Some(RIGHT_SHOULDER)]);
}

/// As an editor or a tool holds it that lets nobody else read.
#[cfg(windows)]
#[test]
fn a_key_file_that_cannot_be_read_is_tried_again() {
    use std::os::windows::fs::OpenOptionsExt;
    let path = std::env::temp_dir().join(format!("keys-held-{}.txt", std::process::id()));
    std::fs::write(&path, "foot.Q = A").unwrap();
    let hold = || std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
    // Held at the start.
    let held = hold();
    let mut watch = live::Watch::of(Some(path.clone()));
    assert!(watch.read().is_none());
    let mut at = 0;
    let mut look = |watch: &mut live::Watch| {
        at += 1000;
        watch.rebound(MS(at)).map(|b| b.of(Layer::Foot, b'Q'))
    };
    assert_eq!([look(&mut watch), look(&mut watch)], [None; 2]);
    drop(held);
    assert_eq!([look(&mut watch), look(&mut watch)], [Some(A), None]);
    // Held when the change is looked at.
    std::fs::write(&path, "foot.Q = Y+X").unwrap();
    let held = hold();
    assert_eq!([0; 4].map(|_| look(&mut watch)), [None; 4]);
    drop(held);
    assert_eq!([look(&mut watch), look(&mut watch)], [Some(Y | X), None]);
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn other_keys_wait_for_a_new_press() {
    // The same keys again, and others than those held, let nothing go.
    let mut run = Run::locked();
    run.at.mouse[1] = true;
    run.hold(b"WF");
    for file in ["", "# mine", "foot.Q = X"] {
        run.kbm.rebind(Bindings::new(file).0);
        let pad = run.hold(b"WF");
        assert_eq!((pad.left_y, pad.left_trigger, pad.buttons), (1.0, 1.0, Y), "{file}");
    }
    run.rest();
    assert_eq!(run.kbm.layer, Layer::Vehicle, "nor the layer's key");
    let mut run = Run::new();
    run.hold(b"Q");
    run.kbm.rebind(Bindings::new("foot.Q = Y").0);
    for _ in 0..30 {
        assert_eq!(run.hold(b"Q").buttons & Y, 0);
    }
    run.rest();
    assert_eq!(run.hold(b"Q").buttons, Y);
}

#[test]
fn the_default_turns_far_enough() {
    let (new, old) = (MouseSettings::new(|_| None), plain());
    assert!((new.x / old.x - 6400.0 / 2200.0).abs() < 1e-3);
}

#[test]
fn the_slider_scales_what_is_turned() {
    let push = |percent: &str| {
        let mut run = Run::locked();
        run.kbm.feel.sens = Sens::read(percent).unwrap();
        run.at.moved = (10, 0);
        let mut sum = 0.0;
        for _ in 0..40 {
            sum += turned((run.step().right_x, 0.0), 0.24, 0.008)[0];
            run.at.moved = (0, 0);
        }
        sum
    };
    let one = push("100");
    assert!((push("200") / one - 2.0).abs() < 0.1 && (push("50") / one - 0.5).abs() < 0.1);
}

#[test]
fn the_slider_stays_in_its_ends() {
    let mut sens = Sens::default();
    (0..100).for_each(|_| sens = sens.moved(true));
    assert_eq!((sens.percent(), sens.slider("Mouse sensitivity").as_str()), (500, "Mouse sensitivity [##########] 500%"));
    (0..100).for_each(|_| sens = sens.moved(false));
    assert_eq!((sens.percent(), sens.slider("Mouse sensitivity").as_str()), (10, "Mouse sensitivity [#---------] 10%"));
    assert_eq!(Sens::read(" 150%\n").map(Sens::percent), Some(150));
    assert_eq!(Sens::read("0").map(Sens::percent), Some(10));
    assert_eq!(Sens::read("9999").map(Sens::percent), Some(500));
    assert!(Sens::read("x").is_none() && Sens::read("").is_none() && Sens::read("-5").is_none());
}

#[test]
fn the_phone_key_takes_it_out_and_puts_it_away() {
    let mut run = Run::locked();
    let wheel = |run: &mut Run, by: i32| {
        run.at.wheel = by;
        let pad = run.step();
        run.at.wheel = 0;
        run.rest();
        says(pad)
    };
    assert_eq!(wheel(&mut run, 120), "", "no weapon wheel");
    // Held long it is one press, which ends by itself.
    assert_eq!(says(run.hold(b"P")), "Up");
    for _ in 0..50 {
        run.hold(b"P");
    }
    assert_eq!(says(run.hold(b"P")), "");
    run.rest();
    assert_eq!(wheel(&mut run, 120), "Up");
    assert_eq!(wheel(&mut run, -120), "Down");
    assert_eq!(says(run.tap(b'P')), "B");
    run.rest();
    assert_eq!(wheel(&mut run, -120), "");
    // Put away otherwise, the next press takes it out again.
    for other in [0x08, ESC, b'F'] {
        run.tap(b'P');
        run.rest();
        run.tap(other);
        run.rest();
        assert_eq!(says(run.tap(b'P')), "Up", "{other:#x}");
        run.tap(b'P');
        run.rest();
    }
}

#[test]
fn the_map_is_moved_zoomed_and_marked() {
    let mut run = Run::locked();
    let wheel = |run: &mut Run, by: i32| {
        run.at.wheel = by;
        let pad = run.step();
        run.at.wheel = 0;
        run.rest();
        says(pad)
    };
    assert_eq!(says(run.hold(b"M")), "View");
    for _ in 0..50 {
        run.hold(b"M");
    }
    assert_eq!(says(run.rest()), "", "one press");
    assert_eq!((wheel(&mut run, 120), wheel(&mut run, -120)), ("RT+1".into(), "LT+1".into()));
    run.at.moved = (40, 0);
    let pad = run.step();
    assert!(pad.left_x > 0.2 && pad.right_x == 0.0, "{pad:?}");
    run.at.moved = (0, 0);
    run.rest();
    assert_eq!(says(run.press_mouse(0)), "A");
    run.rest();
    // The same key leaves it, and everything is as before.
    assert_eq!(says(run.tap(b'M')), "B");
    run.rest();
    assert_eq!(says(run.press_mouse(0)), "RT+1");
    run.rest();
    assert_eq!(wheel(&mut run, 120), "");
    run.at.moved = (40, 0);
    assert!(run.step().right_x > 0.2);
    run.at.moved = (0, 0);
    run.rest();
    // The right button leaves it, too, and does not aim while it is held on.
    run.tap(b'M');
    run.rest();
    assert_eq!(says(run.press_mouse(1)), "B");
    for _ in 0..50 {
        run.step();
    }
    assert_eq!(says(run.step()), "");
    run.rest();
    assert_eq!(says(run.press_mouse(1)), "LT+1");
    run.rest();
    for other in [0x08, ESC] {
        run.tap(b'M');
        run.rest();
        run.tap(other);
        run.rest();
        assert_eq!(says(run.tap(b'M')), "View", "{other:#x}");
        run.tap(b'M');
        run.rest();
    }
}

/// What a title that looks once a frame turns by; `jitter`: every other frame
/// is that much longer and shorter, in ms.
fn seen_by_frames(frame: u32, jitter: u32, moves: impl Fn(u32) -> f32) -> (f64, u32) {
    let s = plain();
    let (mut look, mut reads) = (MouseLook::default(), Reads::default());
    let (mut sum, mut last, mut push, mut later) = (0.0, 0_u32, (0.0, 0.0), 0);
    let (mut next, mut odd) = (frame, false);
    for t in 0..4000_u32 {
        if t == next {
            // It turns by what it saw at the last look.
            reads.look((t - last) as f32 / 1e3);
            sum += turned(push, s.deadzone, (t - last) as f32 / 1e3)[0];
            if t > 3300 && push.0 != 0.0 {
                later += 1;
            }
            (last, odd) = (t, !odd);
            next = t + if odd { frame + jitter } else { frame - jitter };
        }
        if t % 8 == 0 {
            let x = (0..8).map(|i| if t + i >= 1000 && t + i < 3000 { moves(t + i) } else { 0.0 }).sum::<f32>();
            push = look.step_at([x * s.x, 0.0], 0.008, &s, reads);
        }
    }
    (sum, later)
}

#[test]
fn a_title_that_looks_by_frames_sees_all_of_it_and_no_more() {
    for frame in [16, 33, 50, 66] {
        for jitter in [0, frame / 8] {
            // A slow hand, an ordinary one, small nudges now and then.
            let hands: [fn(u32) -> f32; 3] =
                [|_| 0.2, |_| 2.0, |t| if t.is_multiple_of(300) { 60.0 } else { 0.0 }];
            for (i, hand) in hands.into_iter().enumerate() {
                let (sum, later) = seen_by_frames(frame, jitter, hand);
                let counts: f32 = (1000..3000).map(hand).sum();
                let of = sum / f64::from(counts / SPEED);
                // (Polled each 8 ms, a short frame is measured less well.)
                let most = if frame == 16 { 1.3 } else { 1.15 };
                assert!((0.95..most).contains(&of), "{frame} {jitter} hand {i}: {of}");
                assert_eq!(later, 0, "{frame} {jitter} hand {i}: turns on after the hand");
            }
        }
    }
}

#[test]
fn a_movement_is_turned_in_the_frame_after_it() {
    let s = plain();
    let reads = Reads { count: 5, every: 0.05 };
    let mut look = MouseLook { looks: 5, ..Default::default() };
    // All that came since the last look is in the next one's push.
    let mut push = (0.0, 0.0);
    for _ in 0..6 {
        push = look.step_at([20.0 * s.x, 0.0], 0.008, &s, reads);
    }
    let all = f64::from(120.0 / SPEED);
    assert!((turned(push, s.deadzone, 0.05)[0] / all - 1.0).abs() < 1e-3);
    // And after it nothing is left but what a frame's length is off.
    let push = look.step_at([0.0; 2], 0.002, &s, Reads { count: 6, ..reads });
    assert_eq!(push, (0.0, 0.0));
}

#[test]
fn looks_are_counted_by_frames() {
    let mut reads = Reads::default();
    for _ in 0..100 {
        reads.look(0.05);
        // Others in the same frame are none of their own.
        assert!(!reads.look(0.001));
    }
    assert!(reads.by_frame() && (reads.every - 0.05).abs() < 1e-3 && reads.count == 100);
    // A title that looks at its own pace, or not at all for a while: as before.
    (0..100).for_each(|_| assert!(reads.look(0.008)));
    assert!(!reads.by_frame());
    reads.look(5.0);
    assert!(!reads.by_frame());
    assert!(!Reads::default().by_frame());
}

#[test]
fn the_feel_is_kept_and_read_again() {
    let feel = Feel { sens: Sens(150), y: Sens(80), aim: Sens(40), invert: true };
    assert_eq!(Feel::read(&feel.text()), feel);
    // As it was written before.
    assert_eq!(Feel::read("150\n"), Feel { sens: Sens(150), ..Feel::default() });
    assert_eq!(Feel::read("nonsense\ny x\n"), Feel::default());
}

#[test]
fn up_and_down_aiming_and_invert_change_what_they_say() {
    let push = |feel: Feel, aiming: bool| {
        let mut run = Run::locked();
        run.kbm.feel = feel;
        run.at.mouse[1] = aiming;
        run.step();
        run.at.moved = (4, -4);
        let pad = run.step();
        (pad.right_x, pad.right_y)
    };
    let (x, y) = push(Feel::default(), false);
    assert!(x > 0.0 && y > 0.0);
    let inverted = push(Feel { invert: true, ..Feel::default() }, false);
    assert!(inverted.0 > 0.0 && inverted.1 < 0.0);
    let flat = push(Feel { y: Sens(10), ..Feel::default() }, false);
    assert!(flat.1 / flat.0 < 0.11);
    let aimed = push(Feel { aim: Sens(10), ..Feel::default() }, true);
    assert!(aimed.0 < push(Feel::default(), true).0);
}
