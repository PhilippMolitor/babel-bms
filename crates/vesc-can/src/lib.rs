//! Presents any BMS as a VESC BMS on a VESC CAN bus.
//!
//! A VESC motor controller with *App Settings → General → BMS Type = VESC*
//! listens for the telemetry a VESC BMS broadcasts and uses it to limit
//! current (cell temperature, SoC, lowest and highest cell voltage) and to
//! show the pack in VESC Tool. This crate turns a vendor-neutral
//! [`BatteryState`] into exactly those frames.
//!
//! The wire format follows `bms_send_status_can()` in the VESC firmware
//! (`vedderb/bldc`, `comm/bms.c`) and the status thread of `vedderb/vesc_bms_fw`
//! (`comm_can.c`): 29-bit extended IDs of `packet_id << 8 | node_id`,
//! big-endian payloads, "float32 auto" for currents and voltages and scaled
//! 16-bit integers for cells and temperatures.
//!
//! The controller drops BMS data older than two seconds, so call
//! [`Telemetry::frames`] at least every second (the VESC BMS default is
//! 10 Hz) and stop sending when the BMS data goes stale: the controller then
//! behaves as if the BMS was unplugged.
#![no_std]

use bms_core::BatteryState;
use heapless::Vec;

/// Default CAN bitrate of VESC controllers.
pub const DEFAULT_BITRATE: u32 = 500_000;
/// Default node ID for the emulated BMS.
pub const DEFAULT_NODE_ID: u8 = 10;
/// How often to send telemetry by default.
pub const DEFAULT_RATE_HZ: u8 = 10;

/// VESC CAN packet IDs (`CAN_PACKET_ID` in `datatypes.h`) this crate uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum PacketId {
    Status = 9,
    Ping = 17,
    Pong = 18,
    BmsVTot = 38,
    BmsI = 39,
    BmsAhWh = 40,
    BmsVCell = 41,
    BmsBal = 42,
    BmsTemps = 43,
    BmsHum = 44,
    BmsSocSohTempStat = 45,
    BmsAhWhChgTotal = 53,
    BmsAhWhDisTotal = 54,
}

impl PacketId {
    /// The 29-bit extended ID for this packet from `node`.
    pub const fn can_id(self, node: u8) -> u32 {
        (self as u32) << 8 | node as u32
    }
}

/// `HW_TYPE_VESC_BMS`, sent in reply to a ping.
pub const HW_TYPE_VESC_BMS: u8 = 1;

/// A classic CAN frame with an extended (29-bit) ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Frame {
    pub id: u32,
    len: u8,
    data: [u8; 8],
}

impl Frame {
    /// A frame with the first eight bytes of `data`.
    pub fn new(id: u32, data: &[u8]) -> Self {
        let mut d = [0; 8];
        let mut len = 0;
        for (dst, &src) in d.iter_mut().zip(data) {
            *dst = src;
            len += 1;
        }
        Self { id, len, data: d }
    }

    pub fn data(&self) -> &[u8] {
        self.data.get(..self.len as usize).unwrap_or(&self.data)
    }

    /// The VESC packet ID (bits 8..16 of the ID).
    pub const fn packet(&self) -> u8 {
        (self.id >> 8) as u8
    }

    /// The sender's node ID (bits 0..8 of the ID).
    pub const fn node(&self) -> u8 {
        self.id as u8
    }
}

/// Builds frame payloads the way VESC's `buffer_append_*` do. A frame holds
/// eight bytes; what a packet appends past that is dropped.
struct Buf(Vec<u8, 8>);

impl Buf {
    const fn new() -> Self {
        Self(Vec::new())
    }
    fn put(&mut self, bytes: &[u8]) {
        let _ = self.0.extend_from_slice(bytes);
    }
    fn u8(&mut self, v: u8) {
        self.put(&[v]);
    }
    fn i16(&mut self, v: i16) {
        self.put(&v.to_be_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.put(&v.to_be_bytes());
    }
    fn f32_auto(&mut self, v: f32) {
        self.u32(float32_auto(v));
    }
    /// `buffer_append_float16`: `(int16_t)(v * scale)`, saturated.
    fn f16(&mut self, v: f32, scale: f32) {
        self.i16(sat_i16(v * scale));
    }
    fn frame(&self, packet: PacketId, node: u8) -> Frame {
        Frame::new(packet.can_id(node), &self.0)
    }
}

fn sat_i16(v: f32) -> i16 {
    if v.is_nan() {
        0
    } else if v >= i16::MAX as f32 {
        i16::MAX
    } else if v <= i16::MIN as f32 {
        i16::MIN
    } else {
        v as i16
    }
}

/// VESC's `buffer_append_float32_auto` encoding.
///
/// VESC builds it from `frexpf`: sign, 8-bit exponent biased by 126 for a
/// significand in `[0.5, 1)`, and 23 significand bits. For normal numbers
/// that is bit-for-bit the IEEE 754 single, so this is `to_bits()` with
/// VESC's edge cases: tiny and subnormal numbers become 0, NaN becomes 0.
pub fn float32_auto(v: f32) -> u32 {
    if v.is_nan() || v.abs() < 1.5e-38 {
        return 0;
    }
    v.to_bits()
}

/// Charge and discharge totals the controller shows in VESC Tool.
///
/// A real VESC BMS counts these with its own current sensor; here they are
/// integrated from the BMS's current readings since power-up.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Counters {
    /// Net amp-hours drawn (discharge positive), like VESC's `ah_cnt`.
    pub ah: f32,
    pub wh: f32,
    pub ah_chg_total: f32,
    pub wh_chg_total: f32,
    pub ah_dis_total: f32,
    pub wh_dis_total: f32,
}

impl Counters {
    /// Accumulates `dt_ms` at the state's current and voltage.
    pub fn update(&mut self, state: &BatteryState, dt_ms: u32) {
        let hours = dt_ms as f32 / 3_600_000.0;
        // VESC's i_in is positive while discharging.
        let i = -(state.current_ma as f32) / 1000.0;
        let v = state.voltage_mv as f32 / 1000.0;
        let ah = i * hours;
        let wh = ah * v;
        self.ah += ah;
        self.wh += wh;
        if ah > 0.0 {
            self.ah_dis_total += ah;
            self.wh_dis_total += wh;
        } else {
            self.ah_chg_total -= ah;
            self.wh_chg_total -= wh;
        }
    }
}

/// Most frames one telemetry round can produce (32 cells, 8 probes).
pub const MAX_FRAMES: usize = 24;

/// Settings of the emulated VESC BMS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Telemetry {
    /// Our node ID on the CAN bus; must differ from every controller's.
    pub node_id: u8,
}

impl Default for Telemetry {
    fn default() -> Self {
        Self {
            node_id: DEFAULT_NODE_ID,
        }
    }
}

impl Telemetry {
    /// One round of VESC BMS telemetry for `state`, in the order a VESC BMS
    /// sends it.
    ///
    /// The status frame that drives the controller's current limits
    /// (`BMS_SOC_SOH_TEMP_STAT`) is only sent once the BMS has reported cell
    /// voltages: a lowest cell of 0 V would make the controller cut power.
    pub fn frames(&self, state: &BatteryState, counters: &Counters) -> Vec<Frame, MAX_FRAMES> {
        let id = self.node_id;
        let mut out = Vec::new();
        let mut push = |f: Frame| {
            let _ = out.push(f);
        };

        let v_tot = state.voltage_mv as f32 / 1000.0;
        // VESC's i_in is positive while discharging.
        let i_in = -(state.current_ma as f32) / 1000.0;

        // V_TOT: pack voltage, charger input voltage.
        let mut b = Buf::new();
        b.f32_auto(v_tot);
        b.f32_auto(if state.is_charging() { v_tot } else { 0.0 });
        push(b.frame(PacketId::BmsVTot, id));

        // I: current from the shunt and from the BMS IC (same source here).
        let mut b = Buf::new();
        b.f32_auto(i_in);
        b.f32_auto(i_in);
        push(b.frame(PacketId::BmsI, id));

        let mut b = Buf::new();
        b.f32_auto(counters.ah);
        b.f32_auto(counters.wh);
        push(b.frame(PacketId::BmsAhWh, id));

        // V_CELL: [offset, count, up to 3 x mV]. The controller only shows
        // the cells once the frames arrive in order from offset 0.
        let cells = &state.cell_mv;
        let n = cells.len().min(u8::MAX as usize);
        for (i, chunk) in cells.chunks(3).enumerate() {
            let mut b = Buf::new();
            b.u8((i * 3) as u8);
            b.u8(n as u8);
            for &mv in chunk {
                b.f16(mv as f32 / 1000.0, 1e3);
            }
            push(b.frame(PacketId::BmsVCell, id));
        }

        // BAL: [count, 56-bit balancing mask, big-endian].
        let mut b = Buf::new();
        b.u8(n as u8);
        let mask = if state.balancing_cells != 0 {
            state.balancing_cells
        } else if state.balancing {
            // Balancing, but the BMS doesn't say which cell: flag the highest.
            cells
                .iter()
                .enumerate()
                .max_by_key(|(_, mv)| **mv)
                .map_or(0, |(i, _)| 1u64 << i)
        } else {
            0
        };
        for byte in &mask.to_be_bytes()[1..] {
            b.u8(*byte);
        }
        push(b.frame(PacketId::BmsBal, id));

        // TEMPS: [offset, count, up to 3 x °C * 100].
        let temps = &state.temperatures;
        for (i, chunk) in temps.chunks(3).enumerate() {
            let mut b = Buf::new();
            b.u8((i * 3) as u8);
            b.u8(temps.len() as u8);
            for t in chunk {
                b.i16(sat_i16(t.0 as f32 * 10.0));
            }
            push(b.frame(PacketId::BmsTemps, id));
        }

        // SOC_SOH_TEMP_STAT: the frame the controller limits current on.
        if let (Some(vmin), Some(vmax)) = (state.min_cell_mv(), state.max_cell_mv()) {
            let t_max = state.max_temperature().map_or(0, |t| {
                (t.0 / 10).clamp(i8::MIN as i16, i8::MAX as i16) as i8
            });
            let charge_allowed = state.charge_fet_on && !charge_fault(state);
            let stat = state.is_charging() as u8
                | (state.balancing as u8) << 1
                | (charge_allowed as u8) << 2
                // vesc_bms_fw: "charge OK"; VESC firmware reads bits 4..8 as
                // the data version (0) and ignores bit 3.
                | (charge_allowed as u8) << 3;
            let mut b = Buf::new();
            b.f16(vmin as f32 / 1000.0, 1e3);
            b.f16(vmax as f32 / 1000.0, 1e3);
            b.u8(percent_to_255(state.soc_percent));
            b.u8(percent_to_255(state.soh()));
            b.u8(t_max as u8);
            b.u8(stat);
            push(b.frame(PacketId::BmsSocSohTempStat, id));
        }

        let mut b = Buf::new();
        b.f32_auto(counters.ah_chg_total);
        b.f32_auto(counters.wh_chg_total);
        push(b.frame(PacketId::BmsAhWhChgTotal, id));

        let mut b = Buf::new();
        b.f32_auto(counters.ah_dis_total);
        b.f32_auto(counters.wh_dis_total);
        push(b.frame(PacketId::BmsAhWhDisTotal, id));

        out
    }

    /// The reply to a received frame, if it needs one: a ping addressed to
    /// us gets a pong saying we are a VESC BMS.
    pub fn reply(&self, rx: &Frame) -> Option<Frame> {
        if rx.packet() == PacketId::Ping as u8 && rx.node() == self.node_id {
            let sender = *rx.data().first()?;
            return Some(Frame::new(
                PacketId::Pong.can_id(sender),
                &[self.node_id, HW_TYPE_VESC_BMS],
            ));
        }
        None
    }
}

fn charge_fault(s: &BatteryState) -> bool {
    let f = &s.faults;
    f.cell_overvoltage
        || f.pack_overvoltage
        || f.charge_overtemp
        || f.charge_undertemp
        || f.charge_overcurrent
        || f.short_circuit
        || f.frontend_error
}

fn percent_to_255(p: u8) -> u8 {
    (p.min(100) as u16 * 255 / 100) as u8
}

/// Node IDs taken by other devices, learnt from traffic on the bus, so the
/// emulated BMS can pick a free one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SeenNodes([u32; 8]);

impl SeenNodes {
    pub fn record(&mut self, frame: &Frame) {
        let n = frame.node();
        if let Some(word) = self.0.get_mut(n as usize / 32) {
            *word |= 1 << (n % 32);
        }
    }

    pub fn contains(&self, node: u8) -> bool {
        (self.0.get(node as usize / 32)).is_some_and(|word| word & (1 << (node % 32)) != 0)
    }

    /// `preferred` if nobody uses it, else the next free ID (wrapping, never
    /// 255, which is VESC's broadcast ID).
    pub fn free_id(&self, preferred: u8) -> u8 {
        (0..255u16)
            .map(|i| ((preferred as u16 + i) % 255) as u8)
            .find(|&id| !self.contains(id))
            .unwrap_or(preferred)
    }
}

/// CAN bitrates a VESC can be set to (kbit/s).
pub const BITRATES_KBPS: [u16; 4] = [125, 250, 500, 1000];

/// User settings of the VESC BMS emulation, kept in flash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Settings {
    /// Send telemetry at all.
    pub enabled: bool,
    /// Our node ID; must differ from every VESC on the bus.
    pub node_id: u8,
    /// Bus bitrate in kbit/s, one of [`BITRATES_KBPS`].
    pub kbps: u16,
    /// Telemetry rounds per second, 1..=50.
    pub rate_hz: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            node_id: DEFAULT_NODE_ID,
            kbps: (DEFAULT_BITRATE / 1000) as u16,
            rate_hz: DEFAULT_RATE_HZ,
        }
    }
}

impl Settings {
    pub const MAX_RATE_HZ: u8 = 50;
    /// Size of the flash record.
    pub const LEN: usize = 8;
    const MAGIC: [u8; 2] = *b"VC";

    /// True if every field is in range.
    pub fn is_valid(&self) -> bool {
        self.node_id < 255
            && BITRATES_KBPS.contains(&self.kbps)
            && (1..=Self::MAX_RATE_HZ).contains(&self.rate_hz)
    }

    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let k = self.kbps.to_le_bytes();
        let mut b = [
            Self::MAGIC[0],
            Self::MAGIC[1],
            self.enabled as u8,
            self.node_id,
            k[0],
            k[1],
            self.rate_hz,
            0,
        ];
        b[7] = checksum(&b[..7]);
        b
    }

    /// Reads a record written by [`Self::to_bytes`]; `None` for erased flash
    /// or anything invalid.
    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        let b: &[u8; Self::LEN] = b.first_chunk()?;
        if b[..2] != Self::MAGIC || b[7] != checksum(&b[..7]) {
            return None;
        }
        let s = Self {
            enabled: b[2] != 0,
            node_id: b[3],
            kbps: u16::from_le_bytes([b[4], b[5]]),
            rate_hz: b[6],
        };
        s.is_valid().then_some(s)
    }
}

fn checksum(b: &[u8]) -> u8 {
    b.iter().fold(0x5Au8, |a, &x| a.rotate_left(1) ^ x)
}
