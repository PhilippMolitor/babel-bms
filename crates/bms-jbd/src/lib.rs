//! Codec for the JBD (Jiabaida / "Xiaoxiang") BMS protocol.
//!
//! The same frames are used over UART (9600 8N1) and over the BLE
//! UART service (`0xFF00`, notify `0xFF01`, write `0xFF02`).
//!
//! Request:  `DD A5 <reg> <len> <data..> <chk_hi> <chk_lo> 77`
//! Response: `DD <reg> <status> <len> <data..> <chk_hi> <chk_lo> 77`
//!
//! The checksum is `0x10000 - sum(bytes[2 .. 4 + len])`, i.e. it covers the
//! register (request) or status (response) byte, the length and the data.
#![no_std]

use bms_core::{BatteryState, DeciCelsius, Faults, MAX_CELLS, MAX_TEMPS};
use heapless::Vec;

pub const START: u8 = 0xDD;
pub const END: u8 = 0x77;
const READ: u8 = 0xA5;
/// Frame overhead: start, reg/status, len, checksum (2), end, plus one header byte.
const OVERHEAD: usize = 7;

/// Readable registers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum Register {
    /// Pack voltage, current, capacity, SoC, FETs, temperatures, ...
    BasicInfo = 0x03,
    /// Per-cell voltages.
    CellVoltages = 0x04,
    /// Hardware version string.
    HardwareVersion = 0x05,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Error {
    /// More bytes are needed to complete the frame.
    Incomplete,
    /// First byte is not `0xDD`.
    BadStart,
    /// Byte after the checksum is not `0x77`.
    BadEnd,
    Checksum {
        expected: u16,
        actual: u16,
    },
    /// The BMS answered with a non-zero status byte.
    Status(u8),
    /// The payload is shorter than the register layout needs.
    TooShort,
}

/// Builds a read request for `reg`.
pub const fn read_request(reg: Register) -> [u8; 7] {
    let chk = checksum(&[reg as u8, 0]);
    let [hi, lo] = chk.to_be_bytes();
    [START, READ, reg as u8, 0, hi, lo, END]
}

/// Checksum over the covered bytes (status/register, length, data).
pub const fn checksum(bytes: &[u8]) -> u16 {
    let mut sum: u16 = 0;
    let mut i = 0;
    while i < bytes.len() {
        sum = sum.wrapping_add(bytes[i] as u16);
        i += 1;
    }
    0u16.wrapping_sub(sum)
}

/// A validated response frame borrowing its payload from the input buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Frame<'a> {
    pub register: u8,
    pub data: &'a [u8],
}

/// Parses one response frame at the start of `buf`.
///
/// Returns the frame and the number of bytes it occupied. Use [`find_frame`]
/// when the buffer may start with garbage.
pub fn parse_frame(buf: &[u8]) -> Result<(Frame<'_>, usize), Error> {
    if buf.is_empty() {
        return Err(Error::Incomplete);
    }
    if buf[0] != START {
        return Err(Error::BadStart);
    }
    if buf.len() < 4 {
        return Err(Error::Incomplete);
    }
    let len = buf[3] as usize;
    let total = len + OVERHEAD;
    if buf.len() < total {
        return Err(Error::Incomplete);
    }
    if buf[total - 1] != END {
        return Err(Error::BadEnd);
    }
    let expected = u16::from_be_bytes([buf[4 + len], buf[5 + len]]);
    let actual = checksum(&buf[2..4 + len]);
    if expected != actual {
        return Err(Error::Checksum { expected, actual });
    }
    if buf[2] != 0 {
        return Err(Error::Status(buf[2]));
    }
    Ok((
        Frame {
            register: buf[1],
            data: &buf[4..4 + len],
        },
        total,
    ))
}

/// Scans `buf` for the first valid frame, skipping leading noise.
///
/// On success returns the frame and the index just past it, so the caller can
/// drop that many bytes from its receive buffer. [`Error::Incomplete`] means
/// "keep the bytes and read more". A stray `0xDD` in the noise can look like
/// the start of a long frame, so callers should clear their buffer when a
/// response times out.
pub fn find_frame(buf: &[u8]) -> Result<(Frame<'_>, usize), Error> {
    let mut last = Error::Incomplete;
    for start in 0..buf.len() {
        if buf[start] != START {
            continue;
        }
        match parse_frame(&buf[start..]) {
            Ok((f, n)) => return Ok((f, start + n)),
            Err(Error::Incomplete) => return Err(Error::Incomplete),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Contents of register `0x03`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct BasicInfo {
    pub voltage_mv: u32,
    /// Positive while charging.
    pub current_ma: i32,
    pub remaining_mah: u32,
    pub nominal_mah: u32,
    pub cycles: u16,
    /// Raw production date: `(year-2000) << 9 | month << 5 | day`.
    pub production_date: u16,
    /// One bit per cell, cells 1..=32.
    pub balancing: u32,
    pub protection: u16,
    pub software_version: u8,
    pub soc_percent: u8,
    pub charge_fet_on: bool,
    pub discharge_fet_on: bool,
    pub cell_count: u8,
    pub temperatures: Vec<DeciCelsius, MAX_TEMPS>,
}

impl BasicInfo {
    pub fn parse(d: &[u8]) -> Result<Self, Error> {
        if d.len() < 23 {
            return Err(Error::TooShort);
        }
        let be16 = |i: usize| u16::from_be_bytes([d[i], d[i + 1]]);
        let ntc = d[22] as usize;
        if d.len() < 23 + 2 * ntc {
            return Err(Error::TooShort);
        }
        let mut temperatures = Vec::new();
        for i in 0..ntc.min(MAX_TEMPS) {
            let _ = temperatures.push(DeciCelsius::from_deci_kelvin(be16(23 + 2 * i)));
        }
        Ok(Self {
            voltage_mv: be16(0) as u32 * 10,
            current_ma: be16(2) as i16 as i32 * 10,
            remaining_mah: be16(4) as u32 * 10,
            nominal_mah: be16(6) as u32 * 10,
            cycles: be16(8),
            production_date: be16(10),
            balancing: be16(12) as u32 | (be16(14) as u32) << 16,
            protection: be16(16),
            software_version: d[18],
            soc_percent: d[19].min(100),
            charge_fet_on: d[20] & 0b01 != 0,
            discharge_fet_on: d[20] & 0b10 != 0,
            cell_count: d[21],
            temperatures,
        })
    }

    pub fn faults(&self) -> Faults {
        let p = self.protection;
        let bit = |n: u16| p & (1 << n) != 0;
        Faults {
            cell_overvoltage: bit(0),
            cell_undervoltage: bit(1),
            pack_overvoltage: bit(2),
            pack_undervoltage: bit(3),
            charge_overtemp: bit(4),
            charge_undertemp: bit(5),
            discharge_overtemp: bit(6),
            discharge_undertemp: bit(7),
            charge_overcurrent: bit(8),
            discharge_overcurrent: bit(9),
            short_circuit: bit(10),
            frontend_error: bit(11),
            fet_locked: bit(12),
        }
    }

    /// Copies everything this register knows into `state`.
    pub fn apply(&self, state: &mut BatteryState) {
        state.voltage_mv = self.voltage_mv;
        state.current_ma = self.current_ma;
        state.remaining_mah = self.remaining_mah;
        // JBD only reports the nominal capacity; it doubles as full-charge capacity.
        state.full_charge_mah = self.nominal_mah;
        state.design_mah = self.nominal_mah;
        state.soc_percent = self.soc_percent;
        state.cycle_count = self.cycles;
        state.charge_fet_on = self.charge_fet_on;
        state.discharge_fet_on = self.discharge_fet_on;
        state.faults = self.faults();
        state.temperatures.clone_from(&self.temperatures);
    }
}

/// Parses register `0x04` (cell voltages in millivolts).
pub fn parse_cell_voltages(d: &[u8]) -> Result<Vec<u16, MAX_CELLS>, Error> {
    if !d.len().is_multiple_of(2) {
        return Err(Error::TooShort);
    }
    let (cells, _) = d.as_chunks::<2>();
    Ok(cells
        .iter()
        .take(MAX_CELLS)
        .map(|&c| u16::from_be_bytes(c))
        .collect())
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    /// Captured basic-info response from a 15S pack (58.88 V, 72 %, 2 NTCs).
    const BASIC: [u8; 34] = [
        0xDD, 0x03, 0x00, 0x1B, 0x17, 0x00, 0x00, 0x00, 0x02, 0xD0, 0x03, 0xE8, 0x00, 0x00, 0x20,
        0x78, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x48, 0x03, 0x0F, 0x02, 0x0B, 0x76, 0x0B,
        0x82, 0xFB, 0xFF, 0x77,
    ];

    fn frame(reg: u8, data: &[u8]) -> Vec<u8> {
        let mut covered = std::vec![0u8, data.len() as u8];
        covered.extend_from_slice(data);
        let mut f = std::vec![START, reg];
        f.extend_from_slice(&covered);
        f.extend_from_slice(&checksum(&covered).to_be_bytes());
        f.push(END);
        f
    }

    #[test]
    fn requests_match_known_bytes() {
        assert_eq!(
            read_request(Register::BasicInfo),
            [0xDD, 0xA5, 0x03, 0x00, 0xFF, 0xFD, 0x77]
        );
        assert_eq!(
            read_request(Register::CellVoltages),
            [0xDD, 0xA5, 0x04, 0x00, 0xFF, 0xFC, 0x77]
        );
    }

    #[test]
    fn parses_basic_info() {
        let (f, n) = parse_frame(&BASIC).unwrap();
        assert_eq!(n, BASIC.len());
        assert_eq!(f.register, Register::BasicInfo as u8);
        let b = BasicInfo::parse(f.data).unwrap();
        assert_eq!(b.voltage_mv, 58_880);
        assert_eq!(b.current_ma, 0);
        assert_eq!(b.remaining_mah, 7_200);
        assert_eq!(b.nominal_mah, 10_000);
        assert_eq!(b.soc_percent, 72);
        assert!(b.charge_fet_on && b.discharge_fet_on);
        assert_eq!(b.cell_count, 15);
        assert_eq!(&b.temperatures[..], &[DeciCelsius(203), DeciCelsius(215)]);
        assert!(!b.faults().any());

        let mut s = BatteryState::default();
        b.apply(&mut s);
        assert_eq!(s.soc_percent, 72);
        assert_eq!(s.full_charge_mah, 10_000);
    }

    #[test]
    fn negative_current_and_faults() {
        let mut data = BASIC[4..31].to_vec();
        data[2..4].copy_from_slice(&(-1234i16).to_be_bytes()); // -12.34 A
        data[16..18].copy_from_slice(&0b100_0000_0001u16.to_be_bytes());
        let f = frame(0x03, &data);
        let (fr, _) = parse_frame(&f).unwrap();
        let b = BasicInfo::parse(fr.data).unwrap();
        assert_eq!(b.current_ma, -12_340);
        let faults = b.faults();
        assert!(faults.cell_overvoltage && faults.short_circuit && !faults.fet_locked);
    }

    #[test]
    fn parses_cells() {
        let f = frame(0x04, &[0x0C, 0xE4, 0x0C, 0xF0, 0x0C, 0xDA]);
        let (fr, _) = parse_frame(&f).unwrap();
        assert_eq!(
            &parse_cell_voltages(fr.data).unwrap()[..],
            &[3300, 3312, 3290]
        );
    }

    #[test]
    fn detects_errors() {
        assert_eq!(parse_frame(&BASIC[..10]), Err(Error::Incomplete));
        let mut bad = BASIC;
        bad[10] ^= 1;
        assert!(matches!(parse_frame(&bad), Err(Error::Checksum { .. })));
        bad = BASIC;
        bad[33] = 0;
        assert_eq!(parse_frame(&bad), Err(Error::BadEnd));
        let mut status = frame(0x03, &[]);
        status[2] = 0x80;
        let n = status.len();
        let chk = checksum(&status[2..4]).to_be_bytes();
        status[n - 3..n - 1].copy_from_slice(&chk);
        assert_eq!(parse_frame(&status), Err(Error::Status(0x80)));
    }

    #[test]
    fn finds_frame_after_noise() {
        let mut buf = std::vec![0x00, 0x13, 0xFF];
        buf.extend_from_slice(&BASIC);
        buf.extend_from_slice(&[0xDD, 0x04]);
        let (f, end) = find_frame(&buf).unwrap();
        assert_eq!(f.register, 0x03);
        assert_eq!(end, 3 + BASIC.len());
        assert_eq!(find_frame(&buf[end..]), Err(Error::Incomplete));
    }
}
