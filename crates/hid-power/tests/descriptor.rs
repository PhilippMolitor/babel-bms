//! Walks the generated report descriptor with a minimal HID item parser and
//! checks it against the report encoders.

// The parser below is test code outside `#[test]` functions.
#![allow(clippy::indexing_slicing)]

use std::collections::BTreeMap;

use bms_core::{BatteryState, DeciCelsius};
use hid_power::*;

#[derive(Debug, Default)]
struct Parsed {
    /// (main item kind, report id) -> total bits
    bits: BTreeMap<(&'static str, u8), u32>,
    /// (main item kind, report id) -> extended usages in order
    usages: BTreeMap<(&'static str, u8), Vec<u32>>,
}

fn parse(desc: &[u8]) -> Parsed {
    let mut out = Parsed::default();
    let (mut page, mut size, mut count, mut id) = (0u32, 0u32, 0u32, 0u8);
    let mut local_usages: Vec<u32> = Vec::new();
    let mut depth = 0i32;
    let mut i = 0;
    while i < desc.len() {
        let prefix = desc[i];
        assert_ne!(prefix, 0xFE, "long items are not expected");
        let n = [0, 1, 2, 4][(prefix & 3) as usize];
        let mut data = [0u8; 4];
        data[..n].copy_from_slice(&desc[i + 1..i + 1 + n]);
        let v = u32::from_le_bytes(data);
        i += 1 + n;
        match prefix & 0xFC {
            0x04 => page = v,
            0x74 => size = v,
            0x94 => count = v,
            0x84 => id = v as u8,
            0x08 => local_usages.push(if n == 4 { v } else { page << 16 | v }),
            0xA0 => {
                depth += 1;
                local_usages.clear();
            }
            0xC0 => {
                depth -= 1;
                assert!(depth >= 0, "unbalanced end collection");
            }
            k @ (0x80 | 0xB0) => {
                let kind = if k == 0x80 { "input" } else { "feature" };
                *out.bits.entry((kind, id)).or_default() += size * count;
                out.usages
                    .entry((kind, id))
                    .or_default()
                    .append(&mut local_usages);
            }
            _ => {}
        }
    }
    assert_eq!(depth, 0, "unclosed collection");
    out
}

fn bytes(bits: u32) -> usize {
    assert_eq!(bits % 8, 0, "report is not byte aligned");
    bits as usize / 8 + 1 // + report id
}

#[test]
fn report_sizes_match_encoders() {
    let p = parse(&REPORT_DESCRIPTOR);
    for kind in ["input", "feature"] {
        assert_eq!(
            bytes(p.bits[&(kind, REPORT_ID_STATUS)]),
            StatusReport::LEN,
            "{kind} status"
        );
        assert_eq!(
            bytes(p.bits[&(kind, REPORT_ID_ELECTRICAL)]),
            ElectricalReport::LEN,
            "{kind} electrical"
        );
    }
    assert_eq!(
        bytes(p.bits[&("feature", REPORT_ID_CAPACITY)]),
        CapacityReport::LEN
    );
    assert!(!p.bits.contains_key(&("input", REPORT_ID_CAPACITY)));
}

#[test]
fn input_and_feature_layouts_agree() {
    let p = parse(&REPORT_DESCRIPTOR);
    for id in [REPORT_ID_STATUS, REPORT_ID_ELECTRICAL] {
        assert_eq!(p.usages[&("input", id)], p.usages[&("feature", id)]);
    }
}

#[test]
fn input_report_carries_absolute_state_of_charge() {
    let p = parse(&REPORT_DESCRIPTOR);
    let asoc = (usage::PAGE_BATTERY_SYSTEM as u32) << 16 | usage::ABSOLUTE_STATE_OF_CHARGE as u32;
    assert!(p.usages[&("input", REPORT_ID_STATUS)].contains(&asoc));
}

#[test]
fn top_level_is_ups_application() {
    assert_eq!(
        &REPORT_DESCRIPTOR[..6],
        &[0x05, 0x84, 0x09, 0x04, 0xA1, 0x01]
    );
}

fn state() -> BatteryState {
    let mut s = BatteryState {
        voltage_mv: 52_340,
        current_ma: -8_000,
        remaining_mah: 40_000,
        full_charge_mah: 100_000,
        design_mah: 100_000,
        soc_percent: 40,
        cycle_count: 300,
        ..Default::default()
    };
    s.temperatures.extend([DeciCelsius(215), DeciCelsius(250)]);
    s
}

fn always() -> Settings {
    Settings {
        on_battery: OnBattery::Always,
        ..Settings::default()
    }
}

const AC_PRESENT: u8 = 1 << 2;
const BATTERY_PRESENT: u8 = 1 << 3;

#[test]
fn encodes_discharging_pack() {
    let mut r = Reporter::new();
    let st = r.status(Some(&state()), &always()).to_bytes();
    // discharging + battery present
    assert_eq!(st, [1, 0b0000_1010, 40, 40, 0x50, 0x46, 0xFF, 0xFF]);
    // 5 h to empty = 18000 s = 0x4650

    let el = ElectricalReport::from_state(&state()).to_bytes();
    let cur = (-800i16).to_le_bytes();
    assert_eq!(el, [2, 0x72, 0x14, cur[0], cur[1], 0xA5, 0x0B]); // 5234, -800, 2981

    let cap = CapacityReport::from_state(&state(), &Settings::default()).to_bytes();
    assert_eq!(cap, [3, 2, 100, 100, 20, 5, 1, 1, 1, 44, 1]);
}

#[test]
fn flags_shutdown_when_low() {
    let s = BatteryState {
        soc_percent: 3,
        ..state()
    };
    for settings in [always(), Settings::default()] {
        let st = Reporter::new().status(Some(&s), &settings);
        assert!(st.shutdown_imminent && st.discharging && !st.ac_present);
    }
}

#[test]
fn absent_battery_keeps_external_power() {
    // macOS ignores BatteryPresent: a clear ACPresent read as "on UPS
    // power at 0 %" and asked to shut down right after plugging in.
    let mut buf = [0u8; 16];
    let n = Reporter::new().encode(REPORT_ID_STATUS, None, &always(), &mut buf);
    assert_eq!(n, Some(StatusReport::LEN));
    assert_eq!(buf[1], AC_PRESENT);
    assert_eq!(buf[1] & BATTERY_PRESENT, 0);
}

fn at(soc: u8, current_ma: i32) -> BatteryState {
    BatteryState {
        soc_percent: soc,
        current_ma,
        ..state()
    }
}

#[test]
fn when_low_reports_external_power_until_the_warning_level() {
    let set = Settings::default(); // WhenLow, warning 20 %
    let mut r = Reporter::new();
    let ac = |r: &mut Reporter, soc, ma| r.status(Some(&at(soc, ma)), &set).ac_present;
    assert!(ac(&mut r, 80, -8_000));
    assert!(ac(&mut r, 21, -8_000));
    assert!(!ac(&mut r, 20, -8_000));
    // A wobble back above the level doesn't flip it back.
    assert!(!ac(&mut r, 21, -8_000));
    assert!(!ac(&mut r, 22, -8_000));
    // Idle keeps external power, then discharging again resumes battery.
    assert!(ac(&mut r, 20, 0));
    assert!(!ac(&mut r, 20, -8_000));
    // Well above the level (the BMS corrected its charge): external power.
    assert!(ac(&mut r, 23, -8_000));
    // Charging ends it at once.
    assert!(!ac(&mut r, 10, -8_000));
    assert!(ac(&mut r, 10, 2_000));
    // Discharging below the level again: battery power.
    assert!(!ac(&mut r, 11, -8_000));
}

#[test]
fn never_claims_battery_power() {
    let set = Settings {
        on_battery: OnBattery::Never,
        ..Settings::default()
    };
    let st = Reporter::new().status(Some(&at(1, -8_000)), &set);
    assert!(st.ac_present && st.discharging && !st.shutdown_imminent);
    assert_eq!(st.remaining_percent, 1);
}

#[test]
fn always_follows_the_current() {
    let mut r = Reporter::new();
    assert!(!r.status(Some(&at(90, -8_000)), &always()).ac_present);
    assert!(r.status(Some(&at(90, 0)), &always()).ac_present);
    assert!(r.status(Some(&at(90, 3_000)), &always()).ac_present);
}

#[test]
fn disabled_descriptor_is_no_power_device() {
    let p = parse(&DISABLED_DESCRIPTOR);
    assert_eq!(&DISABLED_DESCRIPTOR[..3], &[0x06, 0x00, 0xFF]);
    assert!(
        p.usages
            .values()
            .flatten()
            .all(|u| u >> 16 == PAGE_VENDOR as u32)
    );
    assert_eq!(p.bits.len(), 1);
}

#[test]
fn encode_dispatch() {
    let mut buf = [0u8; 16];
    let set = Settings::default();
    let mut r = Reporter::new();
    assert_eq!(
        r.encode(REPORT_ID_CAPACITY, Some(&state()), &set, &mut buf),
        Some(11)
    );
    assert_eq!(r.encode(9, Some(&state()), &set, &mut buf), None);
    assert_eq!(
        r.encode(REPORT_ID_STATUS, Some(&state()), &set, &mut buf[..4]),
        None
    );
}
