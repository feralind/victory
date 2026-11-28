//! Per-site Series S probes for title 1.0.2.1. The indices are stable so
//! successive picker captures can bisect the same set.

use super::Site;

struct Probe {
    site: Site,
    code: [u8; 5],
}

const fn mov_eax(value: u8) -> [u8; 5] {
    [0xb8, value, 0, 0, 0]
}

const fn predicate(at: usize, bytes: &'static [u8; 5]) -> Probe {
    let (what, code) = match bytes[0] {
        // Five bytes, with a defined integer value for callers using EAX.
        0xe8 => ("Series S predicate call", mov_eax(1)),
        // Frameless tail thunk. Return to its caller, leaving flags alone.
        0xe9 => ("Series S predicate tail jump", [0xb0, 1, 0xc3, 0x90, 0x90]),
        _ => panic!("expected rel32 call or tail jump"),
    };
    Probe {
        site: Site { at, what, bytes },
        code,
    }
}

const SITES: &[Probe] = &[
    predicate(0x75424, &[0xe8, 0x17, 0xfd, 0xff, 0xff]), // 0
    predicate(0x31fa58, &[0xe8, 0xe3, 0x56, 0xd5, 0xff]), // 1
    predicate(0x41bc6a, &[0xe8, 0xd1, 0x94, 0xc5, 0xff]), // 2
    predicate(0x67e548, &[0xe8, 0xf3, 0x6b, 0x9f, 0xff]), // 3
    predicate(0x7e9406, &[0xe8, 0x35, 0xbd, 0x88, 0xff]), // 4
    predicate(0x844b29, &[0xe8, 0x12, 0x06, 0x83, 0xff]), // 5
    predicate(0x89d902, &[0xe8, 0x39, 0x78, 0x7d, 0xff]), // 6
    predicate(0x89d912, &[0xe8, 0x29, 0x78, 0x7d, 0xff]), // 7
    predicate(0x8dfe34, &[0xe8, 0x07, 0x53, 0x79, 0xff]), // 8
    predicate(0x961800, &[0xe8, 0x3b, 0x39, 0x71, 0xff]), // 9
    predicate(0xcc3938, &[0xe8, 0x03, 0x18, 0x3b, 0xff]), // 10
    predicate(0xcc3be9, &[0xe8, 0x52, 0x15, 0x3b, 0xff]), // 11
    predicate(0x1002fb1, &[0xe8, 0x8a, 0x21, 0x07, 0xff]), // 12
    predicate(0x13af7ee, &[0xe8, 0x4d, 0x59, 0xcc, 0xfe]), // 13
    predicate(0x15efd6e, &[0xe8, 0xcd, 0x53, 0xa8, 0xfe]), // 14
    predicate(0x19445e0, &[0xe8, 0x5b, 0x0b, 0x73, 0xfe]), // 15
    predicate(0x1a42f13, &[0xe8, 0x28, 0x22, 0x63, 0xfe]), // 16
    predicate(0x1a75ce5, &[0xe8, 0x56, 0xf4, 0x5f, 0xfe]), // 17
    predicate(0x1d488a5, &[0xe8, 0x96, 0xc8, 0x32, 0xfe]), // 18
    predicate(0x1df5071, &[0xe8, 0xca, 0x00, 0x28, 0xfe]), // 19
    predicate(0x1e1ced4, &[0xe8, 0x67, 0x82, 0x25, 0xfe]), // 20
    predicate(0x1e1cfb0, &[0xe8, 0x8b, 0x81, 0x25, 0xfe]), // 21
    predicate(0x1e7453b, &[0xe8, 0x00, 0x0c, 0x20, 0xfe]), // 22
    predicate(0x1edc0df, &[0xe8, 0x5c, 0x90, 0x19, 0xfe]), // 23
    predicate(0x1edc0e9, &[0xe8, 0x52, 0x90, 0x19, 0xfe]), // 24
    predicate(0x1f6773e, &[0xe8, 0xfd, 0xd9, 0x10, 0xfe]), // 25
    predicate(0x1fb4304, &[0xe8, 0x37, 0x0e, 0x0c, 0xfe]), // 26
    predicate(0x220d7d5, &[0xe8, 0x66, 0x79, 0xe6, 0xfd]), // 27
    predicate(0x2216bf4, &[0xe8, 0x47, 0xe5, 0xe5, 0xfd]), // 28
    predicate(0x22296b8, &[0xe8, 0x83, 0xba, 0xe4, 0xfd]), // 29
    predicate(0x2241147, &[0xe8, 0xf4, 0x3f, 0xe3, 0xfd]), // 30
    predicate(0x2479694, &[0xe8, 0xa7, 0xba, 0xbf, 0xfd]), // 31
    predicate(0x247ad3e, &[0xe8, 0xfd, 0xa3, 0xbf, 0xfd]), // 32
    predicate(0x25a8754, &[0xe8, 0xe7, 0xc9, 0xac, 0xfd]), // 33
    predicate(0x25e18b5, &[0xe8, 0x86, 0x38, 0xa9, 0xfd]), // 34
    predicate(0x27cc8b7, &[0xe8, 0x84, 0x88, 0x8a, 0xfd]), // 35
    predicate(0x28ef695, &[0xe8, 0xa6, 0x5a, 0x78, 0xfd]), // 36
    predicate(0x2bc2fb0, &[0xe8, 0x8b, 0x21, 0x4b, 0xfd]), // 37
    predicate(0x314e74f, &[0xe8, 0xec, 0x69, 0xf2, 0xfc]), // 38
    predicate(0x325d582, &[0xe8, 0xb9, 0x7b, 0xe1, 0xfc]), // 39
    predicate(0x325e7da, &[0xe8, 0x61, 0x69, 0xe1, 0xfc]), // 40
    predicate(0x3774642, &[0xe8, 0xf9, 0x0a, 0x90, 0xfc]), // 41
    predicate(0x3e574ee, &[0xe8, 0x4d, 0xdc, 0x21, 0xfc]), // 42
    predicate(0x3ea03b0, &[0xe9, 0x8b, 0x4d, 0x1d, 0xfc]), // 43
    predicate(0x402a777, &[0xe8, 0xc4, 0xa9, 0x04, 0xfc]), // 44
    predicate(0x4879882, &[0xe8, 0xb9, 0xb8, 0x7f, 0xfb]), // 45
    predicate(0x4ee01b4, &[0xe8, 0x87, 0x4f, 0x19, 0xfb]), // 46
    predicate(0x501ad24, &[0xe8, 0x17, 0xa4, 0x05, 0xfb]), // 47
    predicate(0x509949c, &[0xe8, 0x9f, 0xbc, 0xfd, 0xfa]), // 48
    predicate(0x53c7735, &[0xe8, 0x06, 0xda, 0xca, 0xfa]), // 49
    predicate(0x546d676, &[0xe8, 0xc5, 0x7a, 0xc0, 0xfa]), // 50
    predicate(0x554f7c4, &[0xe8, 0x77, 0x59, 0xb2, 0xfa]), // 51
    predicate(0x56f5d54, &[0xe8, 0xe7, 0xf3, 0x97, 0xfa]), // 52
    predicate(0x56fe415, &[0xe8, 0x26, 0x6d, 0x97, 0xfa]), // 53
    predicate(0x56fe429, &[0xe8, 0x12, 0x6d, 0x97, 0xfa]), // 54
    predicate(0x57000f7, &[0xe8, 0x44, 0x50, 0x97, 0xfa]), // 55
    predicate(0x570010b, &[0xe8, 0x30, 0x50, 0x97, 0xfa]), // 56
    predicate(0x577afa4, &[0xe8, 0x97, 0xa1, 0x8f, 0xfa]), // 57
    predicate(0x580f975, &[0xe8, 0xc6, 0x57, 0x86, 0xfa]), // 58
    predicate(0x5821af3, &[0xe8, 0x48, 0x36, 0x85, 0xfa]), // 59
    predicate(0x5b286d4, &[0xe8, 0x67, 0xca, 0x54, 0xfa]), // 60
    predicate(0x5b5251f, &[0xe8, 0x1c, 0x2c, 0x52, 0xfa]), // 61
    predicate(0x5b83207, &[0xe8, 0x34, 0x1f, 0x4f, 0xfa]), // 62
    predicate(0x5b8321b, &[0xe8, 0x20, 0x1f, 0x4f, 0xfa]), // 63
    predicate(0x5b93b80, &[0xe9, 0xbb, 0x15, 0x4e, 0xfa]), // 64
    predicate(0x5c0cb98, &[0xe8, 0xa3, 0x85, 0x46, 0xfa]), // 65
    predicate(0x5c0cc15, &[0xe8, 0x26, 0x85, 0x46, 0xfa]), // 66
    predicate(0x5c0cc8b, &[0xe8, 0xb0, 0x84, 0x46, 0xfa]), // 67
    predicate(0x5c8f634, &[0xe8, 0x07, 0x5b, 0x3e, 0xfa]), // 68
    predicate(0x5d425c4, &[0xe8, 0x77, 0x2b, 0x33, 0xfa]), // 69
    Probe {
        site: Site {
            // +0x501ad20 converter's X return leg. Keep its call at index 47 intact.
            at: 0x501ad2d,
            what: "Series S converter +0x501ad20 (asset suffix routing)",
            bytes: &mov_eax(2),
        },
        code: mov_eax(1),
    }, // 70
    Probe {
        site: Site {
            at: 0x55dec5a,
            what: "Series S full device enum (assets/memory, including the cached predicate)",
            bytes: &mov_eax(7),
        },
        code: mov_eax(6),
    }, // 71
];

fn index(s: &str) -> Option<usize> {
    let s = s.trim();
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// Inclusive ranges, decimal indices, and optional whitespace. Reject the
/// whole selection on any malformed or out-of-range term. Index 0 is a site.
fn parse_sites(spec: &str) -> Option<[bool; SITES.len()]> {
    let mut selected = [false; SITES.len()];
    for term in spec.split(',') {
        let (first, last) = term.split_once('-').unwrap_or((term, term));
        let (first, last) = (index(first)?, index(last)?);
        if first > last || last >= SITES.len() {
            return None;
        }
        selected[first..=last].fill(true);
    }
    Some(selected)
}

/// # Safety
/// The image stays mapped and no thread runs its code yet.
#[cfg(windows)]
pub(super) unsafe fn apply_asked(base: usize, size: usize) {
    use super::{Patched, write};
    use std::env::{VarError, var};
    use std::sync::Once;

    let spec = match var("VICTORY_UI_BISECT") {
        Ok(spec) => spec,
        Err(VarError::NotPresent) => return,
        Err(VarError::NotUnicode(_)) => {
            eprintln!(
                "VIctory: VICTORY_UI_BISECT: expected a comma-separated list of indices or ranges"
            );
            return;
        }
    };
    let Some(selected) = parse_sites(&spec) else {
        eprintln!(
            "VIctory: VICTORY_UI_BISECT={spec}: expected indices or inclusive ranges within 0-{} (e.g. 0-34 or 3,7,12)",
            SITES.len() - 1
        );
        return;
    };

    static LOG_SITES: Once = Once::new();
    LOG_SITES.call_once(|| {
        for (index, probe) in SITES.iter().enumerate() {
            println!(
                "resolution: UI bisect site {index} -> title+{:#x} ({})",
                probe.site.at, probe.site.what
            );
        }
    });

    for (index, (probe, selected)) in SITES.iter().zip(selected).enumerate() {
        if !selected {
            continue;
        }
        let at = probe.site.at;
        // SAFETY: the caller's promise. Compare the entire instruction.
        let done = unsafe { write(base, size, &probe.site, &probe.code) };
        match done {
            Patched::Done => tracing::info!(
                index,
                at,
                what = probe.site.what,
                "resolution: UI bisect patched"
            ),
            Patched::Differs => tracing::warn!(
                index,
                at,
                what = probe.site.what,
                "resolution: UI bisect refused, original bytes differ"
            ),
            Patched::Failed(why) => tracing::warn!(
                index,
                at,
                what = probe.site.what,
                why,
                "resolution: UI bisect patch failed"
            ),
        }
        println!("resolution: UI bisect {index} at title+{at:#x}: {done:?}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_indices_and_inclusive_ranges() {
        let chosen = |spec| {
            parse_sites(spec)
                .unwrap()
                .into_iter()
                .enumerate()
                .filter_map(|(i, yes)| yes.then_some(i))
                .collect::<Vec<_>>()
        };
        assert_eq!(chosen("0"), [0]);
        assert_eq!(chosen("3,7,12"), [3, 7, 12]);
        assert_eq!(chosen("0-34"), (0..=34).collect::<Vec<_>>());
        assert_eq!(
            chosen(" 65 - 67, 66, 3 , 70-71, 70 "),
            [3, 65, 66, 67, 70, 71]
        );
        assert_eq!(chosen("71-71"), [71]);
    }

    #[test]
    fn rejects_the_entire_invalid_selection() {
        for bad in [
            "",
            " ",
            "1,",
            ",1",
            "0,,1",
            "-1",
            "1-",
            "+1",
            "1.2",
            "0x12",
            "1-2-3",
            "8-7",
            "5-4,0",
            "72",
            "0-72",
            "0,72",
            "0-999999999999999999999999999",
        ] {
            assert_eq!(parse_sites(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn builds_predicate_call_and_tail_jump_code() {
        let mut calls = 0;
        let mut tails = 0;
        for (index, probe) in SITES[..70].iter().enumerate() {
            let original = probe.site.bytes;
            let rel = i32::from_le_bytes(original[1..].try_into().unwrap());
            assert_eq!(probe.site.at as i64 + 5 + i64::from(rel), 0x75140);
            match original[0] {
                0xe8 => {
                    assert_eq!(probe.code, [0xb8, 1, 0, 0, 0]);
                    calls += 1;
                }
                0xe9 => {
                    assert!(matches!(index, 43 | 64));
                    assert_eq!(probe.code, [0xb0, 1, 0xc3, 0x90, 0x90]);
                    tails += 1;
                }
                byte => panic!("unexpected opcode {byte:#x}"),
            }
        }
        assert_eq!((calls, tails), (68, 2));
    }

    #[test]
    fn device_enum_probes_keep_the_instruction_form() {
        assert_eq!(SITES.len(), 72);
        for (probe, at, original, replacement) in
            [(&SITES[70], 0x501ad2d, 2, 1), (&SITES[71], 0x55dec5a, 7, 6)]
        {
            assert_eq!(probe.site.at, at);
            assert_eq!(probe.site.bytes, [0xb8, original, 0, 0, 0]);
            assert_eq!(probe.code, [0xb8, replacement, 0, 0, 0]);
        }
        let mut offsets = SITES.iter().map(|p| p.site.at).collect::<Vec<_>>();
        offsets.sort_unstable();
        assert!(offsets.windows(2).all(|w| w[0] + 5 <= w[1]));
    }
}
