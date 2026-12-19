//! Codec for the Daly smart BMS Bluetooth protocol.
//!
//! Daly's BLE module (service `0xFFF0`, notify `0xFFF1`, write `0xFFF2`)
//! speaks a Modbus style protocol. A read request is a plain Modbus RTU
//! "read holding registers" frame:
//!
//! ```text
//! <addr> 03 <start: u16 BE> <count: u16 BE> <CRC-16/MODBUS, LE>
//! ```
//!
//! and the answer carries the registers, big-endian:
//!
//! ```text
//! <addr'> 03 <byte count> <registers ..> <CRC-16/MODBUS, LE>
//! ```
//!
//! Two variants exist, told apart by the address byte:
//!
//! | Variant | Request | Answer | Live data |
//! |---|---|---|---|
//! | [`Variant::D2`] | `D2` | `D2` | 62 registers from `0x0000`: up to 32 cells, then pack data |
//! | [`Variant::P81`] | `81` | `51` | 64 registers from `0x0000` (up to 48 cells, pack data), then 62 from `0x0041` (capacity, FETs, alarms) |
//!
//! The BMS answers only the variant it speaks, so the firmware tries `D2`
//! first and `0x81` when that goes unanswered. Reading needs no password.
//!
//! Older Daly boards (before the "smart BMS" app) speak a different `A5`
//! frame protocol over UART; see [`a5`].
//!
//! References: syssi/esphome-daly-bms (register map) and patman15/aiobmsble,
//! whose captured frames are used as test fixtures.
#![no_std]

pub mod a5;

use bms_core::{BatteryState, DeciCelsius, Faults, MAX_CELLS, MAX_TEMPS};
use heapless::Vec;

/// GATT service of the Daly BLE module.
pub const SERVICE_UUID: u16 = 0xFFF0;
/// Characteristic that sends notifications.
pub const NOTIFY_UUID: u16 = 0xFFF1;
/// Characteristic that takes requests.
pub const WRITE_UUID: u16 = 0xFFF2;
/// Bluetooth SIG company IDs seen in Daly advertisements (from aiobmsble).
/// They belong to other companies too, so they are only a hint.
pub const MANUFACTURER_IDS: [u16; 6] = [0x0102, 0x0104, 0x0107, 0x0302, 0x0303, 0x0402];
/// Daly modules put their own marker (`DL`, or `JHB` on some OEM modules)
/// into the manufacturer data after the MAC address.
pub const MANUFACTURER_MARKERS: [&[u8]; 2] = [b"DL", b"JHB"];
/// Name prefix of Daly modules that keep the factory name.
pub const NAME_PREFIX: &[u8] = b"DL-";

const FN_READ: u8 = 0x03;
const FN_WRITE: u8 = 0x06;
/// Longest frame: header, 255 data bytes, CRC.
pub const MAX_FRAME_LEN: usize = 3 + 255 + 2;

/// Which of the two Daly protocol variants a BMS speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Variant {
    /// Answers with `D2`, up to 32 cells.
    D2,
    /// Requests start with `81`, answers with `51`, up to 48 cells.
    P81,
}

impl Variant {
    /// Address byte of requests.
    pub const fn request_addr(self) -> u8 {
        match self {
            Self::D2 => 0xD2,
            Self::P81 => 0x81,
        }
    }

    /// Address byte of answers.
    pub const fn response_addr(self) -> u8 {
        match self {
            Self::D2 => 0xD2,
            Self::P81 => 0x51,
        }
    }
}

/// A block of registers to read: start address and count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Block {
    pub start: u16,
    pub count: u16,
}

/// D2: cells, temperatures and pack data.
pub const D2_STATUS: Block = Block {
    start: 0x0000,
    count: 62,
};
/// D2: rated capacity (one register, 0.1 Ah).
pub const D2_RATED_CAPACITY: Block = Block {
    start: 0x0080,
    count: 1,
};
/// 0x81: cells, temperatures, voltage, current, SoC.
pub const P81_CELLS: Block = Block {
    start: 0x0000,
    count: 64,
};
/// 0x81: remaining capacity, cycles, FETs, alarms.
pub const P81_STATUS: Block = Block {
    start: 0x0041,
    count: 62,
};
/// 0x81: rated capacity (two registers, 0.001 Ah, high word first).
pub const P81_RATED_CAPACITY: Block = Block {
    start: 0x0109,
    count: 2,
};

/// CRC-16/MODBUS.
pub const fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    let mut i = 0;
    while i < data.len() {
        crc ^= data[i] as u16;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xA001
            } else {
                crc >> 1
            };
            bit += 1;
        }
        i += 1;
    }
    crc
}

/// One of the two FET switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Switch {
    Charge,
    Discharge,
}

impl Switch {
    /// The register that turns it on (`1`) or off (`0`), per variant
    /// (register map of syssi/esphome-daly-bms).
    pub const fn register(self, variant: Variant) -> u16 {
        match (variant, self) {
            (Variant::D2, Self::Charge) => 0x00A5,
            (Variant::D2, Self::Discharge) => 0x00A6,
            (Variant::P81, Self::Charge) => 0x0121,
            (Variant::P81, Self::Discharge) => 0x0122,
        }
    }
}

/// Builds the Modbus "write single register" request that turns `switch`
/// on or off. The BMS echoes it; [`Assembler`] drops the echo.
pub const fn switch_request(variant: Variant, switch: Switch, on: bool) -> [u8; 8] {
    let r = switch.register(variant).to_be_bytes();
    let mut f = [
        variant.request_addr(),
        FN_WRITE,
        r[0],
        r[1],
        0,
        on as u8,
        0,
        0,
    ];
    let crc = crc16(f.split_at(6).0).to_le_bytes();
    f[6] = crc[0];
    f[7] = crc[1];
    f
}

/// Builds a read request for `block`.
pub const fn read_request(variant: Variant, block: Block) -> [u8; 8] {
    let s = block.start.to_be_bytes();
    let c = block.count.to_be_bytes();
    let mut f = [
        variant.request_addr(),
        FN_READ,
        s[0],
        s[1],
        c[0],
        c[1],
        0,
        0,
    ];
    let crc = crc16(f.split_at(6).0).to_le_bytes();
    f[6] = crc[0];
    f[7] = crc[1];
    f
}

/// Collects notifications into answer frames.
///
/// The module may send a frame in one notification or split it, depending on
/// the negotiated MTU, so bytes are gathered until the length in the header
/// is reached. Frames with a bad CRC, or from the other variant, are dropped.
#[derive(Debug)]
pub struct Assembler {
    buf: [u8; MAX_FRAME_LEN],
    len: usize,
}

impl Default for Assembler {
    fn default() -> Self {
        Self::new()
    }
}

impl Assembler {
    pub const fn new() -> Self {
        Self {
            buf: [0; MAX_FRAME_LEN],
            len: 0,
        }
    }

    pub fn reset(&mut self) {
        self.len = 0;
    }

    /// Feeds one notification. `on_frame` gets the register bytes (without
    /// header and CRC) of every complete, valid answer.
    pub fn push(&mut self, variant: Variant, data: &[u8], mut on_frame: impl FnMut(&[u8])) {
        let head = [variant.response_addr(), FN_READ];
        // A notification that starts with the header starts a new frame.
        if data.starts_with(&head) {
            self.len = 0;
        }
        if self.len == 0 && !data.starts_with(&head) {
            return;
        }
        for &b in data {
            let Some(slot) = self.buf.get_mut(self.len) else {
                self.len = 0;
                return;
            };
            *slot = b;
            self.len += 1;
            if self.len < 3 {
                continue;
            }
            let want = 3 + self.buf[2] as usize + 2;
            if self.len == want {
                let (body, crc) = self.buf[..want].split_at(want - 2);
                if crc16(body).to_le_bytes() == [crc[0], crc[1]] {
                    on_frame(&body[3..]);
                }
                // Anything after a frame in the same notification is noise.
                self.len = 0;
                return;
            }
        }
    }
}

/// Register `reg` of a block that starts at `start`.
fn reg(data: &[u8], start: u16, reg: u16) -> Option<u16> {
    let i = (reg.checked_sub(start)? as usize).checked_mul(2)?;
    Some(u16::from_be_bytes([*data.get(i)?, *data.get(i + 1)?]))
}

/// Daly temperatures are °C + 40; 0 and 255 mean "no sensor".
fn temperature(raw: u16) -> Option<DeciCelsius> {
    if raw == 0 || raw == 0xFF || raw > 0xFF {
        return None;
    }
    Some(DeciCelsius((raw as i16 - 40) * 10))
}

/// Current register: 0.1 A with an offset of 30000, positive while charging.
fn current_ma(raw: u16) -> i32 {
    (raw as i32 - 30_000) * 100
}

/// Live data from one poll.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Status {
    pub voltage_mv: u32,
    pub current_ma: i32,
    /// State of charge in tenths of a percent.
    pub soc_permille: u16,
    pub remaining_mah: u32,
    pub cycles: u16,
    pub cell_mv: Vec<u16, MAX_CELLS>,
    pub temperatures: Vec<DeciCelsius, MAX_TEMPS>,
    pub charge_fet_on: bool,
    pub discharge_fet_on: bool,
    pub balancing: bool,
    /// Alarm bits in the D2 layout (see [`Status::faults`]).
    pub alarms: u64,
}

/// Why a status could not be decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Error {
    /// The answer is shorter than the block that was asked for.
    TooShort,
    /// More cells than [`MAX_CELLS`]: reporting only some of them would hide
    /// the lowest or highest cell, so the data is refused instead.
    TooManyCells(u16),
    /// No cells, or a cell count the protocol can't hold.
    BadCellCount(u16),
}

fn cells_and_temps(
    data: &[u8],
    cells: u16,
    max_cells: u16,
    temps: u16,
    temp_reg: u16,
    st: &mut Status,
) -> Result<(), Error> {
    if cells == 0 || cells > max_cells {
        return Err(Error::BadCellCount(cells));
    }
    if cells as usize > MAX_CELLS {
        return Err(Error::TooManyCells(cells));
    }
    for i in 0..cells {
        let mv = reg(data, 0, i).ok_or(Error::TooShort)?;
        st.cell_mv
            .push(mv)
            .map_err(|_| Error::TooManyCells(cells))?;
    }
    for i in 0..temps.min(MAX_TEMPS as u16) {
        let raw = reg(data, 0, temp_reg + i).ok_or(Error::TooShort)?;
        if let Some(t) = temperature(raw) {
            let _ = st.temperatures.push(t);
        }
    }
    Ok(())
}

impl Status {
    /// Decodes the registers of [`D2_STATUS`].
    pub fn parse_d2(data: &[u8]) -> Result<Self, Error> {
        if data.len() < D2_STATUS.count as usize * 2 {
            return Err(Error::TooShort);
        }
        let r = |n| reg(data, 0, n).ok_or(Error::TooShort);
        let mut st = Self {
            voltage_mv: r(40)? as u32 * 100,
            current_ma: current_ma(r(41)?),
            soc_permille: r(42)?.min(1000),
            remaining_mah: r(48)? as u32 * 100,
            cycles: r(51)?,
            balancing: r(52)? != 0,
            charge_fet_on: r(53)? == 1,
            discharge_fet_on: r(54)? == 1,
            alarms: (r(58)? as u64) << 48
                | (r(59)? as u64) << 32
                | (r(60)? as u64) << 16
                | r(61)? as u64,
            ..Default::default()
        };
        cells_and_temps(data, r(49)?, 32, r(50)?, 32, &mut st)?;
        Ok(st)
    }

    /// Decodes the registers of [`P81_CELLS`] and [`P81_STATUS`].
    pub fn parse_p81(cells: &[u8], status: &[u8]) -> Result<Self, Error> {
        if cells.len() < P81_CELLS.count as usize * 2
            || status.len() < P81_STATUS.count as usize * 2
        {
            return Err(Error::TooShort);
        }
        let c = |n| reg(cells, P81_CELLS.start, n).ok_or(Error::TooShort);
        let s = |n| reg(status, P81_STATUS.start, n).ok_or(Error::TooShort);
        // The fault registers hold the D2 alarm bits with the bytes swapped.
        let mut alarms = 0u64;
        for n in 0x66..=0x69 {
            alarms = (alarms << 16) | s(n)?.swap_bytes() as u64;
        }
        let mut st = Self {
            voltage_mv: c(0x38)? as u32 * 100,
            current_ma: current_ma(c(0x39)?),
            soc_permille: c(0x3A)?.min(1000),
            remaining_mah: s(0x4B)? as u32 * 100,
            cycles: s(0x4C)?,
            balancing: s(0x4D)? != 0,
            charge_fet_on: s(0x52)? == 1,
            discharge_fet_on: s(0x53)? == 1,
            alarms,
            ..Default::default()
        };
        cells_and_temps(cells, c(0x3C)?, 48, c(0x3D)?, 0x30, &mut st)?;
        Ok(st)
    }

    /// Protections that are active. Only the "critical" alarm bits count:
    /// those are the ones where the BMS acts, the "warning" bits are early notices.
    pub fn faults(&self) -> Faults {
        let bit = |n: u32| self.alarms & (1 << n) != 0;
        Faults {
            cell_overvoltage: bit(49),
            cell_undervoltage: bit(51),
            pack_overvoltage: bit(53),
            pack_undervoltage: bit(55),
            charge_overtemp: bit(57),
            charge_undertemp: bit(59),
            discharge_overtemp: bit(61),
            discharge_undertemp: bit(63),
            charge_overcurrent: bit(33),
            discharge_overcurrent: bit(35),
            short_circuit: false,
            // AFE acquisition chip failure.
            frontend_error: bit(24),
            // Charge or discharge MOS stuck closed ("adhesion").
            fet_locked: bit(20) || bit(21),
        }
    }

    /// Fills `state`. `rated_mah` is the capacity set in the BMS, if it
    /// could be read; without it, full capacity follows from remaining
    /// capacity and SoC, both reported by the BMS.
    pub fn apply(&self, rated_mah: Option<u32>, state: &mut BatteryState) {
        let full = match rated_mah.filter(|&m| m > 0) {
            Some(m) => m,
            None if self.soc_permille > 0 => (self.remaining_mah as u64 * 1000
                / self.soc_permille as u64)
                .try_into()
                .unwrap_or(u32::MAX),
            None => 0,
        };
        state.voltage_mv = self.voltage_mv;
        state.current_ma = self.current_ma;
        state.remaining_mah = self.remaining_mah;
        state.full_charge_mah = full;
        state.design_mah = rated_mah.unwrap_or(full);
        // Round to the nearest percent.
        state.soc_percent = ((self.soc_permille + 5) / 10).min(100) as u8;
        state.cycle_count = self.cycles;
        state.charge_fet_on = self.charge_fet_on;
        state.discharge_fet_on = self.discharge_fet_on;
        state.faults = self.faults();
        state.cell_mv.clone_from(&self.cell_mv);
        state.temperatures.clone_from(&self.temperatures);
        state.balancing = self.balancing;
        state.balancing_cells = 0;
        state.soh_percent = None;
    }
}

/// Decodes the registers of [`D2_RATED_CAPACITY`] into mAh.
pub fn parse_rated_d2(data: &[u8]) -> Option<u32> {
    let v = reg(data, 0, 0)? as u32 * 100;
    (v > 0).then_some(v)
}

/// Decodes the registers of [`P81_RATED_CAPACITY`] into mAh.
pub fn parse_rated_p81(data: &[u8]) -> Option<u32> {
    let v = (reg(data, 0, 0)? as u32) << 16 | reg(data, 0, 1)? as u32;
    (v > 0).then_some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_check_value() {
        assert_eq!(crc16(b"123456789"), 0x4B37);
    }

    #[test]
    fn requests_match_known_bytes() {
        // From aiobmsble's Daly test suite.
        assert_eq!(
            read_request(Variant::D2, D2_STATUS),
            [0xD2, 0x03, 0x00, 0x00, 0x00, 0x3E, 0xD7, 0xB9]
        );
        assert_eq!(
            read_request(Variant::P81, P81_CELLS),
            [0x81, 0x03, 0x00, 0x00, 0x00, 0x40, 0x5B, 0xFA]
        );
        assert_eq!(
            read_request(Variant::P81, P81_STATUS),
            [0x81, 0x03, 0x00, 0x41, 0x00, 0x3E, 0x8B, 0xCE]
        );
    }

    #[test]
    fn switch_writes() {
        // CRC worked out separately (CRC-16/MODBUS, low byte first).
        assert_eq!(
            switch_request(Variant::D2, Switch::Charge, true),
            [0xD2, 0x06, 0x00, 0xA5, 0x00, 0x01, 0x4B, 0x8A]
        );
        assert_eq!(
            switch_request(Variant::P81, Switch::Discharge, false),
            [0x81, 0x06, 0x01, 0x22, 0x00, 0x00, 0x37, 0xFC]
        );
        // The echo of a write is not an answer to a read.
        let mut asm = Assembler::new();
        let mut frames = 0;
        let echo = switch_request(Variant::D2, Switch::Discharge, true);
        asm.push(Variant::D2, &echo, |_| frames += 1);
        assert_eq!(frames, 0);
    }

    #[test]
    fn temperature_offsets() {
        assert_eq!(temperature(60), Some(DeciCelsius(200)));
        assert_eq!(temperature(10), Some(DeciCelsius(-300)));
        assert_eq!(temperature(0), None);
        assert_eq!(temperature(0xFF), None);
        assert_eq!(temperature(0xFFFF), None);
    }

    #[test]
    fn faults_use_critical_bits() {
        let st = Status {
            alarms: 1 << 48 | 1 << 51 | 1 << 35,
            ..Default::default()
        };
        let f = st.faults();
        assert!(!f.cell_overvoltage, "warning only");
        assert!(f.cell_undervoltage);
        assert!(f.discharge_overcurrent);
        assert!(!f.charge_overcurrent);
    }

    #[test]
    fn rated_capacity() {
        assert_eq!(parse_rated_d2(&[0x04, 0x1A]), Some(105_000));
        assert_eq!(parse_rated_d2(&[0, 0]), None);
        assert_eq!(parse_rated_d2(&[0x04]), None);
        assert_eq!(parse_rated_p81(&[0x00, 0x01, 0x86, 0xA0]), Some(100_000));
    }
}
