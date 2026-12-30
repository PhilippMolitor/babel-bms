//! Presents any BMS as a DroneCAN smart battery to an autopilot.
//!
//! ArduPilot (`BATT_MONITOR` = 8) and PX4 read these messages. The wire
//! format follows the DroneCAN specification
//! (<https://dronecan.github.io/Specification/4.1_CAN_bus_transport_layer/>)
//! and the definitions in <https://github.com/dronecan/DSDL>:
//!
//! - `uavcan.protocol.NodeStatus`, once a second, as every node must send,
//! - `uavcan.equipment.power.BatteryInfo`: charge, voltage, current,
//!   temperature,
//! - `ardupilot.equipment.power.BatteryInfoAux`: the cells,
//! - the answer to `uavcan.protocol.GetNodeInfo`, which autopilots and
//!   configuration tools ask every node.
//!
//! The node ID comes from the autopilot (`allocation`), or is a fixed one from
//! the settings.
//!
//! While the BMS data is stale, only the node status goes out, with a
//! warning in it: the autopilot sees the battery fail instead of old values.
#![no_std]

use bms_core::BatteryState;
use can_bus::{Frame, Id};
use heapless::Vec;

mod allocation;

use allocation::{Allocation, UNIQUE_ID_LEN};

/// Most frames in one round: 32 cells take 12, the battery 5, the status 1.
pub const MAX_FRAMES: usize = 18;

/// A node name is a reversed domain, in lowercase.
const NODE_NAME: &[u8] = b"dev.molitor.babel-bms";
const MODEL_NAME: &[u8] = b"BabelBMS";

/// A data type: its ID, and the signature that goes into the checksum of a
/// transfer, worked out from its definition by pydronecan.
struct DataType {
    id: u16,
    signature: u64,
}

const NODE_STATUS: DataType = DataType {
    id: 341,
    signature: 0x0F08_68D0_C1A7_C6F1,
};
const GET_NODE_INFO: DataType = DataType {
    id: 1,
    signature: 0xEE46_8A81_21C4_6A9E,
};
const BATTERY_INFO: DataType = DataType {
    id: 1092,
    signature: 0x249C_2654_8A71_1966,
};
const BATTERY_INFO_AUX: DataType = DataType {
    id: 20004,
    signature: 0x7D7F_49FC_7548_4882,
};

/// `CANARD_TRANSFER_PRIORITY_LOW`, what ArduPilot's own battery nodes use.
const PRIORITY: u32 = 24;
const SERVICE: u32 = 1 << 7;
const REQUEST: u32 = 1 << 15;

// Bits of `BatteryInfo.status_flags`.
const IN_USE: u16 = 1;
const CHARGING: u16 = 2;
const TEMP_HOT: u16 = 8;
const TEMP_COLD: u16 = 16;
const OVERLOAD: u16 = 32;
const BMS_ERROR: u16 = 256;

/// "Unknown" for the 7-bit percentages.
const PERCENT_UNKNOWN: u8 = 127;
/// How far off a charge may be, in percent. The definition asks for a guess
/// when it isn't known.
const CHARGE_ERROR: u8 = 5;

/// The largest payload: `BatteryInfoAux` with every cell.
const MAX_PAYLOAD: usize = 82;

/// Packs fields the way DSDL does: a number goes out low byte first, each
/// byte from its highest bit, with no padding between fields.
#[derive(Default)]
struct Payload {
    bytes: Vec<u8, MAX_PAYLOAD>,
    /// Bits used in the last byte; 0 when it is full.
    used: u8,
}

impl Payload {
    /// Appends the low `bits` (1 to 8) of `value`.
    fn bits(&mut self, value: u8, bits: u8) {
        for i in (0..bits).rev() {
            if self.used == 0 {
                let _ = self.bytes.push(0);
            }
            if let Some(last) = self.bytes.last_mut() {
                *last |= (value >> i & 1) << (7 - self.used);
            }
            self.used = (self.used + 1) % 8;
        }
    }

    fn bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.bits(b, 8);
        }
    }

    fn u16(&mut self, v: u16) {
        self.bytes(&v.to_le_bytes());
    }

    fn u32(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }

    /// A `float16`, `None` as NaN: "unknown".
    fn f16(&mut self, v: Option<f32>) {
        self.u16(float16(v.unwrap_or(f32::NAN)));
    }
}

/// `v` as an IEEE 754 half, rounded to the nearest (ties to even). What a
/// half can't hold becomes NaN, "unknown", rather than infinity.
fn float16(v: f32) -> u16 {
    const NAN: u16 = 0x7FFF;
    let bits = v.to_bits();
    let sign = (bits >> 16) as u16 & 0x8000;
    let magnitude = bits & 0x7FFF_FFFF;
    // 65520 is where rounding would reach infinity.
    if magnitude >= 65520f32.to_bits() {
        return NAN;
    }
    // Below 2^-14 the half is a multiple of 2^-24.
    let (value, shift) = if magnitude < 0x3880_0000 {
        let exponent = magnitude >> 23;
        if exponent < 102 {
            return sign;
        }
        (magnitude & 0x7F_FFFF | 0x80_0000, 126 - exponent)
    } else {
        // The exponent's bias goes from 127 to 15.
        (magnitude - (112 << 23), 13)
    };
    let half = 1u32 << (shift - 1);
    let rest = value & ((1 << shift) - 1);
    let mut out = value >> shift;
    if rest > half || rest == half && out & 1 == 1 {
        out += 1;
    }
    sign | out as u16
}

/// CRC-16/CCITT-FALSE, continued from `crc`.
fn crc16(crc: u16, bytes: &[u8]) -> u16 {
    bytes.iter().fold(crc, |crc, &b| {
        (0..8).fold(crc ^ (b as u16) << 8, |crc, _| {
            if crc & 0x8000 != 0 {
                crc << 1 ^ 0x1021
            } else {
                crc << 1
            }
        })
    })
}

/// Splits a transfer into frames: each ends in a tail byte, and one that
/// needs several starts with a checksum.
fn transfer<const N: usize>(
    out: &mut Vec<Frame, N>,
    id: u32,
    data_type: &DataType,
    transfer_id: u8,
    payload: &[u8],
) {
    const DATA: usize = 7;
    let mut bytes: Vec<u8, { MAX_PAYLOAD + 2 }> = Vec::new();
    if payload.len() > DATA {
        let crc = crc16(0xFFFF, &data_type.signature.to_le_bytes());
        let _ = bytes.extend_from_slice(&crc16(crc, payload).to_le_bytes());
    }
    let _ = bytes.extend_from_slice(payload);
    let count = bytes.len().div_ceil(DATA);
    for (i, chunk) in bytes.chunks(DATA).enumerate() {
        let start = (i == 0) as u8;
        let end = (i + 1 == count) as u8;
        let toggle = (i % 2) as u8;
        let mut data: Vec<u8, 8> = Vec::new();
        let _ = data.extend_from_slice(chunk);
        let _ = data.push(start << 7 | end << 6 | toggle << 5 | transfer_id & 0x1F);
        let _ = out.push(Frame::extended(id, &data));
    }
}

/// The node that sent a frame. `None` for an anonymous one, or one that
/// isn't DroneCAN's.
pub fn source(frame: &Frame) -> Option<u8> {
    match frame.id {
        Id::Extended(id) => Some(id as u8 & 0x7F).filter(|&node| node != 0),
        Id::Standard(_) => None,
    }
}

/// The node that sent this frame, if it is its status: every DroneCAN
/// device sends one each second.
pub fn device(frame: &Frame) -> Option<u8> {
    match frame.id {
        Id::Extended(id) if id & SERVICE == 0 && (id >> 8) as u16 == NODE_STATUS.id => {
            source(frame)
        }
        _ => None,
    }
}

/// How the battery shows up on the bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// `None`: ask the autopilot for one.
    pub node_id: Option<u8>,
    /// Tells the batteries of one vehicle apart.
    pub battery: u8,
    /// How often the battery's values go out in a second.
    pub rate_hz: u8,
}

/// What a frame from the bus leads to.
#[derive(Debug, Clone, Default)]
pub struct Received {
    pub reply: Vec<Frame, MAX_FRAMES>,
    /// Another node uses our ID, and it is a fixed one.
    pub conflict: bool,
}

/// The emulated battery on the bus.
#[derive(Debug, Clone)]
pub struct Node {
    config: Config,
    /// `None` until the autopilot gave one.
    node_id: Option<u8>,
    allocation: Allocation,
    unique_id: [u8; UNIQUE_ID_LEN],
    /// When the next round is due.
    due_ms: u64,
    /// Rounds left until the status goes out again.
    until_status: u8,
    /// Count the transfers of the status and of the battery; a receiver
    /// sees by them that a transfer is new.
    status_transfer: u8,
    battery_transfer: u8,
    warning: bool,
}

impl Node {
    /// `mac` is what the autopilot knows this board by, `seed` a random
    /// number.
    pub fn new(config: Config, mac: [u8; 6], seed: u32, now_ms: u64) -> Self {
        let mut unique_id = [0; UNIQUE_ID_LEN];
        for (dst, src) in unique_id.iter_mut().zip(mac) {
            *dst = src;
        }
        Self {
            config,
            node_id: config.node_id,
            allocation: Allocation::new(unique_id, seed, now_ms),
            unique_id,
            due_ms: now_ms,
            until_status: 0,
            status_transfer: 0,
            battery_transfer: 0,
            // Until the first reading.
            warning: true,
        }
    }

    /// The node ID in use, once there is one.
    pub fn node_id(&self) -> Option<u8> {
        self.node_id
    }

    /// When [`Self::poll`] has something to send next. Receiving a frame can
    /// change it.
    pub fn due_ms(&self) -> u64 {
        match self.node_id {
            Some(_) => self.due_ms,
            None => self.allocation.due_ms(),
        }
    }

    /// What to send now, `now_ms` after the board started: a request for a
    /// node ID, or with one the node's status each second and, while there
    /// is a fresh `state`, the battery.
    pub fn poll(&mut self, state: Option<&BatteryState>, now_ms: u64) -> Vec<Frame, MAX_FRAMES> {
        let Some(node_id) = self.node_id else {
            return self.allocation.poll(now_ms).into_iter().collect();
        };
        let mut out = Vec::new();
        if now_ms < self.due_ms {
            return out;
        }
        let rate = self.config.rate_hz.max(1);
        let period = 1000 / u64::from(rate);
        // After a pause, go on from now instead of catching up.
        self.due_ms = (self.due_ms.saturating_add(period)).max(now_ms);
        self.warning = state.is_none_or(|s| s.faults.any());
        // A node may stay silent for a second at most, so this counts rounds
        // and doesn't wait for a time that may fall between two.
        if self.until_status == 0 {
            self.until_status = rate;
            let id = self.status_transfer;
            broadcast(&mut out, node_id, &NODE_STATUS, id, &self.status(now_ms));
            self.status_transfer = (id + 1) % 32;
        }
        self.until_status -= 1;
        if let Some(state) = state {
            let (id, battery) = (self.battery_transfer, self.config.battery);
            // The definition wants the cells before the battery.
            if !state.cell_mv.is_empty() {
                let aux = battery_info_aux(state, battery);
                broadcast(&mut out, node_id, &BATTERY_INFO_AUX, id, &aux);
            }
            let info = battery_info(state, battery);
            broadcast(&mut out, node_id, &BATTERY_INFO, id, &info);
            self.battery_transfer = (id + 1) % 32;
        }
        out
    }

    /// Takes a frame from the bus.
    pub fn receive(&mut self, rx: &Frame, now_ms: u64) -> Received {
        let mut received = Received::default();
        let Some(node_id) = self.node_id else {
            self.node_id = self.allocation.receive(rx, now_ms);
            self.due_ms = now_ms;
            self.until_status = 0;
            return received;
        };
        if source(rx) == Some(node_id) {
            if self.config.node_id.is_some() {
                received.conflict = true;
            } else {
                // Taken after all: ask for another one.
                self.node_id = None;
                self.allocation.start_over(now_ms);
            }
            return received;
        }
        received.reply = self.info(node_id, rx, now_ms);
        received
    }

    /// The answer to a request for who this node is; empty for other frames.
    fn info(&self, node_id: u8, rx: &Frame, now_ms: u64) -> Vec<Frame, MAX_FRAMES> {
        let mut out = Vec::new();
        let (Id::Extended(id), Some(from), Some(&tail)) = (rx.id, source(rx), rx.data().last())
        else {
            return out;
        };
        let asked = SERVICE | REQUEST | (GET_NODE_INFO.id as u32) << 16 | (node_id as u32) << 8;
        // The request has no payload: one frame of one byte.
        if id & 0x00FF_FF80 != asked || rx.data().len() != 1 || tail & 0xE0 != 0xC0 {
            return out;
        }
        let mut p = self.status(now_ms);
        // Software version, flags, commit and checksum: zero is "unknown".
        p.bytes(&[0; 15]);
        // Hardware version, also unknown.
        p.bytes(&[0; 2]);
        p.bytes(&self.unique_id);
        // No certificate.
        p.bytes(&[0]);
        p.bytes(NODE_NAME);
        // The asker's priority and transfer ID come back.
        let id = id & 0x1F00_0000
            | (GET_NODE_INFO.id as u32) << 16
            | (from as u32) << 8
            | SERVICE
            | node_id as u32;
        transfer(&mut out, id, &GET_NODE_INFO, tail, &p.bytes);
        out
    }

    /// `NodeStatus`: health OK or WARNING, mode OPERATIONAL.
    fn status(&self, now_ms: u64) -> Payload {
        let mut p = Payload::default();
        p.u32((now_ms / 1000) as u32);
        p.bits(self.warning as u8, 2);
        p.bits(0, 6);
        p.u16(0);
        p
    }
}

fn broadcast(
    out: &mut Vec<Frame, MAX_FRAMES>,
    node_id: u8,
    data_type: &DataType,
    transfer_id: u8,
    p: &Payload,
) {
    let id = PRIORITY << 24 | (data_type.id as u32) << 8 | node_id as u32;
    transfer(out, id, data_type, transfer_id, &p.bytes);
}

/// Pack volts, for what the definitions want in watt hours.
fn volts(state: &BatteryState) -> f32 {
    state.voltage_mv as f32 / 1000.0
}

fn battery_info(state: &BatteryState, battery: u8) -> Payload {
    let f = &state.faults;
    // No capacity, no energy: a BMS that hasn't reported it says 0.
    let wh = |mah: u32| (state.full_charge_mah > 0).then(|| mah as f32 / 1000.0 * volts(state));
    let hours_to_full = if state.is_charging() {
        state.time_to_full_s().map(|s| s as f32 / 3600.0)
    } else {
        Some(0.0)
    };
    let flag = |on: bool, bit: u16| if on { bit } else { 0 };
    let flags = flag(state.is_discharging(), IN_USE)
        | flag(state.is_charging(), CHARGING)
        | flag(f.charge_overtemp || f.discharge_overtemp, TEMP_HOT)
        | flag(f.charge_undertemp || f.discharge_undertemp, TEMP_COLD)
        | flag(
            f.charge_overcurrent || f.discharge_overcurrent || f.short_circuit,
            OVERLOAD,
        )
        | flag(f.frontend_error, BMS_ERROR);
    let [flags_low, flags_high] = flags.to_le_bytes();
    let health = if state.soh_percent.is_some() || state.design_mah > 0 {
        state.soh()
    } else {
        PERCENT_UNKNOWN
    };

    let mut p = Payload::default();
    p.f16(state.max_temperature().map(|t| t.0 as f32 / 10.0 + 273.15));
    p.f16(Some(volts(state)));
    // Positive while discharging.
    p.f16(Some(-(state.current_ma as f32) / 1000.0));
    let watts = |mw: i64| -(mw as f32) / 1000.0;
    p.f16(state.averages.power_10s_mw.map(watts));
    p.f16(wh(state.remaining_mah));
    p.f16(wh(state.full_charge_mah));
    p.f16(hours_to_full);
    p.bits(flags_low, 8);
    p.bits(flags_high, 3);
    p.bits(health, 7);
    p.bits(state.soc_percent.min(100), 7);
    p.bits(CHARGE_ERROR, 7);
    p.bits(battery, 8);
    // No instance of the model.
    p.u32(0);
    p.bytes(MODEL_NAME);
    p
}

fn battery_info_aux(state: &BatteryState, battery: u8) -> Payload {
    let mut p = Payload::default();
    // The time isn't known.
    p.bytes(&[0; 7]);
    p.bits(state.cell_mv.len() as u8, 8);
    for &mv in &state.cell_mv {
        p.f16(Some(mv as f32 / 1000.0));
    }
    p.u16(state.cycle_count);
    // Discharges over the rated capacity: none known.
    p.u16(0);
    // The highest current since the last message isn't known.
    p.f16(None);
    // "Can be used for conversion between Wh and Ah", which is what
    // ArduPilot does with it. The energies above come from the voltage right
    // now, so with the same one here it gets the BMS's amp hours back.
    p.f16(Some(volts(state)));
    // Not about to power off.
    p.bits(0, 1);
    p.bits(battery, 8);
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halves() {
        for (v, half) in [
            (0.0, 0x0000),
            (-0.0, 0x8000),
            (1.0, 0x3C00),
            (-2.0, 0xC000),
            (65504.0, 0x7BFF),
            (65519.0, 0x7BFF),
            // The smallest normal and subnormal numbers.
            (6.103_515_6e-5, 0x0400),
            (5.960_464_5e-8, 0x0001),
            (2.0e-8, 0x0000),
            // Ties go to the even neighbour, and a carry into the exponent.
            (2049.0, 0x6800),
            (2051.0, 0x6802),
            (4095.9, 0x6C00),
            // Too large to say.
            (65520.0, 0x7FFF),
            (f32::INFINITY, 0x7FFF),
            (f32::NAN, 0x7FFF),
        ] {
            assert_eq!(float16(v), half, "{v}");
        }
    }

    #[test]
    fn checksum() {
        // The catalogue's check value for CRC-16/CCITT-FALSE.
        assert_eq!(crc16(0xFFFF, b"123456789"), 0x29B1);
    }
}
