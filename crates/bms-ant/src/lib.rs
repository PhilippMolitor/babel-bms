//! Codec for the ANT BMS Bluetooth protocol (boards from 2021 on).
//!
//! ANT BMSes talk over one characteristic, `0xFFE1` in service `0xFFE0`, and
//! advertise as `ANT-BLE…` (sometimes `ANT@BLE…`). Every frame, in both
//! directions, looks like this:
//!
//! ```text
//! 7E A1 <function> <address: u16 LE> <length> <data ..> <CRC-16/MODBUS LE> AA 55
//! ```
//!
//! The CRC covers everything from `A1` to the end of the data. A request
//! carries no data; its length byte is the number of bytes it asks for.
//! Answers set bit 4 of the function (`0x01` → `0x11`). Some firmware adds an
//! "extra section" after the CRC of device info answers
//! (`FF <status> 00 <len> <extra ..> <CRC> AA 55`); it is checked and dropped.
//!
//! Reading the status needs no password. Writes, such as the FET switches
//! ([`switch_request`]), follow [`auth_request`] with the factory password,
//! as syssi/esphome-ant-bms does. The older ANT protocol (`AA 55 AA FF` answers) is not handled.
//!
//! References: syssi/esphome-ant-bms and patman15/aiobmsble, whose captured
//! frames are used as test fixtures.
#![no_std]

use bms_core::{BatteryState, DeciCelsius, Faults, MAX_CELLS, MAX_TEMPS};
use heapless::{String, Vec};

/// GATT service of the ANT BLE module.
pub const SERVICE_UUID: u16 = 0xFFE0;
/// Characteristic used for both notifications and writes.
pub const CHARACTERISTIC_UUID: u16 = 0xFFE1;

pub const HEAD: [u8; 2] = [0x7E, 0xA1];
pub const TAIL: [u8; 2] = [0xAA, 0x55];

/// Status request function; answered with [`FN_STATUS_ANSWER`].
pub const FN_STATUS: u8 = 0x01;
pub const FN_STATUS_ANSWER: u8 = 0x11;
/// Device info request function; answered with [`FN_DEVICE_INFO_ANSWER`].
pub const FN_DEVICE_INFO: u8 = 0x02;
pub const FN_DEVICE_INFO_ANSWER: u8 = 0x12;

/// Longest frame: header, 255 data bytes, CRC, an extra section of up to
/// 255 bytes, tail.
pub const MAX_FRAME_LEN: usize = 6 + 255 + 2 + 4 + 255 + 4;
const EXTRA_SECTION: u8 = 0xFF;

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

/// Builds a 10-byte request without data.
pub const fn request(function: u8, address: u16, length: u8) -> [u8; 10] {
    let a = address.to_le_bytes();
    let mut f = [
        HEAD[0], HEAD[1], function, a[0], a[1], length, 0, 0, TAIL[0], TAIL[1],
    ];
    let crc = crc16(f.split_at(6).0.split_at(1).1).to_le_bytes();
    f[6] = crc[0];
    f[7] = crc[1];
    f
}

/// Asks for the status frame.
pub const fn status_request() -> [u8; 10] {
    request(FN_STATUS, 0x0000, 0xBE)
}

/// Asks for the device info frame (model and firmware).
pub const fn device_info_request() -> [u8; 10] {
    request(FN_DEVICE_INFO, 0x026C, 0x20)
}

/// Write-register function: the address picks the action, no data.
pub const FN_WRITE: u8 = 0x51;
const FN_AUTH: u8 = 0x23;
/// The factory password writes need.
const PASSWORD: &[u8; 12] = b"123456789abc";

/// Logs in with the factory password, for the writes that follow.
pub fn auth_request() -> [u8; 22] {
    let mut f = [0u8; 22];
    f[0] = HEAD[0];
    f[1] = HEAD[1];
    f[2] = FN_AUTH;
    f[3] = 0x6A;
    f[4] = 0x01;
    f[5] = PASSWORD.len() as u8;
    f[6..18].copy_from_slice(PASSWORD);
    let crc = crc16(&f[1..18]).to_le_bytes();
    f[18] = crc[0];
    f[19] = crc[1];
    f[20] = TAIL[0];
    f[21] = TAIL[1];
    f
}

/// Switches the charge (`charge = true`) or the discharge FET on or off.
/// Send [`auth_request`] first.
pub const fn switch_request(charge: bool, on: bool) -> [u8; 10] {
    let address = match (charge, on) {
        (false, false) => 0x0001,
        (false, true) => 0x0003,
        (true, false) => 0x0004,
        (true, true) => 0x0006,
    };
    request(FN_WRITE, address, 0)
}

/// A checked answer frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame<'a> {
    pub function: u8,
    pub address: u16,
    /// The data bytes, without header, CRC, extra section and tail.
    pub data: &'a [u8],
}

/// Collects notifications into frames.
///
/// The module splits frames into 20-byte notifications (or whatever the MTU
/// allows). A notification that starts with `7E A1` starts a new frame. The
/// end follows from the length bytes, never from `AA 55` alone: ASCII in
/// device info can contain `U` (`0x55`).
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

    /// Feeds one notification; `on_frame` gets every complete, valid frame.
    pub fn push(&mut self, data: &[u8], mut on_frame: impl FnMut(Frame<'_>)) {
        if data.starts_with(&HEAD) {
            self.len = 0;
        } else if self.len == 0 {
            return;
        }
        for &b in data {
            let Some(slot) = self.buf.get_mut(self.len) else {
                self.len = 0;
                return;
            };
            *slot = b;
            self.len += 1;
            match self.complete() {
                Some(Ok(())) => {
                    self.deliver(&mut on_frame);
                    self.len = 0;
                    return;
                }
                Some(Err(())) => {
                    self.len = 0;
                    return;
                }
                None => {}
            }
        }
    }

    /// `None` while more bytes are needed; `Some(Ok)` for a whole frame with
    /// the tail in place.
    fn complete(&self) -> Option<Result<(), ()>> {
        let b = &self.buf[..self.len];
        let data_len = *b.get(5)? as usize;
        let plain = 6 + data_len + 4;
        if b.len() < 6 + data_len + 3 {
            return None;
        }
        let total = if b[6 + data_len + 2] == EXTRA_SECTION {
            6 + data_len + 2 + 4 + *b.get(6 + data_len + 2 + 3)? as usize + 4
        } else {
            plain
        };
        if b.len() < total {
            return None;
        }
        Some(if b[total - 2..total] == TAIL {
            Ok(())
        } else {
            Err(())
        })
    }

    fn deliver(&self, on_frame: &mut impl FnMut(Frame<'_>)) {
        let b = &self.buf[..self.len];
        let n = b[5] as usize;
        let (body, rest) = b.split_at(6 + n);
        if crc16(&body[1..]).to_le_bytes() != [rest[0], rest[1]] {
            return;
        }
        if rest.len() > 4 {
            // Extra section: FF status 00 len data.. crc crc AA 55
            let extra = &rest[2..rest.len() - 2];
            let (section, crc) = extra.split_at(extra.len() - 2);
            if crc16(section).to_le_bytes() != [crc[0], crc[1]] {
                return;
            }
        }
        on_frame(Frame {
            function: b[2],
            address: u16::from_le_bytes([b[3], b[4]]),
            data: &body[6..],
        });
    }
}

fn le16(d: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*d.get(i)?, *d.get(i + 1)?]))
}

fn le32(d: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes([
        *d.get(i)?,
        *d.get(i + 1)?,
        *d.get(i + 2)?,
        *d.get(i + 3)?,
    ]))
}

/// Number of NTC probes the status frame can carry, besides the MOSFET and
/// balancer sensors (aiobmsble allows 6, esphome-ant-bms 4).
pub const MAX_NTCS: usize = 6;

/// Why a status frame was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Error {
    NotStatus,
    TooShort,
    /// No cells, or more than [`MAX_CELLS`].
    BadCellCount(u8),
    /// More probes than [`MAX_NTCS`]; the fields after them would move.
    BadTempCount(u8),
}

/// The status frame (answer to [`status_request`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Status {
    pub voltage_mv: u32,
    /// Positive while charging.
    pub current_ma: i32,
    pub soc_percent: u8,
    pub soh_percent: u8,
    pub design_mah: u32,
    pub remaining_mah: u32,
    /// Charge put through the pack over its life, in mAh.
    pub total_charge_mah: u32,
    pub cell_mv: Vec<u16, MAX_CELLS>,
    /// NTC probes, then the MOSFET and balancer sensors.
    pub temperatures: Vec<DeciCelsius, MAX_TEMPS>,
    pub charge_fet_on: bool,
    pub discharge_fet_on: bool,
    pub balancing: bool,
    pub balancing_cells: u32,
    /// Protection bits (see [`Status::faults`]).
    pub protections: u64,
}

impl Status {
    pub fn parse(f: Frame<'_>) -> Result<Self, Error> {
        if f.function != FN_STATUS_ANSWER {
            return Err(Error::NotStatus);
        }
        let d = f.data;
        let ntcs = *d.get(2).ok_or(Error::TooShort)?;
        let cells = *d.get(3).ok_or(Error::TooShort)?;
        if cells == 0 || cells as usize > MAX_CELLS {
            return Err(Error::BadCellCount(cells));
        }
        if ntcs as usize > MAX_NTCS {
            return Err(Error::BadTempCount(ntcs));
        }
        // Everything after the cells and temperatures moves with their counts.
        let o = 28 + (cells as usize + ntcs as usize) * 2;
        let e = Error::TooShort;
        let lo = le32(d, 4).ok_or(e)? as u64;
        let hi = le32(d, 8).ok_or(e)? as u64;
        let mut st = Self {
            voltage_mv: le16(d, o + 4).ok_or(e)? as u32 * 10,
            current_ma: le16(d, o + 6).ok_or(e)? as i16 as i32 * 100,
            soc_percent: le16(d, o + 8).ok_or(e)?.min(100) as u8,
            soh_percent: le16(d, o + 10).ok_or(e)?.min(100) as u8,
            discharge_fet_on: *d.get(o + 12).ok_or(e)? == 1,
            charge_fet_on: *d.get(o + 13).ok_or(e)? == 1,
            balancing: *d.get(o + 14).ok_or(e)? & 0x04 != 0,
            design_mah: le32(d, o + 16).ok_or(e)? / 1000,
            remaining_mah: le32(d, o + 20).ok_or(e)? / 1000,
            total_charge_mah: le32(d, o + 24).ok_or(e)?,
            balancing_cells: le32(d, o + 36).ok_or(e)?,
            protections: hi << 32 | lo,
            cell_mv: Vec::new(),
            temperatures: Vec::new(),
        };
        for i in 0..cells as usize {
            let mv = le16(d, 28 + i * 2).ok_or(e)?;
            st.cell_mv
                .push(mv)
                .map_err(|_| Error::BadCellCount(cells))?;
        }
        // NTCs, MOSFET, balancer: whole °C, signed.
        for i in 0..ntcs as usize + 2 {
            let c = le16(d, 28 + cells as usize * 2 + i * 2).ok_or(e)? as i16;
            let _ = st.temperatures.push(DeciCelsius(c.saturating_mul(10)));
        }
        Ok(st)
    }

    /// Active protections, from the protection bits of the status frame.
    pub fn faults(&self) -> Faults {
        let bit = |n: u32| self.protections & (1 << n) != 0;
        Faults {
            cell_overvoltage: bit(1) || bit(2),
            pack_overvoltage: bit(3),
            cell_undervoltage: bit(4) || bit(5),
            pack_undervoltage: bit(6),
            charge_overtemp: bit(8),
            discharge_overtemp: bit(9) || bit(10),
            charge_undertemp: bit(11),
            discharge_undertemp: bit(12),
            charge_overcurrent: bit(13),
            discharge_overcurrent: bit(14) || bit(15),
            short_circuit: bit(16),
            // Open wire, current sensing or internal communication errors.
            frontend_error: bit(25) || bit(26) || bit(29),
            // A FET switched off by hand, or a FET fault.
            fet_locked: (17..=24).any(bit) || bit(27) || bit(28),
        }
    }

    pub fn apply(&self, state: &mut BatteryState) {
        state.voltage_mv = self.voltage_mv;
        state.current_ma = self.current_ma;
        state.remaining_mah = self.remaining_mah;
        // ANT reports the configured capacity; it doubles as full-charge capacity.
        state.full_charge_mah = self.design_mah;
        state.design_mah = self.design_mah;
        state.soc_percent = self.soc_percent;
        // ANT counts charge throughput, not cycles: one cycle is one design
        // capacity's worth of charge.
        state.cycle_count = self
            .total_charge_mah
            .checked_div(self.design_mah)
            .map_or(0, |c| u16::try_from(c).unwrap_or(u16::MAX));
        state.charge_fet_on = self.charge_fet_on;
        state.discharge_fet_on = self.discharge_fet_on;
        state.faults = self.faults();
        state.cell_mv.clone_from(&self.cell_mv);
        state.temperatures.clone_from(&self.temperatures);
        state.balancing = self.balancing || self.balancing_cells != 0;
        state.balancing_cells = self.balancing_cells as u64;
        state.soh_percent = Some(self.soh_percent);
    }
}

/// Model and firmware from the device info frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub hardware: String<16>,
    pub software: String<16>,
}

fn ascii<const N: usize>(d: &[u8]) -> String<N> {
    let mut s = String::new();
    for &b in d.iter().take_while(|&&b| b != 0) {
        let c = if b.is_ascii_graphic() || b == b' ' {
            b as char
        } else {
            '?'
        };
        if s.push(c).is_err() {
            break;
        }
    }
    s
}

impl DeviceInfo {
    pub fn parse(f: Frame<'_>) -> Option<Self> {
        if f.function != FN_DEVICE_INFO_ANSWER {
            return None;
        }
        Some(Self {
            hardware: ascii(f.data.get(..16)?),
            software: ascii(f.data.get(16..32)?),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_match_known_bytes() {
        // From aiobmsble and esphome-ant-bms traffic logs.
        assert_eq!(
            status_request(),
            [0x7E, 0xA1, 0x01, 0x00, 0x00, 0xBE, 0x18, 0x55, 0xAA, 0x55]
        );
        assert_eq!(
            device_info_request(),
            [0x7E, 0xA1, 0x02, 0x6C, 0x02, 0x20, 0x58, 0xC4, 0xAA, 0x55]
        );
    }

    #[test]
    fn switch_writes_match_known_bytes() {
        // From esphome-ant-bms's switch documentation.
        let f = |charge, on| switch_request(charge, on);
        assert_eq!(
            f(false, false),
            [0x7E, 0xA1, 0x51, 0x01, 0x00, 0x00, 0xD8, 0xE5, 0xAA, 0x55]
        );
        assert_eq!(
            f(false, true),
            [0x7E, 0xA1, 0x51, 0x03, 0x00, 0x00, 0x79, 0x25, 0xAA, 0x55]
        );
        assert_eq!(
            f(true, false),
            [0x7E, 0xA1, 0x51, 0x04, 0x00, 0x00, 0xC8, 0xE4, 0xAA, 0x55]
        );
        assert_eq!(
            f(true, true),
            [0x7E, 0xA1, 0x51, 0x06, 0x00, 0x00, 0x69, 0x24, 0xAA, 0x55]
        );
        let a = auth_request();
        assert_eq!(a[..6], [0x7E, 0xA1, 0x23, 0x6A, 0x01, 0x0C]);
        assert_eq!(&a[6..18], b"123456789abc");
        // CRC worked out separately.
        assert_eq!(a[18..], [0x20, 0x62, 0xAA, 0x55]);
    }

    #[test]
    fn faults() {
        let st = Status {
            voltage_mv: 0,
            current_ma: 0,
            soc_percent: 0,
            soh_percent: 0,
            design_mah: 0,
            remaining_mah: 0,
            total_charge_mah: 0,
            cell_mv: Vec::new(),
            temperatures: Vec::new(),
            charge_fet_on: false,
            discharge_fet_on: false,
            balancing: false,
            balancing_cells: 0,
            protections: 1 << 16 | 1 << 4,
        };
        let f = st.faults();
        assert!(f.short_circuit && f.cell_undervoltage);
        assert!(!f.cell_overvoltage);
        // Bit 34, "charger connected", is not a fault.
        let st = Status {
            protections: 1 << 34,
            ..st
        };
        assert!(!st.faults().any());
    }
}
