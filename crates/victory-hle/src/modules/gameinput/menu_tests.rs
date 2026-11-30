use super::super::kbm::{Sens, with_lines};
use super::*;

fn keys(file: &str) -> Bindings {
    Bindings::new(file).0
}

fn opened(row: usize) -> Menu {
    let mut menu = Menu::default();
    menu.opened();
    for _ in 0..row {
        assert_eq!(menu.press(DOWN, Feel::default(), Layer::Foot, &keys("")), Do::Nothing);
    }
    menu
}

fn row_of(action: &str) -> usize {
    FIRST + actions().position(|a| a.0 == action).unwrap()
}

#[test]
fn the_menu_fits_its_box() {
    for layer in [Layer::Foot, Layer::Vehicle] {
        let (title, rows) = opened(0).text(Feel::default(), layer, &keys(""));
        assert!(rows.len() <= 24 && title.len() <= 36, "{}", rows.len());
        for (a, b, c) in rows {
            assert!(a.chars().count() <= 12 && b.chars().count() <= 18 && c.chars().count() <= 36, "{a} {b} {c}");
        }
    }
}

#[test]
fn the_choice_goes_round() {
    let mut menu = opened(0);
    menu.press(UP, Feel::default(), Layer::Foot, &keys(""));
    assert_eq!(menu.row, Menu::lines() - 1);
    menu.press(WHEEL_DOWN, Feel::default(), Layer::Foot, &keys(""));
    assert_eq!(menu.row, 0);
}

#[test]
fn left_and_right_move_the_sliders() {
    let feel = Feel::default();
    let of = |row, key| match opened(row).press(key, feel, Layer::Foot, &keys("")) {
        Do::Feel(feel) => feel,
        other => panic!("{other:?}"),
    };
    assert_eq!(of(0, RIGHT).sens.percent(), 110);
    assert_eq!(of(1, LEFT).y.percent(), 90);
    assert_eq!(of(2, RIGHT).aim.percent(), 110);
    assert!(of(3, ENTER).invert);
    assert_eq!(of(0, RIGHT).y, Sens::default());
}

#[test]
fn a_new_key_takes_the_old_ones_place() {
    let mut menu = opened(row_of("A"));
    menu.press(ENTER, Feel::default(), Layer::Foot, &keys(""));
    let Do::Keys(lines) = menu.press(b'O', Feel::default(), Layer::Foot, &keys("")) else { panic!() };
    let after = keys(&with_lines("", &lines));
    assert_eq!(after.keys_of(Layer::Foot, Pad::Named("A")), "O Enter");
    // Only there.
    assert_eq!(after.keys_of(Layer::Vehicle, Pad::Named("A")), keys("").keys_of(Layer::Vehicle, Pad::Named("A")));
    // The mouse's buttons and the wheel, too.
    for (key, name) in [(0x05, "Mouse4"), (WHEEL_UP, "Wheel up")] {
        let mut menu = opened(row_of("B"));
        menu.press(ENTER, Feel::default(), Layer::Foot, &keys(""));
        let Do::Keys(lines) = menu.press(key, Feel::default(), Layer::Foot, &keys("")) else { panic!() };
        let after = keys(&with_lines("", &lines));
        assert!(after.keys_of(Layer::Foot, Pad::Named("B")).contains(name));
    }
}

#[test]
fn the_vehicles_key_still_changes_the_layer() {
    let mut menu = opened(row_of("Y"));
    menu.press(ENTER, Feel::default(), Layer::Foot, &keys(""));
    let Do::Keys(lines) = menu.press(b'O', Feel::default(), Layer::Foot, &keys("")) else { panic!() };
    assert!(lines.contains(&"foot.O = Y+Layer".to_owned()), "{lines:?}");
    assert!(lines.contains(&"foot.F = None".to_owned()), "{lines:?}");
}

#[test]
fn a_taken_key_says_what_it_no_longer_does() {
    let mut menu = opened(row_of("A"));
    menu.press(ENTER, Feel::default(), Layer::Foot, &keys(""));
    assert!(matches!(menu.press(b'Q', Feel::default(), Layer::Foot, &keys("")), Do::Keys(_)));
    assert_eq!(menu.said, "Q it is, no longer RB");
}

#[test]
fn keys_that_must_stay_cannot_be_given_away() {
    for key in [UP, DOWN, ENTER, 0x08, CAPS, 0x70, 0x71, ESC] {
        let mut menu = opened(row_of("A"));
        menu.press(ENTER, Feel::default(), Layer::Foot, &keys(""));
        assert_eq!(menu.press(key, Feel::default(), Layer::Foot, &keys("")), Do::Nothing, "{key:#x}");
        assert!(!menu.waiting && menu.open);
    }
}

#[test]
fn resetting_asks_twice() {
    let mut menu = opened(4);
    let press = |menu: &mut Menu, key| menu.press(key, Feel::default(), Layer::Foot, &keys(""));
    assert_eq!(press(&mut menu, ENTER), Do::Nothing);
    assert_eq!(press(&mut menu, ENTER), Do::Reset);
    assert_eq!(press(&mut menu, ENTER), Do::Nothing);
    press(&mut menu, DOWN);
    press(&mut menu, UP);
    assert_eq!(press(&mut menu, ENTER), Do::Nothing, "asked anew");
}

#[test]
fn the_players_own_lines_stay_in_the_file() {
    let file = "# mine\nfoot.Q = RB # cover\nall.V = X\nstrange line\n";
    let after = with_lines(file, &["foot.q = A".to_owned()]);
    assert_eq!(after, "# mine\nall.V = X\nstrange line\nfoot.q = A\n");
}
