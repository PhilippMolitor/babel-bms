//! Codec for the JK (Jikong) BMS BLE protocol ("JK02").
//!
//! JK BMSes speak over a single GATT characteristic `0xFFE1` in service
//! `0xFFE0` (on newer modules there are two `0xFFE1` characteristics, one for
//! writes and one for notifications).
//!
//! Requests are 20-byte command frames:
//!
//! ```text
//! AA 55 90 EB <cmd> <len> <value: 4 bytes LE> <9 x 00> <sum8 of bytes 0..19>
//! ```
//!
//! Responses are 300-byte frames, split over many notifications:
//!
//! ```text
//! 55 AA EB 90 <type> <counter> <payload ..> <sum8 of bytes 0..299>
//! ```
//!
//! Frame types: `0x01` settings, `0x02` cell info (live data), `0x03` device
//! info. `0x96` makes the BMS send its settings once, then keep streaming
//! cell info frames about once a second, so it only has to be requested once
//! per connection (and again to read the settings after a write).
//!
//! Two payload layouts exist for the cell info frame, named after the number
//! of cells they have room for: `JK02_24S` (firmware 10.x and older) and
//! `JK02_32S` (firmware 11.x and newer). Most fields of the 32S layout sit 32
//! bytes later. [`Layout::detect`] picks the right one from the frame itself,
//! so the firmware version is only a hint.
//!
//! The older `JK04` protocol (JK-B2A16S / JK-B5A24S active balancers) is not
//! supported: those devices report neither current nor state of charge.
//!
//! References: syssi/esphome-jk-bms and patman15/aiobmsble, whose captured
//! frames are used as test fixtures.
#![no_std]

use bms_core::{BatteryState, DeciCelsius, Faults, MAX_CELLS, MAX_TEMPS};
use checked_bytes::{ReadBytes, ascii};
use heapless::{String, Vec};

/// GATT service of the JK BLE module.
pub const SERVICE_UUID: u16 = 0xFFE0;
/// Characteristic used for both notifications and writes.
pub const CHARACTERISTIC_UUID: u16 = 0xFFE1;
/// Bluetooth SIG company IDs seen in JK advertisements.
pub const MANUFACTURER_IDS: [u16; 2] = [0x0B65, 0x4B4A];

/// Command frame preamble (host to BMS).
pub const COMMAND_PREAMBLE: [u8; 4] = [0xAA, 0x55, 0x90, 0xEB];
/// Response frame preamble (BMS to host).
pub const RESPONSE_PREAMBLE: [u8; 4] = [0x55, 0xAA, 0xEB, 0x90];
/// Size of every response frame (some firmware appends extra bytes, which are ignored).
pub const FRAME_LEN: usize = 300;
pub const COMMAND_LEN: usize = 20;

/// Request the cell info stream (frame type `0x02`).
pub const CMD_CELL_INFO: u8 = 0x96;
/// Request the device info frame (frame type `0x03`).
pub const CMD_DEVICE_INFO: u8 = 0x97;

pub const FRAME_SETTINGS: u8 = 0x01;
pub const FRAME_CELL_INFO: u8 = 0x02;
pub const FRAME_DEVICE_INFO: u8 = 0x03;

/// 8-bit sum of the bytes before it, the checksum that ends every JK frame.
pub use checked_bytes::sum8 as checksum;

/// Charging switch: write `1` to let the charge FET conduct, `0` to hold it
/// off. The same register in the 24S and the 32S layout (syssi/esphome-jk-bms).
pub const REG_CHARGING: u8 = 0x1D;
/// Discharging switch, like [`REG_CHARGING`].
pub const REG_DISCHARGING: u8 = 0x1E;
/// Balancer switch: `1` lets the BMS balance, `0` stops it. Its state is in
/// the settings frame ([`Settings`]), not in the cell info.
pub const REG_BALANCER: u8 = 0x1F;

/// Builds a 20-byte command frame without a value, e.g. [`CMD_CELL_INFO`].
pub const fn request(cmd: u8) -> [u8; COMMAND_LEN] {
    command(cmd, 0, 0)
}

/// Builds the write of a 4-byte `value` to register `reg`, such as
/// [`REG_CHARGING`]. The BMS acknowledges with a 20-byte frame, which
/// [`Assembler`] drops.
pub const fn write_request(reg: u8, value: u32) -> [u8; COMMAND_LEN] {
    command(reg, 4, value)
}

const fn command(cmd: u8, len: u8, value: u32) -> [u8; COMMAND_LEN] {
    let mut f = [0u8; COMMAND_LEN];
    f[0] = COMMAND_PREAMBLE[0];
    f[1] = COMMAND_PREAMBLE[1];
    f[2] = COMMAND_PREAMBLE[2];
    f[3] = COMMAND_PREAMBLE[3];
    f[4] = cmd;
    f[5] = len;
    let v = value.to_le_bytes();
    f[6] = v[0];
    f[7] = v[1];
    f[8] = v[2];
    f[9] = v[3];
    if let Some((sum, body)) = f.split_last_mut() {
        *sum = checksum(body);
    }
    f
}

/// A complete, checksum-verified 300-byte response frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame<'a> {
    pub raw: &'a [u8; FRAME_LEN],
}

impl Frame<'_> {
    /// Frame type: [`FRAME_SETTINGS`], [`FRAME_CELL_INFO`] or [`FRAME_DEVICE_INFO`].
    pub fn kind(&self) -> u8 {
        self.raw[4]
    }
}

/// Collects notification payloads into 300-byte frames.
///
/// The BLE module packs whatever it has buffered into a notification, so a
/// notification can hold the tail of one frame and the start of the next, or
/// unrelated bytes such as `AT\r\n` keep-alives and 20-byte command
/// acknowledgements. Bytes outside a frame are dropped; a new preamble always
/// starts a new frame, discarding an incomplete one.
#[derive(Debug)]
pub struct Assembler {
    buf: [u8; FRAME_LEN],
    len: usize,
    in_frame: bool,
}

impl Default for Assembler {
    fn default() -> Self {
        Self::new()
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

impl Assembler {
    pub const fn new() -> Self {
        Self {
            buf: [0; FRAME_LEN],
            len: 0,
            in_frame: false,
        }
    }

    /// Drops any partial frame, e.g. after a reconnect.
    pub fn reset(&mut self) {
        self.len = 0;
        self.in_frame = false;
    }

    /// Feeds one notification. `on_frame` is called for every complete frame
    /// with a valid checksum.
    pub fn push(&mut self, mut data: &[u8], mut on_frame: impl FnMut(Frame<'_>)) {
        while !data.is_empty() {
            match find(data, &RESPONSE_PREAMBLE) {
                Some(0) => {
                    self.reset();
                    self.in_frame = true;
                    // This frame runs up to the next preamble, if there is one.
                    let after = data.get(4..).unwrap_or_default();
                    let next = find(after, &RESPONSE_PREAMBLE).map_or(data.len(), |i| i + 4);
                    let (frame, rest) = data.split_at_checked(next).unwrap_or((data, &[]));
                    self.extend(frame, &mut on_frame);
                    data = rest;
                }
                Some(i) => {
                    let (before, rest) = data.split_at_checked(i).unwrap_or((data, &[]));
                    self.extend(before, &mut on_frame);
                    data = rest;
                }
                None => {
                    self.extend(data, &mut on_frame);
                    return;
                }
            }
        }
    }

    fn extend(&mut self, data: &[u8], on_frame: &mut impl FnMut(Frame<'_>)) {
        if !self.in_frame {
            return;
        }
        // As much of `data` as the frame still has room for.
        let space = self.buf.get_mut(self.len..).unwrap_or_default();
        let n = data.len().min(space.len());
        for (dst, &src) in space.iter_mut().zip(data) {
            *dst = src;
        }
        self.len += n;
        if self.len == FRAME_LEN {
            if let Some((&sum, body)) = self.buf.split_last()
                && checksum(body) == sum
            {
                on_frame(Frame { raw: &self.buf });
            }
            self.reset();
        }
    }
}

/// Contents of the device info frame (`0x03`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct DeviceInfo {
    /// e.g. `JK_B2A8S20P`.
    pub model: String<16>,
    pub hardware_version: String<8>,
    pub software_version: String<8>,
    /// User-set device name (also used as the BLE name).
    pub name: String<16>,
    pub serial: String<8>,
}

impl DeviceInfo {
    pub fn parse(frame: Frame<'_>) -> Option<Self> {
        if frame.kind() != FRAME_DEVICE_INFO {
            return None;
        }
        let d = frame.raw;
        Some(Self {
            model: ascii(&d[6..22]),
            hardware_version: ascii(&d[22..30]),
            software_version: ascii(&d[30..38]),
            name: ascii(&d[46..62]),
            serial: ascii(&d[86..94]),
        })
    }

    /// Leading number of the software version (`"11.48"` -> 11).
    pub fn software_major(&self) -> Option<u16> {
        let digits = self
            .software_version
            .trim_start_matches(|c: char| !c.is_ascii_digit())
            .split(|c: char| !c.is_ascii_digit())
            .next()?;
        digits.parse().ok()
    }

    /// The cell info layout this firmware is expected to use.
    pub fn layout_hint(&self) -> Option<Layout> {
        self.software_major().map(|v| {
            if v >= 11 {
                Layout::Jk02_32S
            } else {
                Layout::Jk02_24S
            }
        })
    }
}

/// Cell info frame layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Layout {
    /// Up to 24 cells; firmware 10.x and older.
    Jk02_24S,
    /// Up to 32 cells; firmware 11.x and newer.
    Jk02_32S,
}

impl Layout {
    const fn cells(self) -> usize {
        match self {
            Self::Jk02_24S => 24,
            Self::Jk02_32S => 32,
        }
    }

    /// Offset of the cell-enable mask (and the shift of the block after the cells).
    const fn cell_offset(self) -> usize {
        match self {
            Self::Jk02_24S => 0,
            Self::Jk02_32S => 16,
        }
    }

    /// Shift of every field after the cell resistances.
    const fn offset(self) -> usize {
        self.cell_offset() * 2
    }

    /// Decodes `frame` with both layouts and returns the one whose pack voltage
    /// matches the sum of its cell voltages. `hint` (from the firmware
    /// version) wins when both look plausible.
    pub fn detect(frame: Frame<'_>, hint: Option<Layout>) -> Option<Layout> {
        if frame.kind() != FRAME_CELL_INFO {
            return None;
        }
        let order = match hint {
            Some(Layout::Jk02_24S) => [Layout::Jk02_24S, Layout::Jk02_32S],
            _ => [Layout::Jk02_32S, Layout::Jk02_24S],
        };
        order.into_iter().find(|&l| l.plausible(frame.raw))
    }

    /// The voltages of the cells that `mask` switches on.
    fn cells_mv(self, d: &[u8], mask: u32) -> impl Iterator<Item = Option<u16>> {
        (0..self.cells())
            .filter(move |i| mask & (1 << i) != 0)
            .map(move |i| d.le16_at(6 + 2 * i))
    }

    fn plausible(self, d: &[u8; FRAME_LEN]) -> bool {
        let read = || {
            let mask = d.le32_at(54 + self.cell_offset())?;
            // No cell switched on, or one past what the layout holds.
            let beyond = mask.checked_shr(self.cells() as u32).unwrap_or(0);
            if mask == 0 || beyond != 0 {
                return Some(false);
            }
            // Every enabled cell within 1..5 V and the pack within 5 % (or
            // 0.5 V) of the cell sum.
            let mut sum: u32 = 0;
            let mut cells_ok = true;
            for mv in self.cells_mv(d, mask) {
                let mv = mv?;
                sum += mv as u32;
                cells_ok &= (1000..5000).contains(&mv);
            }
            let pack = d.le32_at(118 + self.offset())?;
            let tolerance = (pack / 20).max(500);
            Some(cells_ok && pack > 0 && sum.abs_diff(pack) <= tolerance)
        };
        read().unwrap_or(false)
    }
}

/// Contents of the cell info frame (`0x02`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct CellInfo {
    pub cell_mv: Vec<u16, MAX_CELLS>,
    pub voltage_mv: u32,
    /// Positive while charging.
    pub current_ma: i32,
    pub soc_percent: u8,
    pub remaining_mah: u32,
    /// Capacity setting of the pack ("battery capacity" in the JK app).
    pub capacity_mah: u32,
    pub cycles: u32,
    pub soh_percent: u8,
    pub charge_fet_on: bool,
    pub discharge_fet_on: bool,
    pub balancing: bool,
    /// Raw alarm bitmask (32 bits on 32S, 16 bits on 24S).
    pub errors: u32,
    /// Battery temperature probes (MOSFET temperature excluded).
    pub temperatures: Vec<DeciCelsius, MAX_TEMPS>,
    pub mosfet_temperature: Option<DeciCelsius>,
}

/// JK reports this for an absent temperature probe.
const NO_PROBE: i16 = -2000;

impl CellInfo {
    pub fn parse(frame: Frame<'_>, layout: Layout) -> Option<Self> {
        if frame.kind() != FRAME_CELL_INFO {
            return None;
        }
        let d = frame.raw;
        let o = layout.offset();
        let mask = d.le32_at(54 + layout.cell_offset())?;
        let cell_mv = layout
            .cells_mv(d, mask)
            .take(MAX_CELLS)
            .collect::<Option<_>>()?;

        let temp = |i: usize| -> Option<DeciCelsius> {
            let t = d.le16_at(i)? as i16;
            (t != NO_PROBE).then_some(DeciCelsius(t))
        };
        let (probes, mosfet, errors) = match layout {
            Layout::Jk02_24S => ([130, 132], 134, d.le16_at(136)? as u32),
            Layout::Jk02_32S => ([162, 164], 144, d.le32_at(166)?),
        };
        // Presence bitmask: bit0 MOSFET, bit1 T1, bit2 T2.
        let present = d.u8_at(182 + o)?;
        let mut temperatures = Vec::new();
        for (bit, &pos) in probes.iter().enumerate() {
            if present & (1 << (bit + 1)) != 0
                && let Some(t) = temp(pos)
            {
                let _ = temperatures.push(t);
            }
        }

        Some(Self {
            cell_mv,
            voltage_mv: d.le32_at(118 + o)?,
            current_ma: d.le32_at(126 + o)? as i32,
            soc_percent: d.u8_at(141 + o)?.min(100),
            remaining_mah: d.le32_at(142 + o)?,
            capacity_mah: d.le32_at(146 + o)?,
            cycles: d.le32_at(150 + o)?,
            soh_percent: d.u8_at(158 + o)?,
            charge_fet_on: d.u8_at(166 + o)? != 0,
            discharge_fet_on: d.u8_at(167 + o)? != 0,
            balancing: d.u8_at(140 + o)? != 0,
            errors,
            temperatures,
            mosfet_temperature: if present & 1 != 0 { temp(mosfet) } else { None },
        })
    }

    /// Maps the JK alarm bits onto the vendor-neutral [`Faults`].
    pub fn faults(&self) -> Faults {
        let bit = |n: u32| self.errors & (1 << n) != 0;
        Faults {
            cell_overvoltage: false,
            cell_undervoltage: bit(11),
            pack_overvoltage: bit(5),
            pack_undervoltage: bit(12),
            charge_overtemp: bit(8) || bit(21),
            charge_undertemp: bit(9),
            discharge_overtemp: bit(1) || bit(15) || bit(21),
            discharge_undertemp: bit(27),
            charge_overcurrent: bit(6),
            discharge_overcurrent: bit(13) || bit(25) || bit(26),
            short_circuit: bit(7) || bit(14) || bit(24),
            frontend_error: bit(10) || bit(16) || bit(17),
            fet_locked: bit(28),
        }
    }

    /// Copies everything this frame knows into `state`.
    pub fn apply(&self, state: &mut BatteryState) {
        state.voltage_mv = self.voltage_mv;
        state.current_ma = self.current_ma;
        state.remaining_mah = self.remaining_mah;
        // JK reports the configured capacity; it doubles as full-charge capacity.
        state.full_charge_mah = self.capacity_mah;
        state.design_mah = self.capacity_mah;
        state.soc_percent = self.soc_percent;
        state.cycle_count = u16::try_from(self.cycles).unwrap_or(u16::MAX);
        state.charge_fet_on = self.charge_fet_on;
        state.discharge_fet_on = self.discharge_fet_on;
        state.faults = self.faults();
        state.cell_mv.clone_from(&self.cell_mv);
        state.temperatures.clone_from(&self.temperatures);
        state.balancing = self.balancing;
        // JK only says whether it balances, not which cell.
        state.balancing_cells = 0;
        state.soh_percent = Some(self.soh_percent.min(100));
    }
}

/// What the board reads from the settings frame (`0x01`). Its layout is the
/// same for 24S and 32S firmware (syssi/esphome-jk-bms).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Settings {
    /// The balancer switch ([`REG_BALANCER`]).
    pub balancer_on: bool,
}

impl Settings {
    pub fn parse(frame: Frame<'_>) -> Option<Self> {
        if frame.kind() != FRAME_SETTINGS {
            return None;
        }
        Some(Self {
            balancer_on: frame.raw.le32_at(126)? != 0,
        })
    }

    pub fn apply(&self, state: &mut BatteryState) {
        state.balancer_enabled = Some(self.balancer_on);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_frames_match_known_bytes() {
        // From esphome-jk-bms / aiobmsble traffic logs.
        assert_eq!(
            request(CMD_DEVICE_INFO),
            [
                0xAA, 0x55, 0x90, 0xEB, 0x97, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0x00, 0x00, 0x00, 0x11
            ]
        );
        assert_eq!(request(CMD_CELL_INFO)[19], 0x10);
    }

    #[test]
    fn switch_writes_carry_a_four_byte_value() {
        assert_eq!(
            write_request(REG_CHARGING, 1),
            [
                0xAA, 0x55, 0x90, 0xEB, 0x1D, 0x04, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0x00, 0x00, 0x00, 0x9C
            ]
        );
        let off = write_request(REG_DISCHARGING, 0);
        assert_eq!((off[4], off[5], off[6], off[19]), (0x1E, 0x04, 0x00, 0x9C));
        // An acknowledgement in the notification stream is not a frame.
        let mut asm = Assembler::new();
        let mut frames = 0;
        asm.push(&write_request(REG_CHARGING, 1), |_| frames += 1);
        assert_eq!(frames, 0);
    }

    #[test]
    fn software_major() {
        let mut info = DeviceInfo {
            model: String::new(),
            hardware_version: String::new(),
            software_version: String::new(),
            name: String::new(),
            serial: String::new(),
        };
        for (sw, major, layout) in [
            ("11.48", Some(11), Some(Layout::Jk02_32S)),
            ("10.07D30", Some(10), Some(Layout::Jk02_24S)),
            ("V19.05", Some(19), Some(Layout::Jk02_32S)),
            ("", None, None),
        ] {
            info.software_version = String::try_from(sw).unwrap();
            assert_eq!(info.software_major(), major, "{sw}");
            assert_eq!(info.layout_hint(), layout, "{sw}");
        }
    }

    /// Eight cells at 3.3 V in the 24-cell layout, with `mask` as the cells
    /// switched on.
    fn cell_info_24s(mask: u32) -> [u8; FRAME_LEN] {
        let mut d = [0u8; FRAME_LEN];
        for cell in 0..8 {
            d[6 + 2 * cell..8 + 2 * cell].copy_from_slice(&3300u16.to_le_bytes());
        }
        d[54..58].copy_from_slice(&mask.to_le_bytes());
        d[118..122].copy_from_slice(&26_400u32.to_le_bytes());
        d
    }

    #[test]
    fn a_cell_past_the_layout_is_not_plausible() {
        assert!(Layout::Jk02_24S.plausible(&cell_info_24s(0xFF)));
        // Cell 25 of 24: the check let exactly this bit through.
        assert!(!Layout::Jk02_24S.plausible(&cell_info_24s(0xFF | 1 << 24)));
        assert!(!Layout::Jk02_24S.plausible(&cell_info_24s(0xFF | 1 << 31)));
        assert!(!Layout::Jk02_24S.plausible(&cell_info_24s(0)));
    }
}
