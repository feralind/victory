//! Copy of victory-hle's gameinput/ds4.rs (n1-port 4759bc59); shortcut: duplicated because this launcher tree's
//! victory-hle predates it, merge into one when the trees are joined.
//! A Sony DualShock 4 read straight from HID, without Steam or DS4Windows (`VICTORY_DS4=0`: off). XInput does
//! not see it, so the title would not either; its reports become the XInput state the pads already take.
//! Over Bluetooth it sends report 0x01 until some program asks for the full one (0x11, Steam does); both carry
//! the sticks, buttons and triggers at the same offsets after their header. USB sends 0x01 with the full layout.

use windows_sys::Win32::UI::Input::XboxController::{
    XINPUT_GAMEPAD, XINPUT_GAMEPAD_A, XINPUT_GAMEPAD_B, XINPUT_GAMEPAD_BACK, XINPUT_GAMEPAD_DPAD_DOWN,
    XINPUT_GAMEPAD_DPAD_LEFT, XINPUT_GAMEPAD_DPAD_RIGHT, XINPUT_GAMEPAD_DPAD_UP, XINPUT_GAMEPAD_LEFT_SHOULDER,
    XINPUT_GAMEPAD_LEFT_THUMB, XINPUT_GAMEPAD_RIGHT_SHOULDER, XINPUT_GAMEPAD_RIGHT_THUMB, XINPUT_GAMEPAD_START,
    XINPUT_GAMEPAD_X, XINPUT_GAMEPAD_Y,
};

/// Sony's vendor id and the DualShock 4 models (v1, v2, the wireless adapter), as USB paths spell them
/// (`VID_054C&PID_09CC`) and Bluetooth paths (`VID&0002054C_PID&09CC`).
const SONY: [&str; 2] = ["vid_054c", "vid&0002054c"];
const MODELS: [&str; 3] = ["05c4", "09cc", "0ba0"];

/// A report's sticks, buttons and triggers as XInput would give them; `None` for other reports.
pub(crate) fn parse(report: &[u8]) -> Option<XINPUT_GAMEPAD> {
    let at = match report.first()? {
        0x01 => 1,
        0x11 => 3,
        _ => return None,
    };
    let r = report.get(at..at + 9)?;
    // 0..255 with 128 at rest; down is larger on the pad, up is positive for XInput.
    // Each side scaled to its own end, so both 0 and 255 reach full deflection.
    let axis = |v: u8| {
        let d = i32::from(v) - 128;
        (if d < 0 { d * 256 } else { d * 32767 / 127 }) as i16
    };
    let up = |v: u8| {
        let d = 128 - i32::from(v);
        (if d > 0 { (d * 32767 / 128).min(32767) } else { d * 32768 / 127 }) as i16
    };
    let (face, shoulders) = (r[4], r[5]);
    let mut buttons = match face & 0x0F {
        0 => XINPUT_GAMEPAD_DPAD_UP,
        1 => XINPUT_GAMEPAD_DPAD_UP | XINPUT_GAMEPAD_DPAD_RIGHT,
        2 => XINPUT_GAMEPAD_DPAD_RIGHT,
        3 => XINPUT_GAMEPAD_DPAD_RIGHT | XINPUT_GAMEPAD_DPAD_DOWN,
        4 => XINPUT_GAMEPAD_DPAD_DOWN,
        5 => XINPUT_GAMEPAD_DPAD_DOWN | XINPUT_GAMEPAD_DPAD_LEFT,
        6 => XINPUT_GAMEPAD_DPAD_LEFT,
        7 => XINPUT_GAMEPAD_DPAD_LEFT | XINPUT_GAMEPAD_DPAD_UP,
        _ => 0,
    };
    for (bit, xbox) in [
        (0x10, XINPUT_GAMEPAD_X), // square
        (0x20, XINPUT_GAMEPAD_A), // cross
        (0x40, XINPUT_GAMEPAD_B), // circle
        (0x80, XINPUT_GAMEPAD_Y), // triangle
    ] {
        if face & bit != 0 {
            buttons |= xbox;
        }
    }
    for (bit, xbox) in [
        (0x01, XINPUT_GAMEPAD_LEFT_SHOULDER),
        (0x02, XINPUT_GAMEPAD_RIGHT_SHOULDER),
        (0x10, XINPUT_GAMEPAD_BACK),  // share
        (0x20, XINPUT_GAMEPAD_START), // options
        (0x40, XINPUT_GAMEPAD_LEFT_THUMB),
        (0x80, XINPUT_GAMEPAD_RIGHT_THUMB),
    ] {
        if shoulders & bit != 0 {
            buttons |= xbox;
        }
    }
    // The touch pad's click is the view button too (the share button is small).
    if r[6] & 0x02 != 0 {
        buttons |= XINPUT_GAMEPAD_BACK;
    }
    Some(XINPUT_GAMEPAD {
        wButtons: buttons,
        bLeftTrigger: r[7],
        bRightTrigger: r[8],
        sThumbLX: axis(r[0]),
        sThumbLY: up(r[1]),
        sThumbRX: axis(r[2]),
        sThumbRY: up(r[3]),
    })
}

/// Whether a HID device path names a DualShock 4.
pub(crate) fn is_ds4(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    SONY.iter().any(|v| path.contains(v))
        && MODELS.iter().any(|m| path.contains(&format!("pid_{m}")) || path.contains(&format!("pid&{m}")))
}

#[cfg(windows)]
mod live {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile,
    };
    use windows_sys::Win32::UI::Input::{
        GetRawInputDeviceInfoW, GetRawInputDeviceList, RAWINPUTDEVICELIST, RIDI_DEVICENAME, RIM_TYPEHID,
    };
    use windows_sys::Win32::UI::Input::XboxController::XINPUT_GAMEPAD;

    /// The last report and when it came; a report older than this means the pad is gone.
    static LAST: Mutex<Option<(XINPUT_GAMEPAD, Instant)>> = Mutex::new(None);
    const STALE: Duration = Duration::from_secs(1);

    pub(crate) fn enabled() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("VICTORY_DS4").is_none_or(|v| v != "0"))
    }

    /// The DualShock 4's state, if one is connected (starts the reader the first time).
    pub(crate) fn state() -> Option<XINPUT_GAMEPAD> {
        if !enabled() {
            return None;
        }
        static STARTED: std::sync::Once = std::sync::Once::new();
        STARTED.call_once(|| {
            let _ = std::thread::Builder::new().name("ds4".into()).spawn(read_forever);
        });
        let last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        last.filter(|(_, at)| at.elapsed() < STALE).map(|(pad, _)| pad)
    }

    fn read_forever() {
        let mut said = false;
        loop {
            if let Some(path) = find()
                && read(&path, &mut said)
            {
                continue;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }

    /// Every HID device path Raw Input lists (diagnostics).
    #[cfg(test)]
    pub(crate) fn names() -> Vec<String> {
        let size = std::mem::size_of::<RAWINPUTDEVICELIST>() as u32;
        let mut count = 0u32;
        unsafe { GetRawInputDeviceList(std::ptr::null_mut(), &mut count, size) };
        let mut list = vec![RAWINPUTDEVICELIST { hDevice: std::ptr::null_mut(), dwType: 0 }; count as usize];
        let got = unsafe { GetRawInputDeviceList(list.as_mut_ptr(), &mut count, size) };
        list.truncate(got as usize);
        list.iter()
            .map(|d| {
                let mut len = 0u32;
                unsafe { GetRawInputDeviceInfoW(d.hDevice, RIDI_DEVICENAME, std::ptr::null_mut(), &mut len) };
                let mut name = vec![0u16; len as usize + 1];
                let n = unsafe { GetRawInputDeviceInfoW(d.hDevice, RIDI_DEVICENAME, name.as_mut_ptr().cast(), &mut len) };
                name.truncate(n.min(len) as usize);
                format!("type {} {}", d.dwType, String::from_utf16_lossy(&name))
            })
            .collect()
    }

    /// The device path of the first DualShock 4 among the HID devices.
    fn find() -> Option<Vec<u16>> {
        let size = std::mem::size_of::<RAWINPUTDEVICELIST>() as u32;
        let mut count = 0u32;
        // SAFETY: a count query.
        if unsafe { GetRawInputDeviceList(std::ptr::null_mut(), &mut count, size) } == u32::MAX || count == 0 {
            return None;
        }
        let mut list = vec![RAWINPUTDEVICELIST { hDevice: std::ptr::null_mut(), dwType: 0 }; count as usize];
        // SAFETY: room for `count` entries.
        let got = unsafe { GetRawInputDeviceList(list.as_mut_ptr(), &mut count, size) };
        if got == u32::MAX {
            return None;
        }
        list.truncate(got as usize);
        list.iter().filter(|d| d.dwType == RIM_TYPEHID).find_map(|d| {
            let mut len = 0u32;
            // SAFETY: a size query, then a buffer of that many characters.
            unsafe { GetRawInputDeviceInfoW(d.hDevice, RIDI_DEVICENAME, std::ptr::null_mut(), &mut len) };
            let mut name = vec![0u16; len as usize + 1];
            let n = unsafe { GetRawInputDeviceInfoW(d.hDevice, RIDI_DEVICENAME, name.as_mut_ptr().cast(), &mut len) };
            if n == u32::MAX || n == 0 {
                return None;
            }
            name.truncate(n as usize);
            let text = String::from_utf16_lossy(&name);
            super::is_ds4(&text).then(|| {
                name.push(0);
                name
            })
        })
    }

    /// Reads reports until the device goes; whether it was opened.
    fn read(path: &[u16], said: &mut bool) -> bool {
        // SAFETY: a nul-terminated path; shared so Steam or the system may keep it open as well.
        let handle = unsafe {
            CreateFileW(path.as_ptr(), GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut())
        };
        if handle == INVALID_HANDLE_VALUE {
            return false;
        }
        if !*said {
            tracing::info!("DualShock 4 read directly (VICTORY_DS4; 0 turns it off)");
            *said = true;
        }
        let mut buffer = [0u8; 600];
        loop {
            let mut read = 0u32;
            // SAFETY: a buffer of that many bytes, a synchronous handle.
            let ok = unsafe { ReadFile(handle, buffer.as_mut_ptr(), buffer.len() as u32, &mut read, std::ptr::null_mut()) };
            if ok == 0 || read == 0 {
                break;
            }
            if let Some(pad) = super::parse(&buffer[..read as usize]) {
                *LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some((pad, Instant::now()));
            }
        }
        *LAST.lock().unwrap_or_else(|e| e.into_inner()) = None;
        // SAFETY: the handle opened above.
        unsafe { CloseHandle(handle) };
        true
    }
}

#[cfg(windows)]
pub(crate) use live::state;

#[cfg(test)]
mod tests {
    use super::*;

    /// Bluetooth's short report: cross, L1, options, d-pad right, left stick full left and up, R2 half.
    #[test]
    fn short_bluetooth_report_maps_to_xinput() {
        let report = [0x01, 0, 0, 128, 128, 0x22, 0x21, 0x00, 0, 128];
        let pad = parse(&report).unwrap();
        assert_eq!(pad.wButtons, XINPUT_GAMEPAD_A | XINPUT_GAMEPAD_DPAD_RIGHT | XINPUT_GAMEPAD_LEFT_SHOULDER | XINPUT_GAMEPAD_START);
        assert_eq!((pad.sThumbLX, pad.sThumbLY), (-32768, 32767));
        assert_eq!((pad.sThumbRX, pad.sThumbRY), (0, 0));
        assert_eq!((pad.bLeftTrigger, pad.bRightTrigger), (0, 128));
    }

    /// The full report has a 3-byte header; nothing pressed is d-pad 8.
    #[test]
    fn full_report_has_the_same_layout_after_its_header() {
        let mut report = vec![0x11, 0xC0, 0x00, 255, 255, 128, 128, 0x08 | 0x80, 0x00, 0x02, 255, 0];
        report.resize(78, 0);
        let pad = parse(&report).unwrap();
        assert_eq!(pad.wButtons, XINPUT_GAMEPAD_Y | XINPUT_GAMEPAD_BACK);
        assert_eq!((pad.sThumbLX, pad.sThumbLY), (32767, -32768));
        assert_eq!(pad.bLeftTrigger, 255);
    }

    /// With a DualShock 4 connected: reports arrive within a few seconds (`cargo test -- --ignored live`).
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn live_ds4_reports_arrive() {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(8);
        let mut got = None;
        while got.is_none() && std::time::Instant::now() < until {
            got = state();
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if got.is_none() {
            for name in live::names() {
                eprintln!("HID: {name}");
            }
        }
        let pad = got.expect("no DualShock 4 report in 8 s");
        eprintln!("DS4 live: buttons {:#06x} LX {} LY {} RX {} RY {} LT {} RT {}", pad.wButtons, pad.sThumbLX, pad.sThumbLY, pad.sThumbRX, pad.sThumbRY, pad.bLeftTrigger, pad.bRightTrigger);
    }

    #[test]
    fn other_reports_and_devices_are_ignored() {
        assert!(parse(&[0x05, 1, 2, 3]).is_none());
        assert!(parse(&[0x01, 1, 2]).is_none(), "too short");
        assert!(is_ds4(r"\\?\HID#{00001124-0000-1000-8000-00805f9b34fb}_VID&0002054C_PID&09CC&Col01#8&..."));
        assert!(!is_ds4(r"\\?\HID#VID_046D&PID_C53F&MI_01"));
    }
}
