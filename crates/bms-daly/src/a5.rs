//! The older Daly UART protocol: fixed 13-byte `A5` frames.
//!
//! Pre-"smart BMS" Daly boards (and many smart ones, on their UART port)
//! answer this protocol at 9600 8N1. Layouts follow Daly's "RS485 + UART
//! protocol" document as implemented by ESPHome's `daly_bms`,
//! python-daly-bms and dbus-serialbattery. No capture from a real board was
//! available; the tests use frames built from that layout.
//!
//! Frame: `A5 <addr> <id> 08 <8 data bytes> <sum8>`, the checksum being the
//! low byte of the sum of the first 12 bytes. Requests carry the host's
//! address ([`HOST_ADDRS`]), answers the BMS's (`0x01`).
//!
//! | Id | Answer |
//! |---|---|
//! | `0x50` | rated capacity (mAh, u32), nominal cell voltage |
//! | `0x90` | pack voltage (0.1 V), current (0.1 A, offset 30000, above it = discharging), SoC (0.1 %) |
//! | `0x93` | state, charge FET, discharge FET, life, remaining capacity (mAh, u32) |
//! | `0x94` | cell count, sensor count, charger, load, DIO, cycles (u16) |
//! | `0x95` | cell voltages: one frame per three cells, numbered from 1 |
//! | `0x96` | temperatures (°C + 40): one frame per seven sensors, numbered from 1 |
//!
//! Writes: `0xD9` switches the discharge FET, `0xDA` the charge FET; data
//! byte 0 is `1` for on, `0` for off, and the answer echoes it
//! (dbus-serialbattery, python-daly-bms).

use bms_core::{BatteryState, DeciCelsius, MAX_CELLS, MAX_TEMPS};
use checked_bytes::ReadBytes;

pub const START: u8 = 0xA5;
pub const FRAME_LEN: usize = 13;
/// Data bytes in every frame.
const DATA_LEN: u8 = 8;
/// The BMS's own address, in its answers.
pub const BMS_ADDR: u8 = 0x01;
/// Host addresses boards answer: `0x80` (the Bluetooth module's, ESPHome's
/// default) and `0x40` (Daly's PC software). Some boards answer only one.
pub const HOST_ADDRS: [u8; 2] = [0x80, 0x40];
pub const CELLS_PER_FRAME: usize = 3;
pub const TEMPS_PER_FRAME: usize = 7;
const CURRENT_OFFSET: i32 = 30_000;
const TEMP_OFFSET: i16 = 40;

/// Data ids this crate reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum DataId {
    Rated = 0x50,
    Soc = 0x90,
    Mos = 0x93,
    Status = 0x94,
    Cells = 0x95,
    Temps = 0x96,
}

/// Low byte of the sum of the 12 bytes before it: the last byte of a frame.
pub use checked_bytes::sum8;

/// A read request from host address `addr`.
pub fn request(addr: u8, id: DataId) -> [u8; FRAME_LEN] {
    let mut f = [0u8; FRAME_LEN];
    f[0] = START;
    f[1] = addr;
    f[2] = id as u8;
    f[3] = DATA_LEN;
    f[12] = sum8(&f[..12]);
    f
}

/// Switches the discharge FET.
pub const ID_DISCHARGE_MOS: u8 = 0xD9;
/// Switches the charge FET.
pub const ID_CHARGE_MOS: u8 = 0xDA;

/// The write that turns the charge (`charge = true`) or the discharge FET
/// on or off, from host address `addr`.
pub fn mos_request(addr: u8, charge: bool, on: bool) -> [u8; FRAME_LEN] {
    let mut f = [0u8; FRAME_LEN];
    f[0] = START;
    f[1] = addr;
    f[2] = if charge {
        ID_CHARGE_MOS
    } else {
        ID_DISCHARGE_MOS
    };
    f[3] = DATA_LEN;
    f[4] = on as u8;
    f[12] = sum8(&f[..12]);
    f
}

/// One checksum-valid answer from the BMS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Frame {
    pub id: u8,
    pub data: [u8; DATA_LEN as usize],
}

/// Finds answer frames in a byte stream. Noise, corrupt frames and echoed
/// requests are skipped.
#[derive(Debug, Default)]
pub struct Reader {
    buf: [u8; FRAME_LEN],
    len: usize,
}

impl Reader {
    pub const fn new() -> Self {
        Self {
            buf: [0; FRAME_LEN],
            len: 0,
        }
    }

    pub fn reset(&mut self) {
        self.len = 0;
    }

    pub fn push(&mut self, data: &[u8], mut on_frame: impl FnMut(Frame)) {
        for &b in data {
            if self.len == 0 && b != START {
                continue;
            }
            if let Some(slot) = self.buf.get_mut(self.len) {
                *slot = b;
                self.len += 1;
            }
            if self.len < FRAME_LEN {
                continue;
            }
            let f = self.buf;
            let valid = f[1] == BMS_ADDR && f[3] == DATA_LEN && sum8(&f[..12]) == f[12];
            if valid {
                let mut data = [0u8; DATA_LEN as usize];
                data.copy_from_slice(&f[4..12]);
                on_frame(Frame { id: f[2], data });
                self.len = 0;
            } else {
                // Resync: the frame may start at a later `A5` in the buffer.
                let next = f.iter().skip(1).position(|&b| b == START);
                match next {
                    Some(i) => {
                        let from = i + 1;
                        self.buf.copy_within(from.., 0);
                        self.len = FRAME_LEN - from;
                    }
                    None => self.len = 0,
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Soc {
    voltage_mv: u32,
    current_ma: i32,
    soc_permille: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Mos {
    charge_fet_on: bool,
    discharge_fet_on: bool,
    remaining_mah: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Counts {
    cells: u8,
    sensors: u8,
    cycles: u16,
}

/// Collects the answers of one round of requests into a [`BatteryState`].
#[derive(Debug, Clone, Default)]
pub struct Cycle {
    soc: Option<Soc>,
    mos: Option<Mos>,
    counts: Option<Counts>,
    cell_mv: [u16; MAX_CELLS],
    /// Bit `n`: cell frame `n + 1` arrived.
    cell_frames: u16,
    temps: [i16; MAX_TEMPS],
    temp_frames: u8,
}

fn all_bits(n: usize) -> u16 {
    if n >= 16 { u16::MAX } else { (1u16 << n) - 1 }
}

/// Rated capacity from a `0x50` answer, if set.
pub fn parse_rated(f: &Frame) -> Option<u32> {
    let mah = f.data.be32_at(0)?;
    (f.id == DataId::Rated as u8 && mah > 0).then_some(mah)
}

impl Cycle {
    pub const fn new() -> Self {
        Self {
            soc: None,
            mos: None,
            counts: None,
            cell_mv: [0; MAX_CELLS],
            cell_frames: 0,
            temps: [0; MAX_TEMPS],
            temp_frames: 0,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Cell voltage frames the BMS sends (cells beyond [`MAX_CELLS`] are not
    /// read), known once the `0x94` answer arrived.
    fn cell_frames_needed(&self) -> Option<usize> {
        let c = self.counts?;
        Some((c.cells as usize).min(MAX_CELLS).div_ceil(CELLS_PER_FRAME))
    }

    fn temp_frames_needed(&self) -> Option<usize> {
        let c = self.counts?;
        Some(
            (c.sensors as usize)
                .min(MAX_TEMPS)
                .div_ceil(TEMPS_PER_FRAME),
        )
    }

    /// Takes one answer. `true` if it was the answer to `id`, or one of
    /// its frames.
    pub fn apply(&mut self, id: DataId, f: &Frame) -> bool {
        // Every offset read lies inside the frame's eight data bytes.
        f.id == id as u8 && self.read(id, &f.data).is_some()
    }

    fn read(&mut self, id: DataId, d: &[u8; DATA_LEN as usize]) -> Option<()> {
        match id {
            DataId::Rated => {}
            DataId::Soc => {
                let raw = d.be16_at(4)? as i32;
                self.soc = Some(Soc {
                    voltage_mv: d.be16_at(0)? as u32 * 100,
                    // Above the offset the pack discharges.
                    current_ma: (CURRENT_OFFSET - raw) * 100,
                    soc_permille: d.be16_at(6)?.min(1000),
                });
            }
            DataId::Mos => {
                self.mos = Some(Mos {
                    charge_fet_on: d[1] != 0,
                    discharge_fet_on: d[2] != 0,
                    remaining_mah: d.be32_at(4)?,
                })
            }
            DataId::Status => {
                self.counts = Some(Counts {
                    cells: d[0],
                    sensors: d[1],
                    cycles: d.be16_at(5)?,
                })
            }
            DataId::Cells => {
                let n = d[0] as usize;
                let Some(first) = n.checked_sub(1).map(|i| i * CELLS_PER_FRAME) else {
                    return Some(());
                };
                for k in 0..CELLS_PER_FRAME {
                    if let Some(c) = self.cell_mv.get_mut(first + k) {
                        *c = d.be16_at(1 + 2 * k)?;
                    }
                }
                if (1..=16).contains(&n) {
                    self.cell_frames |= 1 << (n - 1);
                }
            }
            DataId::Temps => {
                let n = d[0] as usize;
                let Some(first) = n.checked_sub(1).map(|i| i * TEMPS_PER_FRAME) else {
                    return Some(());
                };
                for k in 0..TEMPS_PER_FRAME {
                    if let Some(t) = self.temps.get_mut(first + k) {
                        *t = d.u8_at(1 + k)? as i16 - TEMP_OFFSET;
                    }
                }
                if (1..=8).contains(&n) {
                    self.temp_frames |= 1 << (n - 1);
                }
            }
        }
        Some(())
    }

    /// Whether the answer to `id` is complete. Cell voltages and
    /// temperatures need the `0x94` answer first, to know how many frames
    /// come.
    pub fn complete(&self, id: DataId) -> bool {
        match id {
            DataId::Rated => false,
            DataId::Soc => self.soc.is_some(),
            DataId::Mos => self.mos.is_some(),
            DataId::Status => self.counts.is_some(),
            DataId::Cells => self
                .cell_frames_needed()
                .is_some_and(|n| self.cell_frames & all_bits(n) == all_bits(n)),
            DataId::Temps => self
                .temp_frames_needed()
                .is_some_and(|n| self.temp_frames as u16 & all_bits(n) == all_bits(n)),
        }
    }

    /// Whether the BMS reports any temperature sensor (else `0x96` is skipped).
    pub fn has_sensors(&self) -> bool {
        self.counts.is_some_and(|c| c.sensors > 0)
    }

    /// The pack state, once every answer is in. `None` for packs with more
    /// cells than [`MAX_CELLS`], as over Bluetooth.
    pub fn state(&self, rated_mah: Option<u32>) -> Option<BatteryState> {
        let (soc, mos, counts) = (self.soc?, self.mos?, self.counts?);
        let cells = counts.cells as usize;
        if cells == 0 || cells > MAX_CELLS || !self.complete(DataId::Cells) {
            return None;
        }
        if self.has_sensors() && !self.complete(DataId::Temps) {
            return None;
        }
        let full = match rated_mah.filter(|&m| m > 0) {
            Some(m) => m,
            None if soc.soc_permille > 0 => (mos.remaining_mah as u64 * 1000
                / soc.soc_permille as u64)
                .try_into()
                .unwrap_or(u32::MAX),
            None => 0,
        };
        let sensors = (counts.sensors as usize).min(MAX_TEMPS);
        Some(BatteryState {
            voltage_mv: soc.voltage_mv,
            current_ma: soc.current_ma,
            remaining_mah: mos.remaining_mah,
            full_charge_mah: full,
            design_mah: rated_mah.unwrap_or(full),
            soc_percent: ((soc.soc_permille + 5) / 10).min(100) as u8,
            cycle_count: counts.cycles,
            charge_fet_on: mos.charge_fet_on,
            discharge_fet_on: mos.discharge_fet_on,
            cell_mv: self.cell_mv.iter().take(cells).copied().collect(),
            temperatures: self
                .temps
                .iter()
                .take(sensors)
                .map(|&c| DeciCelsius(c * 10))
                .collect(),
            ..Default::default()
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    extern crate std;
    use std::vec::Vec as StdVec;

    use super::*;

    /// An answer frame as the BMS sends it.
    pub(crate) fn answer(id: u8, data: [u8; 8]) -> [u8; FRAME_LEN] {
        let mut f = [0u8; FRAME_LEN];
        f[0] = START;
        f[1] = BMS_ADDR;
        f[2] = id;
        f[3] = 8;
        f[4..12].copy_from_slice(&data);
        f[12] = sum8(&f[..12]);
        f
    }

    fn frames(bytes: &[u8]) -> StdVec<Frame> {
        let mut r = Reader::new();
        let mut out = StdVec::new();
        r.push(bytes, |f| out.push(f));
        out
    }

    #[test]
    fn mos_writes() {
        assert_eq!(
            mos_request(0x40, false, false),
            [0xA5, 0x40, 0xD9, 0x08, 0, 0, 0, 0, 0, 0, 0, 0, 0xC6]
        );
        let on = mos_request(0x80, true, true);
        assert_eq!((on[2], on[4], on[12]), (0xDA, 1, 0x08));
    }

    #[test]
    fn request_matches_the_documented_example() {
        // Daly's protocol document: A5 40 90 08 00.. 7D.
        assert_eq!(
            request(0x40, DataId::Soc),
            [0xA5, 0x40, 0x90, 0x08, 0, 0, 0, 0, 0, 0, 0, 0, 0x7D]
        );
        assert_eq!(request(0x80, DataId::Soc)[12], 0xBD);
    }

    #[test]
    fn reader_skips_noise_echoes_and_bad_checksums() {
        let good = answer(0x90, [1, 2, 3, 4, 5, 6, 7, 8]);
        let mut bad = good;
        bad[12] ^= 1;
        let mut stream = StdVec::new();
        stream.extend_from_slice(&[0x00, 0xA5, 0x13]);
        // Our own request, echoed by a half-duplex adapter.
        stream.extend_from_slice(&request(0x80, DataId::Soc));
        stream.extend_from_slice(&bad);
        stream.extend_from_slice(&good);
        let got = frames(&stream);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].data, [1, 2, 3, 4, 5, 6, 7, 8]);
        // Split anywhere.
        let mut r = Reader::new();
        let mut n = 0;
        for chunk in stream.chunks(5) {
            r.push(chunk, |_| n += 1);
        }
        assert_eq!(n, 1);
    }

    #[test]
    fn reader_survives_any_bytes() {
        let mut r = Reader::new();
        let junk: StdVec<u8> = (0..2000u32).map(|i| (i * 37 % 251) as u8 | 0x01).collect();
        r.push(&junk, |_| {});
        r.push(&[0xA5; 40], |_| {});
    }

    /// A 7-cell pack with two sensors, discharging at 2.5 A.
    pub(crate) fn pack_frames() -> StdVec<[u8; FRAME_LEN]> {
        std::vec![
            // 26.3 V, current 30025 = 2.5 A discharging, 78.4 %.
            answer(0x90, [0x01, 0x07, 0, 0, 0x75, 0x49, 0x03, 0x10]),
            // discharging, both FETs on, life 5, 15 680 mAh.
            answer(0x93, [2, 1, 1, 5, 0, 0, 0x3D, 0x40]),
            // 7 cells, 2 sensors, charger off, load on, DIO 0, 42 cycles.
            answer(0x94, [7, 2, 0, 1, 0, 0, 42, 0]),
            answer(0x95, [1, 0x0E, 0xD8, 0x0E, 0xD9, 0x0E, 0xDA, 0]),
            answer(0x95, [2, 0x0E, 0xDB, 0x0E, 0xDC, 0x0E, 0xDD, 0]),
            answer(0x95, [3, 0x0E, 0xDE, 0, 0, 0, 0, 0]),
            answer(0x96, [1, 65, 63, 0, 0, 0, 0, 0]),
        ]
    }

    #[test]
    fn cycle_builds_the_state() {
        let mut c = Cycle::new();
        for (id, f) in [
            DataId::Soc,
            DataId::Mos,
            DataId::Status,
            DataId::Cells,
            DataId::Cells,
            DataId::Cells,
            DataId::Temps,
        ]
        .into_iter()
        .zip(pack_frames())
        {
            assert!(!c.complete(id));
            let got = frames(&f);
            assert!(c.apply(id, &got[0]));
        }
        assert!(c.complete(DataId::Cells) && c.complete(DataId::Temps));
        let s = c.state(None).unwrap();
        assert_eq!(s.voltage_mv, 26_300);
        assert_eq!(s.current_ma, -2_500);
        assert_eq!(s.soc_percent, 78);
        assert_eq!(s.remaining_mah, 15_680);
        assert_eq!(s.full_charge_mah, 20_000);
        assert_eq!(s.cycle_count, 42);
        assert!(s.charge_fet_on && s.discharge_fet_on);
        assert_eq!(
            s.cell_mv.as_slice(),
            &[3800, 3801, 3802, 3803, 3804, 3805, 3806]
        );
        assert_eq!(
            s.temperatures.as_slice(),
            &[DeciCelsius(250), DeciCelsius(230)]
        );
        let rated = c.state(Some(20_500)).unwrap();
        assert_eq!((rated.full_charge_mah, rated.design_mah), (20_500, 20_500));
    }

    #[test]
    fn charging_current_is_positive() {
        let mut c = Cycle::new();
        let f = frames(&answer(0x90, [0, 0, 0, 0, 0x74, 0x68, 0, 0]));
        c.apply(DataId::Soc, &f[0]);
        assert_eq!(c.soc.unwrap().current_ma, 20_000);
    }

    #[test]
    fn cycle_waits_for_every_cell_frame() {
        let mut c = Cycle::new();
        let all = pack_frames();
        for (id, f) in [(DataId::Soc, 0), (DataId::Mos, 1), (DataId::Status, 2)] {
            c.apply(id, &frames(&all[f])[0]);
        }
        c.apply(DataId::Cells, &frames(&all[3])[0]);
        c.apply(DataId::Cells, &frames(&all[5])[0]);
        assert!(!c.complete(DataId::Cells));
        assert_eq!(c.state(None), None);
        // A frame for another id doesn't count.
        assert!(!c.apply(DataId::Cells, &frames(&all[6])[0]));
        c.apply(DataId::Cells, &frames(&all[4])[0]);
        assert!(c.complete(DataId::Cells));
    }

    #[test]
    fn hostile_counts_and_frame_numbers() {
        let mut c = Cycle::new();
        c.apply(
            DataId::Status,
            &frames(&answer(0x94, [255, 255, 0, 0, 0, 255, 255, 0]))[0],
        );
        for n in [0u8, 1, 16, 17, 200, 255] {
            c.apply(
                DataId::Cells,
                &frames(&answer(0x95, [n, 1, 2, 3, 4, 5, 6, 7]))[0],
            );
            c.apply(
                DataId::Temps,
                &frames(&answer(0x96, [n, 1, 2, 3, 4, 5, 6, 7]))[0],
            );
        }
        c.apply(DataId::Soc, &frames(&answer(0x90, [255; 8]))[0]);
        c.apply(DataId::Mos, &frames(&answer(0x93, [255; 8]))[0]);
        // More cells than we can show: refused, not truncated.
        assert_eq!(c.state(None), None);
        assert_eq!(parse_rated(&frames(&answer(0x50, [0; 8]))[0]), None);
        assert_eq!(
            parse_rated(&frames(&answer(0x50, [0, 0, 0x4E, 0x20, 0, 0, 0x0C, 0xE4]))[0]),
            Some(20_000)
        );
    }

    #[test]
    fn garbage_never_panics() {
        const IDS: [DataId; 6] = [
            DataId::Rated,
            DataId::Soc,
            DataId::Mos,
            DataId::Status,
            DataId::Cells,
            DataId::Temps,
        ];
        let valid = pack_frames();
        let valid: StdVec<&[u8]> = valid.iter().map(|f| f.as_slice()).collect();
        checked_bytes::garbage::feed(&valid, |input| {
            let mut cycle = Cycle::new();
            let mut take = |f: Frame| {
                for id in IDS {
                    cycle.apply(id, &f);
                    let _ = cycle.complete(id);
                }
                let _ = parse_rated(&f);
                let _ = cycle.state(None);
                let _ = cycle.state(Some(1));
            };
            let mut reader = Reader::new();
            reader.push(input, &mut take);
            // The data of a frame whose checksum happened to hold, as an
            // answer to each request.
            if let Some(&data) = input.first_chunk() {
                for id in IDS {
                    take(Frame { id: id as u8, data });
                }
            }
        });
    }
}
