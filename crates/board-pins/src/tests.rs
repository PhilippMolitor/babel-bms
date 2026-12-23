extern crate std;

use std::collections::HashSet;
use std::string::{String, ToString};
use std::vec::Vec;

use bms_display::panel::{Panel, PanelSettings};

use super::*;

const WIRINGS: [Wiring; 5] = [
    Wiring::Can,
    Wiring::Uart,
    Wiring::Spi,
    Wiring::I2c,
    Wiring::Log,
];

fn wires(w: Wiring, pins: &[u8]) -> Wires {
    let mut slots = [None; MAX_ROLES];
    for (slot, pin) in slots.iter_mut().zip(pins) {
        *slot = Some(*pin);
    }
    Wires::new(w, slots).unwrap()
}

const BUTTON: Contact = Contact::new(Kind::Momentary, Pull::Up);

/// Every wiring of a switch or button.
fn contacts() -> impl Iterator<Item = Wiring> {
    Function::ALL
        .into_iter()
        .flat_map(|f| Contact::all().map(move |c| Wiring::Contact(f, c)))
}

/// Every wiring of the buzzer and the alarm output.
fn alarm_wirings() -> impl Iterator<Item = Wiring> {
    let outs = Active::ALL.map(Wiring::AlarmOut);
    Buzzer::ALL.into_iter().map(Wiring::Buzzer).chain(outs)
}

/// A board with CAN, the UART and the log on.
fn in_use(b: &Board) -> Pins {
    Pins::default()
        .with(wires(Wiring::Can, &[4, 5]))
        .with(wires(Wiring::Uart, &[6, 7]))
        .with(wires(Wiring::Log, &[b.log]))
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
        // The light's pin may not reach a pad (the S3-Zero's doesn't).
        for g in all.into_iter().chain(b.led_gpio()) {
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
        assert!(set.contains(&b.log), "{}", b.name);
    }
}

#[test]
fn a_new_board_uses_only_its_light() {
    for b in BOARDS {
        let p = Pins::default();
        assert_eq!(p.check(b), Ok(()));
        let used: Vec<u8> = (0..=48).filter(|g| p.owner(b, *g).is_some()).collect();
        assert_eq!(used, b.led_gpio().as_slice(), "{}", b.name);
    }
}

#[test]
fn suggestions_work_in_any_order_with_everything_else_on() {
    // Every order of the features, each display wiring, each board.
    for b in BOARDS.into_iter().chain([&EXAMPLE]) {
        for display in [Wiring::Spi, Wiring::I2c] {
            let part = b.built_in(Feature::Display).map(|p| p.wires().wiring());
            if part.is_some_and(|w| w != display) {
                continue;
            }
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
fn a_light_off_the_headers_keeps_its_pin() {
    // GPIO21 reaches no pad of the S3-Zero, so nothing else can have it.
    let zero = board("esp32s3-zero").unwrap();
    let mut p = Pins::default();
    assert_eq!(p.check(zero), Ok(()));
    assert_eq!(p.owner(zero, 21), Some((Feature::Light, "")));
    p.light = false;
    let log = p.with(wires(Wiring::Log, &[21]));
    assert_eq!(log.check(zero), Err(PinError::Unavailable(21)));
}

#[test]
fn errors_fit_the_protocol() {
    for e in [
        PinError::Unavailable(255),
        PinError::Twice(255),
        PinError::BuiltIn(Feature::Display),
    ] {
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
        for w in WIRINGS.into_iter().chain(contacts()).chain(alarm_wirings()) {
            let one = Wires::new(w, w.suggest(b, &Pins::default())).unwrap();
            let mut p = Pins::default().with(one);
            p.light = false;
            assert_eq!(reread(p), p);
            assert_eq!(Pins::from_bytes(&p.to_bytes()), Some(p));
            let full = in_use(b).with(one);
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
    let good = in_use(s3()).to_bytes();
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
    // A button without a pin, a pin without a button, and an unknown kind.
    for (contact, pin) in [(2, NONE), (NONE, 1), (4, 1)] {
        let mut b = good;
        b[SWITCHES][..2].copy_from_slice(&[contact, pin]);
        b[Pins::LEN - 1] = checksum(&b[..Pins::LEN - 1]);
        assert_eq!(Pins::from_bytes(&b), None, "{contact} {pin}");
    }
    // The same for the buzzer and the alarm output.
    for (at, kind, pin) in [(22, 0, NONE), (22, 3, 1), (24, NONE, 1), (24, 2, 1)] {
        let mut b = good;
        b[at..at + 2].copy_from_slice(&[kind, pin]);
        b[Pins::LEN - 1] = checksum(&b[..Pins::LEN - 1]);
        assert_eq!(Pins::from_bytes(&b), None, "{at}: {kind} {pin}");
    }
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
        ("charge", "1"),
        ("charge", "button-up"),
        ("discharge", "button-up:1,2"),
        ("balancer", "lever-up:1"),
        ("buzzer", "5"),
        ("buzzer", "loud:5"),
        ("alarm-out", "tone:5"),
        ("alarm-out", "high:-"),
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
    // A switch is watched until the restart, or it would go on switching.
    let button = running.with(wires(Wiring::Contact(Function::Charge, BUTTON), &[1]));
    assert!(button.needs_restart(&running));
    assert!(running.needs_restart(&button));
    let mut dark = running;
    dark.light = false;
    assert!(!dark.needs_restart(&running));
    assert!(running.needs_restart(&dark));
}

#[test]
fn each_function_has_a_switch_of_its_own() {
    let mut p = Pins::default();
    for (f, pin) in Function::ALL.into_iter().zip([1, 2, 3]) {
        p = p.with(wires(Wiring::Contact(f, BUTTON), &[pin]));
    }
    assert_eq!(p.check(s3()), Ok(()));
    assert_eq!(reread(p), p);
    assert_eq!(Pins::from_bytes(&p.to_bytes()), Some(p));
    let other = Contact::new(Kind::Latching, Pull::Down);
    let p = p.with(wires(Wiring::Contact(Function::Charge, other), &[13]));
    let off = PinsUpdate::off(Feature::Switch(Function::Discharge)).apply(p);
    assert_eq!(
        off.switches().collect::<Vec<_>>(),
        [
            (Function::Charge, other, 13),
            (Function::Balancer, BUTTON, 3)
        ]
    );
    let shared = p.with(wires(Wiring::Contact(Function::Discharge, BUTTON), &[13]));
    assert_eq!(shared.check(s3()), Err(PinError::Twice(13)));
}

#[test]
fn the_buzzer_and_the_output_have_a_pin_each() {
    let p = Pins::default()
        .with(wires(Wiring::Buzzer(Buzzer::Tone), &[1]))
        .with(wires(Wiring::AlarmOut(Active::Low), &[2]));
    assert_eq!(p.check(s3()), Ok(()));
    assert_eq!(p.buzzer(), Some((Buzzer::Tone, 1)));
    assert_eq!(p.alarm_out(), Some((Active::Low, 2)));
    let off = PinsUpdate::off(Feature::Buzzer).apply(p);
    assert_eq!(
        (off.buzzer(), off.alarm_out()),
        (None, Some((Active::Low, 2)))
    );
    // Its pin would stay as it is, sounding or not.
    assert!(off.needs_restart(&p));
    let same = p.with(wires(Wiring::Buzzer(Buzzer::Tone), &[2]));
    assert_eq!(same.check(s3()), Err(PinError::Twice(2)));
}

#[test]
fn a_switch_keeps_off_the_other_features_usual_pins() {
    let w = Wiring::Contact(Function::Charge, BUTTON);
    for b in [s3(), board("esp32s3-devkitc").unwrap()] {
        let mut p = Pins::default();
        p = p.with(Wires::new(w, w.suggest(b, &p)).unwrap());
        let can = Wiring::Can.suggest(b, &p);
        assert_eq!(can, Wiring::Can.suggest(b, &Pins::default()), "{}", b.name);
        let spi = Wiring::Spi.suggest(b, &p);
        assert_eq!(spi, Wiring::Spi.suggest(b, &Pins::default()), "{}", b.name);
    }
}

#[test]
fn updates_change_one_feature() {
    let p = in_use(s3());
    let off = PinsUpdate::off(Feature::Can).apply(p);
    assert_eq!((off.can(), off.uart()), (None, Some((6, 7))));
    let on = PinsUpdate::assign(wires(Wiring::Can, &[1, 2])).apply(off);
    assert_eq!(on.can(), Some((1, 2)));
    assert!(!PinsUpdate::off(Feature::Light).apply(p).light);
    assert!(PinsUpdate::default().is_empty());
}

#[test]
fn garbage_never_panics() {
    let saved = in_use(s3()).to_bytes();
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
            for board in [s3(), c3(), &EXAMPLE] {
                let _ = pins.check(board);
                for gpio in 0..=255 {
                    let _ = pins.owner(board, gpio);
                }
            }
            let _ = (pins.can(), pins.uart(), pins.log(), pins.display());
            let _ = pins.write(&mut String::new());
            let _ = pins.needs_restart(&Pins::default());
        }
    });
}

/// What every board's own parts have to be, for the example and any real one.
#[test]
fn built_in_parts_are_sound() {
    for b in BOARDS.into_iter().chain([&EXAMPLE]) {
        let mut on = Pins::default();
        // No pin goes to two parts, or to a part and the light.
        let all = b.built_in.iter().flat_map(|p| p.gpios());
        let all: Vec<u8> = all.chain(b.led_gpio()).collect();
        let set: HashSet<u8> = all.iter().copied().collect();
        assert_eq!(all.len(), set.len(), "{}", b.name);
        for part in b.built_in {
            // A second part of a feature would never be used.
            assert_eq!(b.built_in(part.feature()), Some(part), "{}", b.name);
            on = on.with(part.wires());
            for g in part.gpios() {
                let lists = b.care.iter().chain(b.reserved);
                assert!(!lists.map(|e| e.0).any(|x| x == g), "{}: GPIO{g}", b.name);
            }
            if let Some(p) = part.panel() {
                assert!(p.is_valid(), "{}", b.name);
            }
        }
        // They, and the light, can all run at once.
        assert_eq!(on.check(b), Ok(()), "{}", b.name);
    }
}

#[test]
fn built_in_parts_run_only_on_their_own_pins() {
    let b = &EXAMPLE;
    let own = b.built_in(Feature::Can).unwrap().wires();
    assert_eq!(Pins::default().with(own).check(b), Ok(()));
    // Off until switched on, like everything else.
    assert_eq!(Pins::default().can(), None);
    for other in [[5, 4], [1, 2]] {
        let p = Pins::default().with(wires(Wiring::Can, &other));
        assert_eq!(p.check(b), Err(PinError::BuiltIn(Feature::Can)));
    }
    // The built-in display is on SPI; an OLED elsewhere is another display.
    let oled = Pins::default().with(wires(Wiring::I2c, &[1, 2]));
    assert_eq!(oled.check(b), Err(PinError::BuiltIn(Feature::Display)));
}

#[test]
fn nothing_else_gets_a_built_in_parts_pins() {
    let b = &EXAMPLE;
    // GPIO4 is on a header, GPIO11 isn't, and the display needs GPIO13 held;
    // both features are off.
    for g in [4, 11, 13] {
        assert!(matches!(b.rule(g), Some(Rule::BuiltIn(_))));
        let p = Pins::default().with(wires(Wiring::Log, &[g]));
        assert_eq!(p.check(b), Err(PinError::Unavailable(g)));
    }
    // The usual pins of a feature may be a part's on this board.
    let part = |g: &u8| matches!(b.rule(*g), Some(Rule::BuiltIn(_)));
    let uart = Wiring::Uart.suggest(b, &Pins::default());
    assert!(!uart.iter().flatten().any(part));
}

#[test]
fn pins_are_held_only_for_parts_that_are_on() {
    let b = &EXAMPLE;
    let held = |p: Pins| b.holds(&p).collect::<Vec<_>>();
    let part = |f| b.built_in(f).unwrap().wires();
    assert_eq!(held(Pins::default()), []);
    let can = Pins::default().with(part(Feature::Can));
    assert_eq!(held(can), []);
    let both = can.with(part(Feature::Display));
    assert_eq!(held(both), [Hold::Low(13), Hold::High(21)]);
}

#[test]
fn the_waveshare_stick_comes_with_its_display() {
    let b = board("esp32s3-lcd-147").unwrap();
    let part = b.built_in(Feature::Display).unwrap();
    assert_eq!(
        Pins::default().with(part.wires()).display(),
        Some(DisplayPins::Spi {
            sclk: 40,
            mosi: 45,
            dc: 41,
            cs: Some(42),
            rst: Some(39),
            bl: Some(48),
        })
    );
    // Nothing saved yet: half brightness, not the usual 80 %.
    let new = b.panel(PanelSettings::default());
    assert_eq!(new.panel.map(|p| p.id), Some("st7789-320x172"));
    assert_eq!(new.brightness, 50);
    let brighter = PanelSettings {
        brightness: 90,
        ..new
    };
    assert_eq!(b.panel(brighter.clone()), brighter);
}

#[test]
fn a_built_in_display_keeps_its_settings() {
    let b = &EXAMPLE;
    let own = b.panel(PanelSettings::default());
    assert_eq!(own.panel.map(|p| p.id), Some("st7789-320x170"));
    assert_eq!((own.rotation, own.bgr), (3, Some(true)));
    // The board's own brightness until the user picks one.
    assert_eq!(own.brightness, 60);
    assert!(b.allows_panel(&own));
    // How it is turned and how bright it is are the user's.
    let turned = PanelSettings {
        rotation: 1,
        brightness: 20,
        ..own.clone()
    };
    assert_eq!(b.panel(turned.clone()), turned);
    // Everything else is the board's, whatever is saved or asked for.
    let other = PanelSettings::for_panel(Panel::find("ssd1306-128x64").unwrap());
    let red = PanelSettings {
        bgr: None,
        ..turned.clone()
    };
    for (s, runs) in [
        (PanelSettings::default(), &own),
        (other.clone(), &own),
        (red, &turned),
    ] {
        assert!(!b.allows_panel(&s));
        assert_eq!(b.panel(s), *runs);
    }
    // A board without one takes any display, or none.
    for s in [PanelSettings::default(), other] {
        assert!(s3().allows_panel(&s));
        assert_eq!(s3().panel(s.clone()), s);
    }
}
