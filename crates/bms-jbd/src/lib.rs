//! Codec for the JBD (Jiabaida / "Xiaoxiang") BMS protocol.
//!
//! The same frames are used over UART (9600 8N1) and over the BLE
//! UART service (`0xFF00`, notify `0xFF01`, write `0xFF02`). Over BLE a
//! response arrives split across notifications (usually 20 bytes each);
//! [`Reassembler`] puts it back together.
//!
//! Request:  `DD A5 <reg> <len> <data..> <chk_hi> <chk_lo> 77`
//! Response: `DD <reg> <status> <len> <data..> <chk_hi> <chk_lo> 77`
//!
//! The checksum is `0x10000 - sum(bytes[2 .. 4 + len])`, i.e. it covers the
//! register (request) or status (response) byte, the length and the data.
#![no_std]

pub mod auth;

use bms_core::{BatteryState, DeciCelsius, Faults, FetUpdate, MAX_CELLS, MAX_TEMPS};
use checked_bytes::ReadBytes;
use heapless::Vec;

/// GATT service of the JBD Bluetooth module.
pub const SERVICE_UUID: u16 = 0xFF00;
/// Notify characteristic (BMS to host).
pub const NOTIFY_UUID: u16 = 0xFF01;
/// Write characteristic (host to BMS).
pub const WRITE_UUID: u16 = 0xFF02;

pub const START: u8 = 0xDD;
pub const END: u8 = 0x77;
const READ: u8 = 0xA5;
const WRITE: u8 = 0x5A;
/// Writable register that switches the FETs off in software: bit 0 holds
/// the charge FET off, bit 1 the discharge FET. Needs no factory mode
/// (syssi/esphome-jbd-bms writes it the same way). The BMS answers with a
/// frame for this register and status `0`.
pub const REG_MOS_CONTROL: u8 = 0xE1;
/// Frame overhead: start, reg/status, len, checksum (2), end, plus one header byte.
const OVERHEAD: usize = 7;
/// The longest frame in either direction: the length field is one byte.
pub const MAX_FRAME: usize = u8::MAX as usize + OVERHEAD;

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

/// Builds the write that leaves the charge and the discharge FET on (`true`)
/// or holds them off. It sets both at once, so pass the current state of the
/// one that shouldn't change.
pub const fn mos_control_request(charge_on: bool, discharge_on: bool) -> [u8; 9] {
    let mask = (!charge_on as u8) | ((!discharge_on as u8) << 1);
    let chk = checksum(&[REG_MOS_CONTROL, 2, 0, mask]);
    let [hi, lo] = chk.to_be_bytes();
    [START, WRITE, REG_MOS_CONTROL, 2, 0, mask, hi, lo, END]
}

/// Turns FET requests into [`mos_control_request`]s for one BMS.
///
/// The register sets both FETs at once and can't be read back, so the
/// state of the FET a request leaves alone has to come from somewhere. A
/// FET can read as off because a protection tripped, not because of the
/// register: copying that reading would lock it off for good (for the
/// discharge FET, the pack's output). So the FET keeps what was last
/// written here; failing that, it stays allowed, unless the BMS says a
/// software lock is set (protection bit 12), when its reading is the best
/// guess.
#[derive(Debug, Clone, Default)]
pub struct MosControl {
    written: Option<(bool, bool)>,
}

impl MosControl {
    pub const fn new() -> Self {
        Self { written: None }
    }

    /// The write for `update`, given the BMS's last reading.
    pub fn request(&mut self, update: FetUpdate, reading: &BatteryState) -> [u8; 9] {
        let before = self.written.unwrap_or(if reading.faults.fet_locked {
            (reading.charge_fet_on, reading.discharge_fet_on)
        } else {
            (true, true)
        });
        let (charge, discharge) = update.resolve(before);
        self.written = Some((charge, discharge));
        mos_control_request(charge, discharge)
    }
}

/// Checksum over the covered bytes (status/register, length, data).
pub const fn checksum(mut bytes: &[u8]) -> u16 {
    let mut sum: u16 = 0;
    while let [b, rest @ ..] = bytes {
        sum = sum.wrapping_add(*b as u16);
        bytes = rest;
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
    let total = frame_len(buf)?;
    let [_, register, status, _] = buf.array_at(0).ok_or(Error::Incomplete)?;
    if status != 0 {
        return Err(Error::Status(status));
    }
    let data = buf.get(4..total - 3).ok_or(Error::Incomplete)?;
    Ok((Frame { register, data }, total))
}

/// The length of the valid frame at the start of `buf`, a request or a
/// response (of any status): both have the same layout and checksum.
fn frame_len(buf: &[u8]) -> Result<usize, Error> {
    if *buf.first().ok_or(Error::Incomplete)? != START {
        return Err(Error::BadStart);
    }
    let [_, _, _, len] = buf.array_at(0).ok_or(Error::Incomplete)?;
    let len = len as usize;
    // What the checksum covers, the checksum and the end byte.
    let covered = buf.get(2..4 + len).ok_or(Error::Incomplete)?;
    let [hi, lo, end] = buf.array_at(4 + len).ok_or(Error::Incomplete)?;
    if end != END {
        return Err(Error::BadEnd);
    }
    let expected = u16::from_be_bytes([hi, lo]);
    let actual = checksum(covered);
    if expected != actual {
        return Err(Error::Checksum { expected, actual });
    }
    Ok(len + OVERHEAD)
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
    for (start, _) in buf.iter().enumerate().filter(|&(_, &b)| b == START) {
        match parse_frame(buf.get(start..).unwrap_or_default()) {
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
        Self::read(d).ok_or(Error::TooShort)
    }

    /// `None` when `d` ends before a field does.
    fn read(d: &[u8]) -> Option<Self> {
        let be16 = |i: usize| d.be16_at(i);
        let [software_version, soc, fets, cell_count, ntc] = d.array_at(18)?;
        let ntc = ntc as usize;
        // Every announced temperature has to be there, also those past
        // what the state holds.
        d.get(..23 + 2 * ntc)?;
        let mut temperatures = Vec::new();
        for i in 0..ntc.min(MAX_TEMPS) {
            let _ = temperatures.push(DeciCelsius::from_deci_kelvin(be16(23 + 2 * i)?));
        }
        // Newer firmware appends a flags byte after the temperatures. Bit 7
        // set means current and capacities are in units of 100 mA / 100 mAh
        // (large packs) instead of 10 mA / 10 mAh.
        let scale = match d.get(23 + 2 * ntc) {
            Some(flags) if flags & 0x80 != 0 => 100,
            _ => 10,
        };
        Some(Self {
            voltage_mv: be16(0)? as u32 * 10,
            current_ma: be16(2)? as i16 as i32 * scale,
            remaining_mah: be16(4)? as u32 * scale as u32,
            nominal_mah: be16(6)? as u32 * scale as u32,
            cycles: be16(8)?,
            production_date: be16(10)?,
            balancing: be16(12)? as u32 | (be16(14)? as u32) << 16,
            protection: be16(16)?,
            software_version,
            soc_percent: soc.min(100),
            charge_fet_on: fets & 0b01 != 0,
            discharge_fet_on: fets & 0b10 != 0,
            cell_count,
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
        state.balancing = self.balancing != 0;
        state.balancing_cells = self.balancing as u64;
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

/// Parses register `0x05` (hardware version / model string).
pub fn parse_hardware_version<const N: usize>(d: &[u8]) -> heapless::String<N> {
    checked_bytes::ascii(d)
}

/// Puts response frames back together from BLE notifications.
///
/// `N` must hold the longest expected frame (basic info with many NTCs is
/// about 40 bytes, 32 cells are 71 bytes).
#[derive(Debug)]
pub struct Reassembler<const N: usize> {
    buf: Vec<u8, N>,
}

impl<const N: usize> Default for Reassembler<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Reassembler<N> {
    pub const fn new() -> Self {
        Self { buf: Vec::new() }
    }

    /// Drops buffered bytes, e.g. after a timeout.
    pub fn reset(&mut self) {
        self.buf.clear();
    }

    /// Feeds one notification and calls `on_frame` for every complete,
    /// checksum-valid frame. Corrupt frames and noise are skipped, and so
    /// are answers with an error status.
    pub fn push(&mut self, data: &[u8], mut on_frame: impl FnMut(Frame<'_>)) {
        self.push_raw(data, |raw| {
            if let Ok((frame, _)) = parse_frame(raw) {
                on_frame(frame);
            }
        });
    }

    /// Whether the start of a frame is waiting for the rest.
    pub fn is_partial(&self) -> bool {
        !self.buf.is_empty()
    }

    /// Like [`push`](Self::push), but hands out the whole frame's bytes,
    /// and takes requests and answers with an error status too.
    pub fn push_raw(&mut self, data: &[u8], mut on_frame: impl FnMut(&[u8])) {
        for &b in data {
            if self.buf.is_empty() && b != START {
                continue;
            }
            if self.buf.push(b).is_err() {
                // Overflow: a stray start byte made us wait for a frame that
                // will never end. Resync on the next start byte.
                self.resync();
                if self.buf.is_empty() && b != START {
                    continue;
                }
                let _ = self.buf.push(b);
            }
            loop {
                match frame_len(&self.buf) {
                    Ok(n) => {
                        on_frame(self.buf.get(..n).unwrap_or_default());
                        self.consume(n);
                    }
                    Err(Error::Incomplete) => break,
                    Err(_) => self.resync(),
                }
                if self.buf.is_empty() {
                    break;
                }
            }
        }
    }

    /// Drops the first `n` bytes, or all of them when there are fewer.
    fn consume(&mut self, n: usize) {
        let n = n.min(self.buf.len());
        let rest = self.buf.len() - n;
        self.buf.copy_within(n.., 0);
        self.buf.truncate(rest);
    }

    /// Drops the first byte and everything up to the next start byte.
    fn resync(&mut self) {
        let next = self
            .buf
            .iter()
            .skip(1)
            .position(|&b| b == START)
            .map_or(self.buf.len(), |i| i + 1);
        self.consume(next);
    }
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
    fn mos_control_matches_known_bytes() {
        // Discharge off, the frame quoted in JBD tool captures and forums.
        assert_eq!(
            mos_control_request(true, false),
            [0xDD, 0x5A, 0xE1, 0x02, 0x00, 0x02, 0xFF, 0x1B, 0x77]
        );
        assert_eq!(
            mos_control_request(true, true),
            [0xDD, 0x5A, 0xE1, 0x02, 0x00, 0x00, 0xFF, 0x1D, 0x77]
        );
        assert_eq!(mos_control_request(false, true)[5], 0x01);
        assert_eq!(mos_control_request(false, false)[5], 0x03);
        // The acknowledgement is an ordinary frame for the register.
        let (f, _) = parse_frame(&[0xDD, 0xE1, 0x00, 0x00, 0x00, 0x00, 0x77]).unwrap();
        assert_eq!(f.register, REG_MOS_CONTROL);
    }

    #[test]
    fn mos_control_never_locks_a_fet_it_was_not_asked_about() {
        let charge_off = FetUpdate {
            charge: Some(false),
            discharge: None,
            balancer: None,
        };
        // Undervoltage cut the discharge FET; no software lock is set.
        let mut reading = BatteryState {
            charge_fet_on: true,
            discharge_fet_on: false,
            ..Default::default()
        };
        reading.faults.cell_undervoltage = true;
        let mut c = MosControl::new();
        assert_eq!(
            c.request(charge_off, &reading),
            mos_control_request(false, true)
        );
        // Later requests build on what was written, not on readings.
        let dsg_off = FetUpdate {
            charge: None,
            discharge: Some(false),
            balancer: None,
        };
        let both_on = BatteryState {
            charge_fet_on: true,
            discharge_fet_on: true,
            ..Default::default()
        };
        assert_eq!(
            c.request(dsg_off, &both_on),
            mos_control_request(false, false)
        );
        // A software lock set elsewhere (the JBD app) is kept as read.
        let mut locked = BatteryState {
            charge_fet_on: false,
            discharge_fet_on: true,
            ..Default::default()
        };
        locked.faults.fet_locked = true;
        let dsg_on = FetUpdate {
            charge: None,
            discharge: Some(true),
            balancer: None,
        };
        assert_eq!(
            MosControl::new().request(dsg_on, &locked),
            mos_control_request(false, true)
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

    /// Captured over BLE (aiobmsble test suite): 4S pack, 3 NTCs.
    const BASIC_BLE: [u8; 36] = [
        0xDD, 0x03, 0x00, 0x1D, 0x06, 0x18, 0xFE, 0xE1, 0x01, 0xF2, 0x01, 0xF4, 0x00, 0x2A, 0x2C,
        0x7C, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x64, 0x03, 0x04, 0x03, 0x0B, 0x8B, 0x0B,
        0x8A, 0x0B, 0x84, 0xF8, 0x84, 0x77,
    ];
    const CELLS_BLE: [u8; 15] = [
        0xDD, 0x04, 0x00, 0x08, 0x0D, 0x66, 0x0D, 0x61, 0x0D, 0x68, 0x0D, 0x59, 0xFE, 0x3C, 0x77,
    ];
    const HW_BLE: [u8; 17] = [
        0xDD, 0x05, 0x00, 0x0A, 0x30, 0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0xFD,
        0xE9, 0x77,
    ];

    fn reassemble(chunks: &[&[u8]]) -> Vec<(u8, std::vec::Vec<u8>)> {
        let mut r = Reassembler::<128>::new();
        let mut out = Vec::new();
        for c in chunks {
            r.push(c, |f| out.push((f.register, f.data.to_vec())));
        }
        out
    }

    #[test]
    fn parses_ble_capture() {
        let frames = reassemble(&BASIC_BLE.chunks(20).collect::<Vec<_>>());
        assert_eq!(frames.len(), 1);
        let b = BasicInfo::parse(&frames[0].1).unwrap();
        assert_eq!(b.voltage_mv, 15_600);
        assert_eq!(b.current_ma, -2_870);
        assert_eq!(b.remaining_mah, 4_980);
        assert_eq!(b.nominal_mah, 5_000);
        assert_eq!(b.cycles, 42);
        assert_eq!(b.soc_percent, 100);
        assert_eq!(b.cell_count, 4);
        assert_eq!(b.temperatures.len(), 3);

        let frames = reassemble(&[&CELLS_BLE[..7], &CELLS_BLE[7..], &HW_BLE]);
        assert_eq!(
            &parse_cell_voltages(&frames[0].1).unwrap()[..],
            &[3430, 3425, 3432, 3417]
        );
        assert_eq!(parse_hardware_version::<16>(&frames[1].1), "0123456789");
    }

    #[test]
    fn scale_flag_switches_to_100ma_units() {
        let mut data = BASIC_BLE[4..33].to_vec();
        data.push(0x80); // flags byte after the 3 temperatures
        let b = BasicInfo::parse(&data).unwrap();
        assert_eq!(b.current_ma, -28_700);
        assert_eq!(b.remaining_mah, 49_800);
        assert_eq!(b.nominal_mah, 50_000);
        data.pop();
        data.push(0x00);
        assert_eq!(BasicInfo::parse(&data).unwrap().current_ma, -2_870);
    }

    #[test]
    fn reassembler_skips_noise_and_bad_frames() {
        let mut corrupt = CELLS_BLE;
        corrupt[5] ^= 1;
        let mut stream = std::vec![0x00, 0xDD, 0x77];
        stream.extend_from_slice(&corrupt);
        stream.extend_from_slice(&BASIC_BLE);
        stream.extend_from_slice(&CELLS_BLE);
        let frames = reassemble(&stream.chunks(20).collect::<Vec<_>>());
        let regs: Vec<u8> = frames.iter().map(|f| f.0).collect();
        assert_eq!(regs, [0x03, 0x04]);
    }

    #[test]
    fn reassembler_recovers_from_overflow() {
        // A stray start byte announcing a 255-byte frame must not block the
        // real frame that follows forever.
        let mut stream = std::vec![0xDD, 0x03, 0x00, 0xFF];
        stream.extend_from_slice(&[0u8; 130]);
        stream.extend_from_slice(&CELLS_BLE);
        let frames = reassemble(&[&stream]);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].0, 0x04);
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
    #[test]
    fn garbage_never_panics() {
        let auth = auth::password(&[1, 2, 3, 4, 5, 6], b"123456", 7);
        // Whole frames, and the data of a frame whose checksum happened to hold.
        let valid: [&[u8]; 6] = [
            &BASIC,
            &BASIC_BLE,
            &CELLS_BLE,
            &HW_BLE,
            &BASIC_BLE[4..33],
            &auth,
        ];
        checked_bytes::garbage::feed(&valid, |input| {
            let _ = parse_frame(input);
            let _ = find_frame(input);
            let mut r = Reassembler::<128>::new();
            for chunk in input.chunks(20) {
                r.push(chunk, |f| {
                    let _ = BasicInfo::parse(f.data);
                    let _ = parse_cell_voltages(f.data);
                });
            }
            if let Ok(info) = BasicInfo::parse(input) {
                info.apply(&mut BatteryState::default());
            }
            let _ = parse_cell_voltages(input);
            let _ = parse_hardware_version::<16>(input);
            let _ = auth::parse(input);
            let _ = auth::parse_request(input);
            let mut server = auth::Server::new([1, 2, 3, 4, 5, 6], Some(*b"123456"));
            let _ = server.on_write(input, 7);
        });
    }
}
