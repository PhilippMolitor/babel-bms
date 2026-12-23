extern crate std;

use std::collections::HashSet;
use std::string::{String, ToString};
use std::vec::Vec;

use super::*;

const WIRINGS: [Wiring; 5] = [
    Wiring::Can,
    Wiring::Uart,
    Wiring::Spi,
    Wiring::I2c,
    Wiring::Log,
];

fn wires(w: Wiring, pins: &[u8]) -> Wires {
    Wires::from_pins(w, pins).unwrap()
}

fn s3() -> &'static Board {
    board("esp32s3-supermini").unwrap()
}

fn c3() -> &'static Board {
    board("esp32c3-supermini").unwrap()
}

/// `PINS` as the board sends it, read back as the app reads it.
fn reread(p: Pins) -> Pins {
    let mut line = String::new();
    p.write(&mut line).unwrap();
    let arg = |k: &str| {
        line.split(' ')
            .find_map(|a| a.strip_prefix(k)?.strip_prefix('='))
    };
    PinsUpdate::parse(arg).unwrap().apply(Pins::default())
}

#[test]
fn tables_hold_each_pin_once_and_only_pins_of_the_chip() {
    for b in BOARDS {
        let all: Vec<u8> = b.gpios().collect();
        let set: HashSet<u8> = all.iter().copied().collect();
        assert_eq!(all.len(), set.len(), "{}", b.name);
        for g in all {
            let exists = match b.chip {
                // 22 to 25 don't exist; 26 to 32 are the flash's.
                "ESP32-S3" => g <= 21 || (33..=48).contains(&g),
                // 11 to 17 are the flash's, 18 and 19 are USB.
                "ESP32-C3" => g <= 10 || g == 20 || g == 21,
                c => panic!("unknown chip {c}"),
            };
            assert!(exists, "{}: GPIO{g}", b.name);
        }
        // Notes about pins the board doesn't have would never show.
        for (g, _) in b.care.iter().chain(b.reserved) {
            assert!(set.contains(g), "{}: GPIO{g}", b.name);
        }
        assert!(set.contains(&b.led) && set.contains(&b.log));
    }
}

#[test]
fn a_new_board_uses_only_its_light() {
    for b in BOARDS {
        let p = Pins::default();
        assert_eq!(p.check(b), Ok(()));
        let used: Vec<u8> = b.gpios().filter(|g| p.owner(b, *g).is_some()).collect();
        assert_eq!(used, [b.led], "{}", b.name);
    }
}

#[test]
fn older_boards_keep_their_pins() {
    for b in BOARDS {
        let old = |can, uart| Pins::first_start(b, Some(Earlier { can, uart }));
        let p = old(true, true);
        assert_eq!(p.check(b), Ok(()), "{}", b.name);
        assert_eq!((p.can(), p.uart()), (Some((4, 5)), Some((6, 7))));
        assert_eq!(p.log(), Some(b.log));
        assert!(p.display().is_none() && p.light);
        let p = old(false, false);
        assert_eq!((p.can(), p.uart()), (None, None));
        assert_eq!(p.log(), Some(b.log));
        // A new board has no earlier settings.
        assert_eq!(Pins::first_start(b, None), Pins::default());
    }
}

#[test]
fn suggestions_work_in_any_order_with_everything_else_on() {
    // Every order of the features, each display wiring, each board.
    for b in BOARDS {
        for display in [Wiring::Spi, Wiring::I2c] {
            let all = [Wiring::Can, Wiring::Uart, display, Wiring::Log];
            for a in all {
                for c in all {
                    for d in all {
                        let mut p = Pins::default();
                        for w in [a, c, d].into_iter().chain(all) {
                            let got = Wires::new(w, w.suggest(b, &p));
                            p = p.with(got.unwrap_or_else(|| panic!("{} {w:?}", b.name)));
                            assert_eq!(p.check(b), Ok(()), "{} {p:?}", b.name);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn suggestions_step_aside_for_pins_in_use() {
    let p = Pins::default().with(wires(Wiring::Can, &[6, 5]));
    let got = Wiring::Uart.suggest(s3(), &p);
    // GPIO6 is taken; GPIO7 is still the usual RX.
    assert_eq!(got[1], Some(7));
    assert!(got[0].is_some_and(|g| g != 6 && g != 7 && s3().rule(g) == Some(Rule::Free)));
    // Its own pins don't count as taken.
    let p = Pins::default().with(wires(Wiring::Can, &[4, 5]));
    assert_eq!(Wiring::Can.suggest(s3(), &p)[..2], [Some(4), Some(5)]);
}

#[test]
fn refuses_shared_and_reserved_pins() {
    let p = Pins::default().with(wires(Wiring::Can, &[4, 5]));
    let clash = p.with(wires(Wiring::Uart, &[5, 6]));
    assert_eq!(clash.check(s3()), Err(PinError::Twice(5)));
    let same = Pins::default().with(wires(Wiring::Can, &[4, 4]));
    assert_eq!(same.check(s3()), Err(PinError::Twice(4)));
    for bad in [0, 19, 26, 45, 200] {
        let p = Pins::default().with(wires(Wiring::Log, &[bad]));
        assert_eq!(p.check(s3()), Err(PinError::Unavailable(bad)));
    }
    // BOOT on the C3.
    let p = Pins::default().with(wires(Wiring::Log, &[9]));
    assert_eq!(p.check(c3()), Err(PinError::Unavailable(9)));
}

#[test]
fn the_lights_pin_is_free_once_the_light_is_off() {
    let mut p = Pins::default().with(wires(Wiring::Log, &[48]));
    assert_eq!(p.check(s3()), Err(PinError::Twice(48)));
    p.light = false;
    assert_eq!(p.check(s3()), Ok(()));
    assert_eq!(p.owner(s3(), 48), Some((Feature::Log, "TX")));
}

#[test]
fn errors_fit_the_protocol() {
    for e in [PinError::Unavailable(255), PinError::Twice(255)] {
        assert!(e.to_string().len() <= 32, "{e}");
    }
}

#[test]
fn required_wires_need_a_pin() {
    let slots = |s: &[Option<u8>]| {
        let mut out = [None; MAX_ROLES];
        out[..s.len()].copy_from_slice(s);
        out
    };
    assert!(Wires::new(Wiring::Can, slots(&[Some(4)])).is_none());
    assert!(Wires::new(Wiring::Can, slots(&[Some(4), Some(5), Some(6)])).is_none());
    let bare = Wires::new(Wiring::Spi, slots(&[Some(12), Some(11), Some(9)])).unwrap();
    assert_eq!(
        Pins::default().with(bare).display(),
        Some(DisplayPins::Spi {
            sclk: 12,
            mosi: 11,
            dc: 9,
            cs: None,
            rst: None,
            bl: None
        })
    );
}

#[test]
fn lines_and_bytes_roundtrip() {
    for b in BOARDS {
        for w in WIRINGS {
            let one = Wires::new(w, w.suggest(b, &Pins::default())).unwrap();
            let mut p = Pins::default().with(one);
            p.light = false;
            assert_eq!(reread(p), p);
            assert_eq!(Pins::from_bytes(&p.to_bytes()), Some(p));
            let full = Pins::legacy(b, true, true).with(one);
            assert_eq!(reread(full), full);
            assert_eq!(Pins::from_bytes(&full.to_bytes()), Some(full));
        }
    }
    assert_eq!(
        Pins::from_bytes(&Pins::default().to_bytes()),
        Some(Pins::default())
    );
}

#[test]
fn refuses_erased_damaged_and_half_records() {
    assert_eq!(Pins::from_bytes(&[0xFF; Pins::LEN]), None);
    assert_eq!(Pins::from_bytes(&[0; Pins::LEN]), None);
    let good = Pins::legacy(s3(), true, true).to_bytes();
    for i in 0..Pins::LEN {
        let mut b = good;
        b[i] ^= 1;
        assert_eq!(Pins::from_bytes(&b), None, "byte {i}");
        assert_eq!(Pins::is_record(&b), i >= 3, "byte {i}");
    }
    // CAN with a TX but no RX, checksum right.
    let mut b = good;
    b[5] = NONE;
    b[Pins::LEN - 1] = checksum(&b[..Pins::LEN - 1]);
    assert_eq!(Pins::from_bytes(&b), None);
}

#[test]
fn malformed_values_are_refused() {
    let parse = |k: &'static str, v: &'static str| {
        PinsUpdate::parse(move |key: &str| (key == k).then_some(v))
    };
    assert!(parse("can", "4,5").is_some());
    assert!(parse("can", "off").is_some());
    assert!(parse("display", "spi:12,11,9,-,8,-").is_some());
    for (k, v) in [
        ("can", ""),
        ("can", "4"),
        ("can", "4,-"),
        ("can", "4,5,6"),
        ("can", "4,300"),
        ("can", "4,5,6,7,8,9,10,11"),
        ("display", "12,11,9"),
        ("display", "uart:1,2"),
        ("light", "2"),
    ] {
        assert_eq!(parse(k, v), None, "{k}={v}");
    }
}

#[test]
fn restarts_only_when_pins_must_change_hands() {
    let can = wires(Wiring::Can, &[4, 5]);
    let log = wires(Wiring::Log, &[43]);
    let running = Pins::default().with(can).with(log);
    assert!(!running.needs_restart(&running));
    // CAN stops by itself, and may come back on the pins it still holds.
    assert!(!running.without(Feature::Can).needs_restart(&running));
    assert!(running.without(Feature::Log).needs_restart(&running));
    let moved = running.with(wires(Wiring::Can, &[1, 2]));
    assert!(moved.needs_restart(&running));
    // GPIO4 was freed while running, but CAN still holds it.
    let reused = running
        .without(Feature::Can)
        .with(wires(Wiring::Uart, &[4, 6]));
    assert!(reused.needs_restart(&running));
    let mut dark = running;
    dark.light = false;
    assert!(!dark.needs_restart(&running));
    assert!(running.needs_restart(&dark));
}

#[test]
fn updates_change_one_feature() {
    let p = Pins::legacy(s3(), true, true);
    let off = PinsUpdate::off(Feature::Can).apply(p);
    assert_eq!((off.can(), off.uart()), (None, Some((6, 7))));
    let on = PinsUpdate::assign(wires(Wiring::Can, &[1, 2])).apply(off);
    assert_eq!(on.can(), Some((1, 2)));
    assert!(!PinsUpdate::off(Feature::Light).apply(p).light);
    assert!(PinsUpdate::default().is_empty());
}

#[test]
fn garbage_never_panics() {
    let saved = Pins::legacy(s3(), true, true).to_bytes();
    checked_bytes::garbage::feed(&[&saved], |input| {
        let mut record = [NONE; Pins::LEN];
        for (to, &from) in record.iter_mut().zip(input) {
            *to = from;
        }
        let _ = (Pins::is_record(&record), Pins::from_bytes(&record));
        // Then with a checksum that holds, whatever the rest says.
        if let Some((sum, body)) = record.split_last_mut() {
            *sum = checksum(body);
        }
        // What the firmware does with a record it accepted.
        if let Some(pins) = Pins::from_bytes(&record) {
            for board in [s3(), c3()] {
                let _ = pins.check(board);
                for gpio in 0..=255 {
                    let _ = pins.owner(board, gpio);
                }
            }
            let _ = (pins.can(), pins.uart(), pins.log(), pins.display());
            let _ = pins.write(&mut String::new());
            let _ = pins.needs_restart(&Pins::legacy(s3(), false, false));
        }
    });
}
