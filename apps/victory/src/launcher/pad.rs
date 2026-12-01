//! A controller for the launcher's own screens: any XInput pad, or a DualShock 4 read from HID ([`super::ds4`]),
//! without Steam. [`Pad::poll`] turns held buttons into presses, with repeats while a direction is held.

use std::time::{Duration, Instant};

use windows_sys::Win32::UI::Input::XboxController::{
    XINPUT_GAMEPAD, XINPUT_GAMEPAD_A, XINPUT_GAMEPAD_B, XINPUT_GAMEPAD_DPAD_DOWN, XINPUT_GAMEPAD_DPAD_LEFT,
    XINPUT_GAMEPAD_DPAD_RIGHT, XINPUT_GAMEPAD_DPAD_UP, XINPUT_GAMEPAD_LEFT_SHOULDER,
    XINPUT_GAMEPAD_RIGHT_SHOULDER, XINPUT_GAMEPAD_START, XINPUT_STATE, XInputGetState,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Press {
    Up,
    Down,
    Left,
    Right,
    Accept,
    Back,
    PrevTab,
    NextTab,
    Play,
}

const FIRST_REPEAT: Duration = Duration::from_millis(400);
const REPEAT: Duration = Duration::from_millis(120);
/// A stick past this much of its travel counts as the d-pad.
const STICK: i16 = 20_000;

#[derive(Default)]
pub(super) struct Pad {
    held: u16,
    since: Option<Instant>,
    repeated: Option<Instant>,
}

/// Buttons held on every connected pad, sticks as the d-pad.
fn held() -> u16 {
    let mut pads: Vec<XINPUT_GAMEPAD> = (0..4)
        .filter_map(|slot| {
            let mut state: XINPUT_STATE = unsafe { std::mem::zeroed() };
            // SAFETY: room for the state.
            (unsafe { XInputGetState(slot, &mut state) } == 0).then_some(state.Gamepad)
        })
        .collect();
    pads.extend(super::ds4::state());
    pads.iter().fold(0, |all, p| {
        let mut b = p.wButtons;
        if p.sThumbLY > STICK {
            b |= XINPUT_GAMEPAD_DPAD_UP;
        }
        if p.sThumbLY < -STICK {
            b |= XINPUT_GAMEPAD_DPAD_DOWN;
        }
        if p.sThumbLX < -STICK {
            b |= XINPUT_GAMEPAD_DPAD_LEFT;
        }
        if p.sThumbLX > STICK {
            b |= XINPUT_GAMEPAD_DPAD_RIGHT;
        }
        all | b
    })
}

const MAP: [(u16, Press); 9] = [
    (XINPUT_GAMEPAD_DPAD_UP, Press::Up),
    (XINPUT_GAMEPAD_DPAD_DOWN, Press::Down),
    (XINPUT_GAMEPAD_DPAD_LEFT, Press::Left),
    (XINPUT_GAMEPAD_DPAD_RIGHT, Press::Right),
    (XINPUT_GAMEPAD_A, Press::Accept),
    (XINPUT_GAMEPAD_B, Press::Back),
    (XINPUT_GAMEPAD_LEFT_SHOULDER, Press::PrevTab),
    (XINPUT_GAMEPAD_RIGHT_SHOULDER, Press::NextTab),
    (XINPUT_GAMEPAD_START, Press::Play),
];
const DIRECTIONS: u16 = XINPUT_GAMEPAD_DPAD_UP | XINPUT_GAMEPAD_DPAD_DOWN | XINPUT_GAMEPAD_DPAD_LEFT | XINPUT_GAMEPAD_DPAD_RIGHT;

impl Pad {
    /// Presses since the last poll.
    pub(super) fn poll(&mut self) -> Vec<Press> {
        self.step(held(), Instant::now())
    }

    fn step(&mut self, now_held: u16, now: Instant) -> Vec<Press> {
        let fresh = now_held & !self.held;
        let mut out: Vec<Press> = MAP.iter().filter(|(b, _)| fresh & b != 0).map(|&(_, p)| p).collect();
        let dirs = now_held & DIRECTIONS;
        if fresh & DIRECTIONS != 0 || dirs == 0 {
            self.since = (dirs != 0).then_some(now);
            self.repeated = None;
        } else if let Some(since) = self.since {
            let due = self.repeated.map_or(since + FIRST_REPEAT, |r| r + REPEAT);
            if now >= due {
                out.extend(MAP.iter().filter(|(b, _)| dirs & b != 0).map(|&(_, p)| p));
                self.repeated = Some(now);
            }
        }
        self.held = now_held;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presses_once_then_repeats_while_a_direction_is_held() {
        let mut pad = Pad::default();
        let t = Instant::now();
        assert_eq!(pad.step(XINPUT_GAMEPAD_A, t), [Press::Accept]);
        assert!(pad.step(XINPUT_GAMEPAD_A, t + REPEAT).is_empty(), "A does not repeat");
        assert_eq!(pad.step(XINPUT_GAMEPAD_DPAD_DOWN, t + REPEAT * 2), [Press::Down]);
        assert!(pad.step(XINPUT_GAMEPAD_DPAD_DOWN, t + REPEAT * 3).is_empty());
        let first = t + REPEAT * 2 + FIRST_REPEAT;
        assert_eq!(pad.step(XINPUT_GAMEPAD_DPAD_DOWN, first), [Press::Down]);
        assert_eq!(pad.step(XINPUT_GAMEPAD_DPAD_DOWN, first + REPEAT), [Press::Down]);
        assert!(pad.step(0, first + REPEAT * 2).is_empty());
    }
}
