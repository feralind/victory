//! What the text boxes on the picture are made of ([`super::panel`],
//! [`super::guide`]): a font of five by seven dots, the colours in a swap
//! chain's format, and the copy of a box onto a picture.

use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use super::Host;

/// A character's dots, and with the space beside and below it.
pub(super) const GLYPH: (u32, u32) = (5, 7);
pub(super) const CELL: (u32, u32) = (6, 10);

/// The colours of a dot: the box, values, names, the rate.
pub(super) const BOX: u8 = 0;
pub(super) const VALUE: u8 = 1;
pub(super) const NAME: u8 = 2;
pub(super) const RATE: u8 = 3;
const SHADES: [[f32; 3]; 4] = [[0.06, 0.06, 0.07], [1.0, 1.0, 1.0], [0.62, 0.63, 0.66], [0.95, 0.26, 0.24]];

/// That key was pressed since the last call (`down` its last state), with
/// one of our windows in front.
pub(super) fn key_pressed(key: u16, last: &AtomicBool) -> bool {
    // SAFETY: a plain query.
    let down = unsafe { GetAsyncKeyState(i32::from(key)) } < 0;
    if last.swap(down, Ordering::Relaxed) || !down {
        return false;
    }
    let mut process = 0;
    // SAFETY: plain queries; room for the answer.
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut process) };
    process == std::process::id()
}

/// Seven rows of five dots, the leftmost the highest bit.
#[rustfmt::skip]
pub(super) const fn glyph(c: u8) -> [u8; 7] {
    match c {
        b'0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        b'1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        b'2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        b'3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        b'4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        b'5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        b'6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        b'7' => [0b11111, 0b00001, 0b00010, 0b00010, 0b00100, 0b00100, 0b00100],
        b'8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        b'9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        b'A' => [0b00100, 0b01010, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001],
        b'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        b'C' => [0b01111, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b01111],
        b'D' => [0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110],
        b'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        b'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        b'G' => [0b01111, 0b10000, 0b10000, 0b10011, 0b10001, 0b10001, 0b01111],
        b'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        b'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        b'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100],
        b'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        b'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        b'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        b'N' => [0b10001, 0b11001, 0b11001, 0b10101, 0b10011, 0b10011, 0b10001],
        b'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        b'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        b'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        b'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        b'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        b'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        b'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        b'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        b'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        b'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        b'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        b'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        b'.' => [0, 0, 0, 0, 0, 0b01100, 0b01100],
        b'/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        b'-' => [0, 0, 0, 0b11111, 0, 0, 0],
        b'%' => [0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011],
        b':' => [0, 0b01100, 0b01100, 0, 0b01100, 0b01100, 0],
        b'+' => [0, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0],
        b',' => [0, 0, 0, 0, 0b01100, 0b00100, 0b01000],
        b';' => [0, 0b01100, 0b01100, 0, 0b01100, 0b00100, 0b01000],
        b'\'' => [0b00100, 0b00100, 0b01000, 0, 0, 0, 0],
        b'`' => [0b01000, 0b00100, 0b00010, 0, 0, 0, 0],
        b'"' => [0b01010, 0b01010, 0b01010, 0, 0, 0, 0],
        b'~' => [0, 0, 0b01000, 0b10101, 0b00010, 0, 0],
        b'(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        b')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        b'[' => [0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110],
        b']' => [0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110],
        b'<' => [0b00010, 0b00100, 0b01000, 0b10000, 0b01000, 0b00100, 0b00010],
        b'>' => [0b01000, 0b00100, 0b00010, 0b00001, 0b00010, 0b00100, 0b01000],
        b'=' => [0, 0, 0b11111, 0, 0b11111, 0, 0],
        b'\\' => [0b10000, 0b01000, 0b01000, 0b00100, 0b00010, 0b00010, 0b00001],
        b'|' => [0b00100, 0b00100, 0b00100, 0, 0b00100, 0b00100, 0b00100],
        b'&' => [0b01100, 0b10010, 0b10100, 0b01000, 0b10101, 0b10010, 0b01101],
        b'*' => [0, 0b10101, 0b01110, 0b11111, 0b01110, 0b10101, 0],
        b'!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0, 0b00100],
        b'?' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0, 0b00100],
        b'#' => [0b01010, 0b01010, 0b11111, 0b01010, 0b11111, 0b01010, 0b01010],
        b'_' => [0, 0, 0, 0, 0, 0, 0b11111],
        b' ' => [0; 7],
        _ => [0b11111, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11111],
    }
}

/// A character's picture, the few key names need beyond [`glyph`]'s too: the
/// arrows and the letters of Nordic and German keyboards. Others are a box.
#[rustfmt::skip]
const fn letter(c: char) -> [u8; 7] {
    match c {
        '\u{2190}' => [0, 0b00100, 0b01000, 0b11111, 0b01000, 0b00100, 0],
        '\u{2192}' => [0, 0b00100, 0b00010, 0b11111, 0b00010, 0b00100, 0],
        '\u{2191}' => [0b00100, 0b01110, 0b10101, 0b00100, 0b00100, 0b00100, 0b00100],
        '\u{2193}' => [0b00100, 0b00100, 0b00100, 0b00100, 0b10101, 0b01110, 0b00100],
        '\u{C5}' | '\u{E5}' => [0b00100, 0, 0b01110, 0b10001, 0b11111, 0b10001, 0b10001],
        '\u{C4}' | '\u{E4}' => [0b01010, 0, 0b01110, 0b10001, 0b11111, 0b10001, 0b10001],
        '\u{D6}' | '\u{F6}' => [0b01010, 0, 0b01110, 0b10001, 0b10001, 0b10001, 0b01110],
        '\u{DC}' | '\u{FC}' => [0b01010, 0, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        c if c.is_ascii() => glyph((c as u8).to_ascii_uppercase()),
        _ => glyph(0),
    }
}

/// Puts `text` into a box's `out` (`width` by `height` dots, a colour of
/// [`SHADES`] each) from dot (`x`, `y`) on, `k` dots to a glyph's dot; what
/// would reach into the rim on the right or past the foot is left out.
pub(super) fn put(out: &mut [u8], (width, height): (u32, u32), rim: u32, text: &str, (x, y): (u32, u32), k: u32, colour: u8) {
    for (i, c) in text.chars().enumerate() {
        for (gy, bits) in letter(c).iter().enumerate() {
            for gx in 0..GLYPH.0 {
                if (bits >> (GLYPH.0 - 1 - gx)) & 1 == 0 {
                    continue;
                }
                for (dx, dy) in (0..k).flat_map(|dx| (0..k).map(move |dy| (dx, dy))) {
                    let (px, py) = (x + (i as u32 * CELL.0 + gx) * k + dx, y + gy as u32 * k + dy);
                    if px < width - rim && py < height {
                        out[(py * width + px) as usize] = colour;
                    }
                }
            }
        }
    }
}

/// A float as a half (for the few shades of the box: finite, 0 to 1).
pub(super) fn half(v: f32) -> u16 {
    if v <= 0.0 {
        return 0;
    }
    let bits = v.to_bits();
    let exponent = ((bits >> 23) & 0xFF) as i32 - 127 + 15;
    if exponent <= 0 {
        return 0;
    }
    ((exponent as u16) << 10) | ((bits >> 13) & 0x3FF) as u16
}

/// The bytes of a pixel of each of [`SHADES`] in a swap chain's format.
pub(super) fn colours(format: DXGI_FORMAT) -> Option<[Vec<u8>; 4]> {
    let byte = |v: f32| (v * 255.0 + 0.5) as u8;
    let of = |make: &dyn Fn([f32; 3]) -> Vec<u8>| SHADES.map(make);
    Some(match format {
        DXGI_FORMAT_R8G8B8A8_UNORM => of(&|[r, g, b]| vec![byte(r), byte(g), byte(b), 0xFF]),
        DXGI_FORMAT_B8G8R8A8_UNORM => of(&|[r, g, b]| vec![byte(b), byte(g), byte(r), 0xFF]),
        DXGI_FORMAT_R10G10B10A2_UNORM => of(&|[r, g, b]| {
            let ten = |v: f32| (v * 1023.0 + 0.5) as u32;
            (ten(r) | ten(g) << 10 | ten(b) << 20 | 3 << 30).to_le_bytes().to_vec()
        }),
        DXGI_FORMAT_R16G16B16A16_FLOAT => of(&|[r, g, b]| [r, g, b, 1.0].into_iter().flat_map(|v| half(v).to_le_bytes()).collect()),
        _ => return None,
    })
}

/// A box's dots, `width` by `height`, as pixels (`scale` to a dot each way) in
/// rows of `pitch` bytes: each is given to `write` with where it begins, in order.
pub(super) fn expand(picture: &[u8], (width, height): (u32, u32), scale: u32, colours: &[Vec<u8>; 4], pitch: usize, mut write: impl FnMut(usize, &[u8])) {
    let bytes = colours[0].len();
    let mut row = vec![0; pitch];
    let mut at = 0;
    for dots in picture.chunks_exact(width as usize).take(height as usize) {
        for (dot, pixels) in dots.iter().zip(row.chunks_exact_mut(bytes * scale as usize)) {
            for pixel in pixels.chunks_exact_mut(bytes) {
                pixel.copy_from_slice(&colours[usize::from(*dot)]);
            }
        }
        for _ in 0..scale {
            write(at, &row);
            at += pitch;
        }
    }
}

/// A buffer in the card's memory, to be copied into first.
pub(super) fn card_buffer(host: &Host, bytes: u64) -> Option<ID3D12Resource> {
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut card = None;
    // SAFETY: plain creation of a buffer.
    unsafe {
        host.device
            .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut card)
            .ok()?;
    }
    card
}

/// Records the copy of a box of `w` by `h` pixels in `from` (rows of `pitch`
/// bytes) onto `picture` (`width` by `height`) at (`x`, `y`), which lies in it;
/// what reaches past its edges is left out.
///
/// # Safety
/// An open list; `from` holds the box and can be copied from, `picture` can
/// be copied into, both live until the list has run.
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn copy_box(
    list: &super::rec::Rec,
    from: &ID3D12Resource,
    format: DXGI_FORMAT,
    (w, h): (u32, u32),
    pitch: u32,
    picture: &ID3D12Resource,
    (x, y): (u32, u32),
    (width, height): (u32, u32),
) {
    let part = D3D12_BOX { left: 0, top: 0, front: 0, right: w.min(width - x), bottom: h.min(height - y), back: 1 };
    let footprint = D3D12_SUBRESOURCE_FOOTPRINT { Format: format, Width: w, Height: h, Depth: 1, RowPitch: pitch };
    // SAFETY: the caller's word; the locations borrow both resources.
    unsafe {
        let from = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(from),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT { Offset: 0, Footprint: footprint },
            },
        };
        let to = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(picture),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        list.CopyTextureRegion(&to, x, y, 0, &from, Some(&part));
    }
}
