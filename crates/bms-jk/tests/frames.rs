//! Decodes real captures (see `fixtures/README.md`).

use bms_core::{BatteryState, DeciCelsius};
use bms_jk::{Assembler, CellInfo, DeviceInfo, FRAME_LEN, Frame, Layout, Settings, checksum};

const CELL_24S: &[u8; FRAME_LEN] = include_bytes!("fixtures/jk02_24s_cell.bin");
const DEV_24S: &[u8; FRAME_LEN] = include_bytes!("fixtures/jk02_24s_dev.bin");
const CELL_32S: &[u8; FRAME_LEN] = include_bytes!("fixtures/jk02_32s_cell.bin");
const DEV_32S: &[u8; FRAME_LEN] = include_bytes!("fixtures/jk02_32s_dev.bin");
const CELL_V15: &[u8; FRAME_LEN] = include_bytes!("fixtures/jk02_32s_v15_cell.bin");
const DEV_V15: &[u8; FRAME_LEN] = include_bytes!("fixtures/jk02_32s_v15_dev.bin");
const CELL_V19: &[u8; FRAME_LEN] = include_bytes!("fixtures/jk02_32s_v19_27_cell.bin");
const DEV_V19: &[u8; FRAME_LEN] = include_bytes!("fixtures/jk02_32s_v19_27_dev.bin");
const DEV_READY: &[u8] = include_bytes!("fixtures/jk02_32s_v19_05_dev_with_ready.bin");
const ACK_AT: &[u8] = include_bytes!("fixtures/jk02_24s_ack_with_at.bin");
const SETTINGS_24S: &[u8; FRAME_LEN] = include_bytes!("fixtures/jk02_24s_settings.bin");

/// Feeds `bytes` in notification-sized chunks and collects the frames.
fn assemble(chunks: &[&[u8]]) -> Vec<[u8; FRAME_LEN]> {
    let mut asm = Assembler::new();
    let mut out = Vec::new();
    for c in chunks {
        asm.push(c, |f| out.push(*f.raw));
    }
    out
}

fn split(bytes: &[u8], size: usize) -> Vec<&[u8]> {
    bytes.chunks(size).collect()
}

#[test]
fn device_info() {
    let cases: [(&[u8; FRAME_LEN], &str, &str, &str, Layout); 4] = [
        (DEV_24S, "JK-B2A20S20P", "10.XG", "10.08", Layout::Jk02_24S),
        (DEV_32S, "JK_B2A8S20P", "11.XA", "11.48", Layout::Jk02_32S),
        (DEV_V15, "JK_PB2A16S20P", "15A", "15.38", Layout::Jk02_32S),
        (DEV_V19, "JK-PB2A16S20P", "19A", "19.27", Layout::Jk02_32S),
    ];
    for (raw, model, hw, sw, layout) in cases {
        let info = DeviceInfo::parse(Frame { raw }).unwrap();
        assert_eq!(info.model, model);
        assert_eq!(info.hardware_version, hw);
        assert_eq!(info.software_version, sw);
        assert_eq!(info.layout_hint(), Some(layout));
    }
    let info = DeviceInfo::parse(Frame { raw: DEV_24S }).unwrap();
    assert_eq!(info.name, "JK-BMS-A");
    assert_eq!(info.serial, "20328160");
    assert_eq!(DeviceInfo::parse(Frame { raw: CELL_24S }), None);
}

#[test]
fn layout_detection_ignores_wrong_hint() {
    for (raw, layout) in [
        (CELL_24S, Layout::Jk02_24S),
        (CELL_32S, Layout::Jk02_32S),
        (CELL_V15, Layout::Jk02_32S),
        (CELL_V19, Layout::Jk02_32S),
    ] {
        let f = Frame { raw };
        for hint in [None, Some(Layout::Jk02_24S), Some(Layout::Jk02_32S)] {
            assert_eq!(Layout::detect(f, hint), Some(layout));
        }
    }
    assert_eq!(Layout::detect(Frame { raw: DEV_32S }, None), None);
}

#[test]
fn cell_info_24s() {
    let c = CellInfo::parse(Frame { raw: CELL_24S }, Layout::Jk02_24S).unwrap();
    assert_eq!(c.cell_mv.len(), 16);
    assert_eq!(
        &c.cell_mv[..],
        &[
            3310, 3314, 3313, 3312, 3312, 3308, 3312, 3309, 3309, 3309, 3309, 3312, 3313, 3309,
            3310, 3309
        ]
    );
    assert_eq!(c.voltage_mv, 52_971);
    assert_eq!(c.current_ma, 2_329);
    assert_eq!(c.soc_percent, 56);
    assert_eq!(c.remaining_mah, 113_245);
    assert_eq!(c.capacity_mah, 202_000);
    assert_eq!(c.cycles, 60);
    assert_eq!(c.soh_percent, 100);
    assert!(c.charge_fet_on && c.discharge_fet_on && !c.balancing);
    assert_eq!(c.errors, 0);
    assert_eq!(&c.temperatures[..], &[DeciCelsius(181), DeciCelsius(186)]);
    assert_eq!(c.mosfet_temperature, Some(DeciCelsius(228)));

    let mut s = BatteryState::default();
    c.apply(&mut s);
    assert!(s.is_charging());
    assert_eq!(s.cell_delta_mv(), Some(6));
    assert!(!s.faults.any());
}

#[test]
fn cell_info_32s() {
    let c = CellInfo::parse(Frame { raw: CELL_32S }, Layout::Jk02_32S).unwrap();
    assert_eq!(
        &c.cell_mv[..],
        &[3315, 3315, 3315, 3312, 3313, 3312, 3313, 3313]
    );
    assert_eq!(c.voltage_mv, 26_509);
    assert_eq!(c.current_ma, -7_063);
    assert_eq!(c.soc_percent, 68);
    assert_eq!(c.remaining_mah, 142_464);
    assert_eq!(c.capacity_mah, 210_000);
    assert_eq!(c.cycles, 21);
    assert!(c.charge_fet_on && c.discharge_fet_on);
    assert_eq!(&c.temperatures[..], &[DeciCelsius(284), DeciCelsius(292)]);
    assert_eq!(c.mosfet_temperature, Some(DeciCelsius(310)));

    let mut s = BatteryState::default();
    c.apply(&mut s);
    assert!(s.is_discharging());
    // 142.464 Ah at 7.063 A
    assert_eq!(s.time_to_empty_s(), Some(72_613));
}

#[test]
fn cell_info_newer_firmware() {
    let c = CellInfo::parse(Frame { raw: CELL_V15 }, Layout::Jk02_32S).unwrap();
    assert_eq!(c.cell_mv.len(), 16);
    assert_eq!(c.voltage_mv, 53_224);
    assert_eq!(c.current_ma, 31_881);
    assert_eq!(c.soc_percent, 25);
    assert_eq!(c.remaining_mah, 49_286);
    assert_eq!(c.capacity_mah, 200_000);
    assert_eq!(c.cycles, 9);

    let c = CellInfo::parse(Frame { raw: CELL_V19 }, Layout::Jk02_32S).unwrap();
    assert_eq!(c.cell_mv.len(), 8);
    assert_eq!(c.voltage_mv, 26_481);
    assert_eq!(c.current_ma, -12_684);
    assert_eq!(c.soc_percent, 78);
    assert_eq!(c.remaining_mah, 244_296);
    assert_eq!(c.capacity_mah, 314_000);
    assert_eq!(c.cycles, 15);
}

#[test]
fn faults_from_alarm_bits() {
    let mut raw = *CELL_32S;
    raw[166..170].copy_from_slice(&((1u32 << 11) | (1 << 14) | (1 << 28)).to_le_bytes());
    raw[299] = bms_jk::checksum(&raw[..299]);
    let c = CellInfo::parse(Frame { raw: &raw }, Layout::Jk02_32S).unwrap();
    let f = c.faults();
    assert!(f.cell_undervoltage && f.short_circuit && f.fet_locked);
    assert!(!f.charge_overcurrent);
}

#[test]
fn assembles_split_frames() {
    // Typical module: 20-byte notifications; newer: up to MTU-3.
    for size in [20, 128, 244, 300] {
        let frames = assemble(&split(CELL_32S, size));
        assert_eq!(frames, vec![*CELL_32S], "chunk size {size}");
    }
}

#[test]
fn assembles_back_to_back_frames_with_noise() {
    // AT keep-alive and an ACK, then a device info frame with a trailing
    // ready message, then a cell frame whose start shares a notification
    // with the end of the previous one.
    let mut stream = Vec::new();
    stream.extend_from_slice(ACK_AT);
    stream.extend_from_slice(DEV_READY);
    stream.extend_from_slice(b"AT\r\n");
    stream.extend_from_slice(CELL_24S);
    stream.extend_from_slice(CELL_32S);
    let frames = assemble(&split(&stream, 61));
    assert_eq!(frames.len(), 3);
    assert_eq!(frames[0][4], 0x03);
    assert_eq!(&frames[1], CELL_24S);
    assert_eq!(&frames[2], CELL_32S);
}

#[test]
fn drops_corrupt_and_truncated_frames() {
    let mut bad = *CELL_32S;
    bad[100] ^= 0xFF;
    // A frame that loses its last fragment is discarded when the next one starts.
    let frames = assemble(&[&bad, &CELL_24S[..200], CELL_32S]);
    assert_eq!(frames, vec![*CELL_32S]);
}

#[test]
fn settings_balancer_switch() {
    let frames = assemble(&split(SETTINGS_24S, 20));
    assert_eq!(frames.len(), 1);
    let on = Settings::parse(Frame { raw: &frames[0] }).unwrap();
    assert!(on.balancer_on);
    assert_eq!(Settings::parse(Frame { raw: CELL_24S }), None);
    assert_eq!(
        CellInfo::parse(Frame { raw: SETTINGS_24S }, Layout::Jk02_24S),
        None
    );

    // The same frame with the balancer switched off.
    let mut raw = *SETTINGS_24S;
    raw[126] = 0;
    raw[FRAME_LEN - 1] = checksum(&raw[..FRAME_LEN - 1]);
    assert_eq!(assemble(&[&raw[..]]).len(), 1);
    let off = Settings::parse(Frame { raw: &raw }).unwrap();
    assert!(!off.balancer_on);

    // Cell info that follows keeps the switch the settings reported.
    let mut s = BatteryState::default();
    assert_eq!(s.balancer_enabled, None);
    off.apply(&mut s);
    let c = CellInfo::parse(Frame { raw: CELL_24S }, Layout::Jk02_24S).unwrap();
    c.apply(&mut s);
    assert_eq!(s.balancer_enabled, Some(false));
}

/// Every decoder, as for a frame whose checksum happened to hold.
fn decode(f: Frame<'_>) {
    let _ = DeviceInfo::parse(f).map(|d| d.layout_hint());
    if let Some(s) = Settings::parse(f) {
        s.apply(&mut BatteryState::default());
    }
    for hint in [None, Some(Layout::Jk02_24S), Some(Layout::Jk02_32S)] {
        let _ = Layout::detect(f, hint);
    }
    for layout in [Layout::Jk02_24S, Layout::Jk02_32S] {
        if let Some(c) = CellInfo::parse(f, layout) {
            c.apply(&mut BatteryState::default());
        }
    }
}

#[test]
fn garbage_never_panics() {
    let valid: [&[u8]; 6] = [CELL_24S, CELL_32S, DEV_32S, SETTINGS_24S, DEV_READY, ACK_AT];
    checked_bytes::garbage::feed(&valid, |input| {
        let mut asm = Assembler::new();
        for chunk in input.chunks(20) {
            asm.push(chunk, decode);
        }
        // Straight into the decoders too, as each kind of frame: noise
        // rarely gets past the preamble and the checksum.
        let mut raw = [0u8; FRAME_LEN];
        for (dst, &src) in raw.iter_mut().zip(input) {
            *dst = src;
        }
        decode(Frame { raw: &raw });
        for kind in 1..=3 {
            raw[4] = kind;
            decode(Frame { raw: &raw });
        }
    });
}
