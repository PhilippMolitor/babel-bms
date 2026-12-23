//! Decodes real captures (see `fixtures/README.md`).

use bms_ant::{
    Assembler, DeviceInfo, Error, FN_DEVICE_INFO_ANSWER, FN_STATUS_ANSWER, Frame, Status,
};
use bms_core::{BatteryState, DeciCelsius};

const STATUS: &[u8] = include_bytes!("fixtures/status.bin");
const DEVICE_INFO: &[u8] = include_bytes!("fixtures/device_info.bin");

/// Feeds `bytes` in chunks of `size`; returns (function, data) of each frame.
fn assemble(bytes: &[u8], size: usize) -> Vec<(u8, Vec<u8>)> {
    let mut asm = Assembler::new();
    let mut out = Vec::new();
    for c in bytes.chunks(size) {
        asm.push(c, |f| out.push((f.function, f.data.to_vec())));
    }
    out
}

fn frame(f: &(u8, Vec<u8>)) -> Frame<'_> {
    Frame {
        function: f.0,
        address: 0,
        data: &f.1,
    }
}

#[test]
fn status() {
    let frames = assemble(STATUS, 20);
    assert_eq!(frames.len(), 1);
    let st = Status::parse(frame(&frames[0])).unwrap();
    assert_eq!(st.voltage_mv, 50_880);
    assert_eq!(st.current_ma, 2_100);
    assert_eq!(st.soc_percent, 10);
    assert_eq!(st.soh_percent, 100);
    assert_eq!(st.design_mah, 80_000);
    assert_eq!(st.remaining_mah, 9_957);
    assert_eq!(st.cell_mv.len(), 22);
    assert_eq!(st.cell_mv[0], 2334);
    assert_eq!(st.cell_mv[9], 2190);
    assert_eq!(st.cell_mv[21], 2335);
    assert_eq!(
        st.temperatures.as_slice(),
        &[DeciCelsius(290); 4]
            .iter()
            .chain(&[DeciCelsius(300); 2])
            .copied()
            .collect::<Vec<_>>()
    );
    assert!(st.charge_fet_on && st.discharge_fet_on);
    assert!(!st.balancing);
    assert_eq!(st.protections, 0);

    let mut state = BatteryState::default();
    st.apply(&mut state);
    assert_eq!(state.cycle_count, 190);
    assert_eq!(state.cell_delta_mv(), Some(148));
    assert_eq!(state.full_charge_mah, 80_000);
    assert_eq!(state.soh_percent, Some(100));
    assert!(!state.faults.any());
}

#[test]
fn device_info_with_extra_section() {
    for size in [20, 48] {
        let frames = assemble(DEVICE_INFO, size);
        assert_eq!(frames.len(), 1, "{size}");
        let info = DeviceInfo::parse(frame(&frames[0])).unwrap();
        assert_eq!(info.hardware, "24BH");
        assert_eq!(info.software, "24BHUB00-211026A");
        assert_eq!(Status::parse(frame(&frames[0])), Err(Error::NotStatus));
    }
}

#[test]
fn bad_crc_and_tail_are_dropped() {
    let mut bad = STATUS.to_vec();
    bad[40] ^= 1;
    assert!(assemble(&bad, 20).is_empty());
    let mut bad = STATUS.to_vec();
    let n = bad.len();
    bad[n - 1] = 0;
    assert!(assemble(&bad, 20).is_empty());
    // A new frame start drops a half-received one.
    let mut asm = Assembler::new();
    let mut n = 0;
    asm.push(&STATUS[..50], |_| n += 1);
    asm.push(STATUS, |_| n += 1);
    assert_eq!(n, 1);
}

#[test]
fn hostile_input_never_panics() {
    let mut data = vec![0u8; 200];
    data[3] = 40;
    let parsed = Status::parse(Frame {
        function: FN_STATUS_ANSWER,
        address: 0,
        data: &data,
    });
    assert_eq!(parsed, Err(Error::BadCellCount(40)));
    data[3] = 32;
    data[2] = 200;
    let f = Frame {
        function: FN_STATUS_ANSWER,
        address: 0,
        data: &data,
    };
    assert_eq!(Status::parse(f), Err(Error::BadTempCount(200)));
    // Whole frames through the assembler, and the data of each answer as
    // if its checksum had held.
    let status = assemble(STATUS, 20).remove(0).1;
    let info = assemble(DEVICE_INFO, 20).remove(0).1;
    checked_bytes::garbage::feed(&[STATUS, DEVICE_INFO, &status, &info], |input| {
        let decode = |f: Frame<'_>| {
            if let Ok(st) = Status::parse(f) {
                st.apply(&mut BatteryState::default());
            }
            let _ = DeviceInfo::parse(f);
        };
        let mut asm = Assembler::new();
        for chunk in input.chunks(20) {
            asm.push(chunk, decode);
        }
        for function in [FN_STATUS_ANSWER, FN_DEVICE_INFO_ANSWER] {
            decode(Frame {
                function,
                address: 0,
                data: input,
            });
        }
    });
    // Header that promises an extra section that never ends.
    let mut asm = Assembler::new();
    let mut f = vec![0x7E, 0xA1, 0x12, 0, 0, 0, 0, 0, 0xFF, 0, 0, 0xFF];
    f.extend_from_slice(&[0; 600]);
    asm.push(&f, |_| panic!("no frame"));
}
