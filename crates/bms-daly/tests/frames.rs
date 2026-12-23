//! Decodes real captures (see `fixtures/README.md`).

use bms_core::{BatteryState, DeciCelsius};
use bms_daly::{Assembler, Error, Status, Variant, parse_rated_d2, parse_rated_p81};

const D2_STATUS: &[u8] = include_bytes!("fixtures/d2_status.bin");
const D2_VERSION: &[u8] = include_bytes!("fixtures/d2_version.bin");
const P81_CELLS: &[u8] = include_bytes!("fixtures/p81_cells.bin");
const P81_STATUS: &[u8] = include_bytes!("fixtures/p81_status.bin");
const P81_VERSION: &[u8] = include_bytes!("fixtures/p81_version.bin");

/// Feeds `bytes` in chunks of `size` and collects the register payloads.
fn assemble(variant: Variant, bytes: &[u8], size: usize) -> Vec<Vec<u8>> {
    let mut asm = Assembler::new();
    let mut out = Vec::new();
    for c in bytes.chunks(size) {
        asm.push(variant, c, |f| out.push(f.to_vec()));
    }
    out
}

fn one(variant: Variant, bytes: &[u8]) -> Vec<u8> {
    let mut frames = assemble(variant, bytes, 512);
    assert_eq!(frames.len(), 1);
    frames.remove(0)
}

#[test]
fn d2_status() {
    let st = Status::parse_d2(&one(Variant::D2, D2_STATUS)).unwrap();
    assert_eq!(st.voltage_mv, 14_000);
    assert_eq!(st.current_ma, 3_000);
    assert_eq!(st.soc_permille, 900);
    assert_eq!(st.remaining_mah, 345_600);
    assert_eq!(st.cycles, 57);
    assert_eq!(st.cell_mv.as_slice(), &[4127, 4137, 4147, 4157]);
    assert_eq!(
        st.temperatures.as_slice(),
        &[
            DeciCelsius(200),
            DeciCelsius(210),
            DeciCelsius(220),
            DeciCelsius(230)
        ]
    );
    assert!(!st.charge_fet_on);
    assert!(st.discharge_fet_on);
    assert!(st.balancing);
    assert_eq!(st.alarms, 0);

    let mut state = BatteryState::default();
    st.apply(Some(400_000), &mut state);
    assert_eq!(state.soc_percent, 90);
    assert_eq!(state.full_charge_mah, 400_000);
    assert_eq!(state.design_mah, 400_000);
    assert!(state.is_charging());
    assert!(!state.faults.any());
    assert_eq!(state.cell_delta_mv(), Some(30));

    // Without the rated capacity, full capacity follows from SoC.
    st.apply(None, &mut state);
    assert_eq!(state.full_charge_mah, 384_000);
}

#[test]
fn p81_status() {
    let cells = one(Variant::P81, P81_CELLS);
    let status = one(Variant::P81, P81_STATUS);
    let st = Status::parse_p81(&cells, &status).unwrap();
    assert_eq!(st.voltage_mv, 13_000);
    assert_eq!(st.current_ma, -800);
    assert_eq!(st.soc_permille, 112);
    assert_eq!(st.remaining_mah, 20_100);
    assert_eq!(st.cycles, 0);
    assert_eq!(st.cell_mv.as_slice(), &[3281, 3216, 3235, 3284]);
    // Both probes read 255: not connected.
    assert!(st.temperatures.is_empty());
    assert!(st.charge_fet_on && st.discharge_fet_on);
    assert!(!st.balancing);
    assert_eq!(st.alarms, 0);

    let mut state = BatteryState::default();
    st.apply(None, &mut state);
    assert_eq!(state.soc_percent, 11);
    assert!(state.is_discharging());
}

#[test]
fn split_notifications_reassemble() {
    for size in [20, 23, 64, 128] {
        assert_eq!(assemble(Variant::D2, D2_STATUS, size).len(), 1, "{size}");
        assert_eq!(assemble(Variant::P81, P81_CELLS, size).len(), 1, "{size}");
    }
}

#[test]
fn other_variant_and_bad_crc_are_dropped() {
    assert!(assemble(Variant::P81, D2_STATUS, 512).is_empty());
    assert!(assemble(Variant::D2, P81_CELLS, 512).is_empty());
    let mut bad = D2_STATUS.to_vec();
    bad[10] ^= 1;
    assert!(assemble(Variant::D2, &bad, 20).is_empty());
    // Garbage before a frame is skipped, a good frame after it still decodes.
    let mut stream = vec![0x00, 0x11, 0x22];
    stream.extend_from_slice(D2_STATUS);
    let mut asm = Assembler::new();
    let mut n = 0;
    asm.push(Variant::D2, &stream[..3], |_| n += 1);
    asm.push(Variant::D2, &stream[3..], |_| n += 1);
    assert_eq!(n, 1);
}

#[test]
fn version_frames_are_not_status() {
    let v = one(Variant::D2, D2_VERSION);
    assert_eq!(Status::parse_d2(&v), Err(Error::TooShort));
    let v = one(Variant::P81, P81_VERSION);
    assert!(Status::parse_p81(&v, &v).is_err());
}

#[test]
fn hostile_input_never_panics() {
    let st = Status::parse_d2(&[0xFF; 124]);
    assert_eq!(st, Err(Error::BadCellCount(0xFFFF)));
    let mut regs = [0u8; 124];
    regs[98..100].copy_from_slice(&0u16.to_be_bytes());
    assert_eq!(Status::parse_d2(&regs), Err(Error::BadCellCount(0)));
    let mut cells = [0u8; 128];
    cells[120..122].copy_from_slice(&40u16.to_be_bytes());
    assert_eq!(
        Status::parse_p81(&cells, &[0; 124]),
        Err(Error::TooManyCells(40))
    );
    // Whole frames through the assembler, and the registers of each answer
    // as if its checksum had held.
    let d2 = one(Variant::D2, D2_STATUS);
    let p81_cells = one(Variant::P81, P81_CELLS);
    let p81_status = one(Variant::P81, P81_STATUS);
    let valid = [
        D2_STATUS,
        D2_VERSION,
        P81_CELLS,
        P81_STATUS,
        P81_VERSION,
        &d2,
        &p81_cells,
        &p81_status,
    ];
    checked_bytes::garbage::feed(&valid, |input| {
        let decode = |regs: &[u8]| {
            let parsed = [
                Status::parse_d2(regs),
                Status::parse_p81(regs, regs),
                Status::parse_p81(regs, &p81_status),
                Status::parse_p81(&p81_cells, regs),
            ];
            for st in parsed.into_iter().flatten() {
                st.apply(None, &mut BatteryState::default());
                st.apply(Some(1), &mut BatteryState::default());
            }
            let _ = parse_rated_d2(regs);
            let _ = parse_rated_p81(regs);
        };
        for variant in [Variant::D2, Variant::P81] {
            let mut asm = Assembler::new();
            for chunk in input.chunks(20) {
                asm.push(variant, chunk, decode);
            }
        }
        decode(input);
    });
    // A frame header that claims more bytes than ever arrive.
    let mut asm = Assembler::new();
    for _ in 0..10 {
        asm.push(Variant::D2, &[0xD2, 0x03, 0xFF, 1, 2, 3], |_| {
            panic!("no frame")
        });
    }
}
