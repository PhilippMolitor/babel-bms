//! Decodes our frames with a port of the VESC firmware's own decoder
//! (`bms_process_can_frame` in `vedderb/bldc` `comm/bms.c` and
//! `buffer_get_*` in `util/buffer.c`) and checks the values it would see.

// The decoder helpers below are test code outside `#[test]` functions.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use bms_core::{BatteryState, DeciCelsius};
use vesc_can::{Counters, Frame, PacketId, Telemetry, float32_auto};

/// `buffer_get_float32_auto`, line by line.
fn get_f32_auto(b: &[u8], ind: &mut usize) -> f32 {
    let res = u32::from_be_bytes(b[*ind..*ind + 4].try_into().unwrap());
    *ind += 4;
    let mut e = ((res >> 23) & 0xFF) as i32;
    let sig_i = res & 0x7F_FFFF;
    let neg = res & (1 << 31) != 0;
    let mut sig = 0.0f64;
    if e != 0 || sig_i != 0 {
        sig = sig_i as f64 / (8_388_608.0 * 2.0) + 0.5;
        e -= 126;
    }
    if neg {
        sig = -sig;
    }
    (sig * 2f64.powi(e)) as f32
}

fn get_f16(b: &[u8], scale: f32, ind: &mut usize) -> f32 {
    let v = i16::from_be_bytes([b[*ind], b[*ind + 1]]);
    *ind += 2;
    v as f32 / scale
}

#[derive(Debug, Default)]
struct Values {
    v_tot: f32,
    v_charge: f32,
    i_in: f32,
    i_in_ic: f32,
    ah_cnt: f32,
    wh_cnt: f32,
    cell_num: usize,
    v_cell: Vec<f32>,
    vcell_filled: usize,
    temp_adc_num: usize,
    temps_adc: Vec<f32>,
    temps_filled: usize,
    soc: f32,
    soh: f32,
    t_cell_max: f32,
    v_cell_min: f32,
    v_cell_max: f32,
    is_charging: bool,
    is_balancing: bool,
    is_charge_allowed: bool,
    data_version: u8,
    got_stat: bool,
    ah_chg_total: f32,
    wh_chg_total: f32,
    ah_dis_total: f32,
    wh_dis_total: f32,
    node: Option<u8>,
}

impl Values {
    fn process(&mut self, f: &Frame) {
        let d = f.data();
        let mut ind = 0;
        assert!(f.id < 1 << 29, "extended IDs are 29 bits");
        let node = f.node();
        assert!(self.node.is_none_or(|n| n == node));
        self.node = Some(node);
        match f.packet() {
            45 => {
                self.v_cell_min = get_f16(d, 1e3, &mut ind);
                self.v_cell_max = get_f16(d, 1e3, &mut ind);
                self.soc = d[ind] as f32 / 255.0;
                self.soh = d[ind + 1] as f32 / 255.0;
                self.t_cell_max = d[ind + 2] as i8 as f32;
                let stat = d[ind + 3];
                self.is_charging = stat & 1 != 0;
                self.is_balancing = stat & 2 != 0;
                self.is_charge_allowed = stat & 4 != 0;
                self.data_version = stat >> 4;
                self.got_stat = true;
            }
            38 => {
                self.v_tot = get_f32_auto(d, &mut ind);
                self.v_charge = get_f32_auto(d, &mut ind);
            }
            39 => {
                self.i_in = get_f32_auto(d, &mut ind);
                self.i_in_ic = get_f32_auto(d, &mut ind);
            }
            40 => {
                self.ah_cnt = get_f32_auto(d, &mut ind);
                self.wh_cnt = get_f32_auto(d, &mut ind);
            }
            41 => {
                let mut ofs = d[0] as usize;
                let num = d[1] as usize;
                ind = 2;
                if ofs == 0 {
                    self.vcell_filled = 0;
                }
                let contiguous = ofs == self.vcell_filled;
                while ind < d.len() {
                    self.v_cell[ofs] = get_f16(d, 1e3, &mut ind);
                    ofs += 1;
                }
                if contiguous {
                    self.vcell_filled = ofs;
                    if self.vcell_filled >= num {
                        self.cell_num = num;
                    }
                }
            }
            43 => {
                let mut ofs = d[0] as usize;
                let num = d[1] as usize;
                ind = 2;
                if ofs == 0 {
                    self.temps_filled = 0;
                }
                let contiguous = ofs == self.temps_filled;
                while ind < d.len() {
                    self.temps_adc[ofs] = get_f16(d, 1e2, &mut ind);
                    ofs += 1;
                }
                if contiguous {
                    self.temps_filled = ofs;
                    if self.temps_filled >= num {
                        self.temp_adc_num = num;
                    }
                }
            }
            53 => {
                self.ah_chg_total = get_f32_auto(d, &mut ind);
                self.wh_chg_total = get_f32_auto(d, &mut ind);
            }
            54 => {
                self.ah_dis_total = get_f32_auto(d, &mut ind);
                self.wh_dis_total = get_f32_auto(d, &mut ind);
            }
            42 => assert_eq!(d.len(), 8),
            p => panic!("unexpected packet {p}"),
        }
    }
}

fn pack() -> BatteryState {
    let mut s = BatteryState {
        voltage_mv: 52_340,
        current_ma: -12_500,
        remaining_mah: 30_000,
        full_charge_mah: 38_000,
        design_mah: 40_000,
        soc_percent: 79,
        charge_fet_on: true,
        discharge_fet_on: true,
        ..Default::default()
    };
    for i in 0..14 {
        s.cell_mv.push(3700 + i * 3).unwrap();
    }
    s.temperatures
        .extend_from_slice(&[
            DeciCelsius(215),
            DeciCelsius(318),
            DeciCelsius(-52),
            DeciCelsius(260),
        ])
        .unwrap();
    s
}

fn decode(frames: &[Frame]) -> Values {
    let mut v = Values {
        v_cell: vec![0.0; 50],
        temps_adc: vec![0.0; 50],
        ..Default::default()
    };
    for f in frames {
        v.process(f);
    }
    v
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
}

#[test]
fn float32_auto_matches_vesc() {
    for v in [
        0.0f32, 1.0, -1.0, 0.5, 52.34, -12.5, 1e-3, 123_456.79, -3.7e10,
    ] {
        let b = float32_auto(v).to_be_bytes();
        assert_eq!(get_f32_auto(&b, &mut 0), v, "{v}");
    }
    assert_eq!(float32_auto(1e-39), 0);
    assert_eq!(float32_auto(f32::NAN), 0);
}

#[test]
fn controller_sees_the_pack() {
    let s = pack();
    let t = Telemetry { node_id: 42 };
    let frames = t.frames(&s, &Counters::default());
    let v = decode(&frames);

    assert_eq!(v.node, Some(42));
    assert!(close(v.v_tot, 52.34));
    assert_eq!(v.v_charge, 0.0);
    assert!(close(v.i_in, 12.5), "discharge is positive on VESC");
    assert!(close(v.i_in_ic, 12.5));

    assert_eq!(v.cell_num, 14);
    for (i, cell) in v.v_cell[..14].iter().enumerate() {
        assert!(close(*cell, (3700 + i as u16 * 3) as f32 / 1000.0));
    }
    assert_eq!(v.temp_adc_num, 4);
    assert!(close(v.temps_adc[0], 21.5));
    assert!(close(v.temps_adc[2], -5.2));

    assert!(v.got_stat);
    assert!(close(v.v_cell_min, 3.7));
    assert!(close(v.v_cell_max, 3.739));
    assert!((v.soc - 0.79).abs() < 0.005);
    assert!((v.soh - 0.95).abs() < 0.005, "38/40 Ah");
    assert_eq!(v.t_cell_max, 31.0);
    assert!(!v.is_charging && !v.is_balancing && v.is_charge_allowed);
    assert_eq!(v.data_version, 0);
}

#[test]
fn charging_and_balancing() {
    let mut s = pack();
    s.current_ma = 5_000;
    s.balancing = true;
    s.balancing_cells = 0b100;
    let frames = Telemetry::default().frames(&s, &Counters::default());
    let v = decode(&frames);
    assert!(close(v.i_in, -5.0));
    assert!(close(v.v_charge, 52.34));
    assert!(v.is_charging && v.is_balancing);
    let bal = frames
        .iter()
        .find(|f| f.packet() == PacketId::BmsBal as u8)
        .unwrap();
    assert_eq!(bal.data(), &[14, 0, 0, 0, 0, 0, 0, 0b100]);
}

#[test]
fn charge_not_allowed_on_fault_or_open_fet() {
    let mut s = pack();
    s.faults.cell_overvoltage = true;
    assert!(!decode(&Telemetry::default().frames(&s, &Counters::default())).is_charge_allowed);
    let mut s = pack();
    s.charge_fet_on = false;
    assert!(!decode(&Telemetry::default().frames(&s, &Counters::default())).is_charge_allowed);
}

#[test]
fn no_limit_frame_without_cells() {
    let mut s = pack();
    s.cell_mv.clear();
    let frames = Telemetry::default().frames(&s, &Counters::default());
    assert!(
        !frames
            .iter()
            .any(|f| f.packet() == PacketId::BmsSocSohTempStat as u8)
    );
    assert!(!decode(&frames).got_stat);
}

#[test]
fn max_pack_fits() {
    let mut s = pack();
    s.cell_mv.clear();
    s.temperatures.clear();
    for _ in 0..bms_core::MAX_CELLS {
        s.cell_mv.push(3300).unwrap();
    }
    for _ in 0..bms_core::MAX_TEMPS {
        s.temperatures.push(DeciCelsius(250)).unwrap();
    }
    let frames = Telemetry::default().frames(&s, &Counters::default());
    // 3 + 11 cell + 1 bal + 3 temp + 1 stat + 2 totals
    assert_eq!(frames.len(), 21);
    let v = decode(&frames);
    assert_eq!(v.cell_num, 32);
    assert_eq!(v.temp_adc_num, 8);
}

#[test]
fn counters_integrate() {
    let mut c = Counters::default();
    let mut s = pack();
    s.voltage_mv = 50_000;
    s.current_ma = -10_000;
    c.update(&s, 3_600_000);
    s.current_ma = 4_000;
    c.update(&s, 1_800_000);
    assert!(close(c.ah, 8.0));
    assert!(close(c.ah_dis_total, 10.0));
    assert!(close(c.wh_dis_total, 500.0));
    assert!(close(c.ah_chg_total, 2.0));
    assert!(close(c.wh_chg_total, 100.0));
    let v = decode(&Telemetry::default().frames(&s, &c));
    assert!(close(v.ah_cnt, 8.0) && close(v.wh_cnt, 400.0));
    assert!(close(v.ah_dis_total, 10.0) && close(v.ah_chg_total, 2.0));
    assert!(close(v.wh_dis_total, 500.0) && close(v.wh_chg_total, 100.0));
}

#[test]
fn answers_pings() {
    let t = Telemetry { node_id: 7 };
    let ping = Frame::new(PacketId::Ping.can_id(7), &[3]);
    let pong = t.reply(&ping).unwrap();
    assert_eq!(pong.id, PacketId::Pong.can_id(3));
    assert_eq!(pong.data(), &[7, vesc_can::HW_TYPE_VESC_BMS]);
    assert!(
        t.reply(&Frame::new(PacketId::Ping.can_id(8), &[3]))
            .is_none()
    );
}

#[test]
fn picks_free_node_id() {
    let mut seen = vesc_can::SeenNodes::default();
    seen.record(&Frame::new(PacketId::Status.can_id(10), &[]));
    seen.record(&Frame::new(PacketId::Status.can_id(11), &[]));
    assert_eq!(seen.free_id(10), 12);
    assert_eq!(seen.free_id(5), 5);
}

#[test]
fn settings_roundtrip() {
    use vesc_can::Settings;
    let s = Settings {
        enabled: false,
        node_id: 42,
        kbps: 250,
        rate_hz: 20,
    };
    assert_eq!(Settings::from_bytes(&s.to_bytes()), Some(s));
    assert_eq!(Settings::from_bytes(&[0xFF; 8]), None);
    let mut b = s.to_bytes();
    b[3] ^= 1;
    assert_eq!(Settings::from_bytes(&b), None);
    assert!(Settings::default().is_valid());
    assert!(!Settings { kbps: 300, ..s }.is_valid());
    assert!(!Settings { node_id: 255, ..s }.is_valid());
}
