//! BLE discovery and pairing logic for plug-and-play BMS support.
//!
//! Nothing here touches a radio: the firmware feeds raw advertising data in
//! and gets decisions out, so the logic is tested on the host.
//!
//! - [`Candidates`] collects advertisements (and scan responses) during a
//!   discovery scan and ranks the devices that look like a supported BMS.
//! - [`Pairing`] is the record the firmware stores in flash once a BMS has
//!   answered, so later boots go straight to that device.
//!
//! How BMSes are recognised (from the advertisement matchers in
//! patman15/aiobmsble and syssi's esphome components):
//!
//! | BMS | Advertisement |
//! |---|---|
//! | JK | service UUID `0xFFE0` and manufacturer ID `0x0B65` or `0x4B4A`, or a name starting with `JK` |
//! | ANT | service UUID `0xFFE0` and a name like `ANT-BLE…` or `ANT@BLE…` |
//! | Daly | a name starting with `DL-`, or one of Daly's manufacturer IDs with `DL` or `JHB` in its data |
//! | JBD / Xiaoxiang | 16-bit service UUID `0xFF00`, unless the name belongs to another BMS that uses it (Seplos V2 `BP00…`–`BP29…`, TianPower `TP_…`) |
//!
//! Service UUIDs alone are not enough: cheap HM-10 style UART modules use
//! `0xFFE0` too, and other BMS brands reuse `0xFF00` and `0xFFF0`, so names
//! and manufacturer data decide.
//! The firmware still confirms the guess by finding the GATT service and
//! getting a valid protocol answer before it saves a pairing.
#![no_std]

use heapless::{String, Vec};

/// Which protocol a BMS speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum BmsKind {
    Jbd = 1,
    Jk = 2,
    Daly = 3,
    Ant = 4,
}

impl BmsKind {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Jbd),
            2 => Some(Self::Jk),
            3 => Some(Self::Daly),
            4 => Some(Self::Ant),
            _ => None,
        }
    }

    /// Primary GATT service carrying the BMS protocol.
    pub const fn service_uuid(self) -> u16 {
        match self {
            Self::Jbd => bms_jbd::SERVICE_UUID,
            Self::Jk => bms_jk::SERVICE_UUID,
            Self::Daly => bms_daly::SERVICE_UUID,
            Self::Ant => bms_ant::SERVICE_UUID,
        }
    }

    /// Characteristic that sends notifications.
    pub const fn notify_uuid(self) -> u16 {
        match self {
            Self::Jbd => bms_jbd::NOTIFY_UUID,
            Self::Jk => bms_jk::CHARACTERISTIC_UUID,
            Self::Daly => bms_daly::NOTIFY_UUID,
            Self::Ant => bms_ant::CHARACTERISTIC_UUID,
        }
    }

    /// Characteristic that takes requests.
    pub const fn write_uuid(self) -> u16 {
        match self {
            Self::Jbd => bms_jbd::WRITE_UUID,
            Self::Jk => bms_jk::CHARACTERISTIC_UUID,
            Self::Daly => bms_daly::WRITE_UUID,
            Self::Ant => bms_ant::CHARACTERISTIC_UUID,
        }
    }

    /// Whether the BMS can be password protected against reading. Only JBD
    /// is; JK, Daly and ANT ask for a password only to change settings.
    pub const fn uses_pin(self) -> bool {
        matches!(self, Self::Jbd)
    }
}

// AD types (Bluetooth Core Supplement, Part A).
const AD_UUID16_INCOMPLETE: u8 = 0x02;
const AD_UUID16_COMPLETE: u8 = 0x03;
const AD_UUID128_INCOMPLETE: u8 = 0x06;
const AD_UUID128_COMPLETE: u8 = 0x07;
const AD_NAME_SHORT: u8 = 0x08;
const AD_NAME_COMPLETE: u8 = 0x09;
const AD_MANUFACTURER: u8 = 0xFF;

/// Bluetooth base UUID `0000xxxx-0000-1000-8000-00805F9B34FB`, little-endian,
/// with the 16-bit part (bytes 12..14) zeroed.
const BASE_UUID_LE: [u8; 16] = [
    0xFB, 0x34, 0x9B, 0x5F, 0x80, 0x00, 0x00, 0x80, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

/// Iterates the `(type, payload)` AD structures in advertising data.
/// Stops at the first malformed entry.
pub fn ad_structures(mut data: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    core::iter::from_fn(move || {
        loop {
            let (&len, rest) = data.split_first()?;
            let len = len as usize;
            if len == 0 {
                // Zero-length entries are padding.
                data = rest;
                continue;
            }
            if rest.len() < len {
                data = &[];
                return None;
            }
            let (entry, tail) = rest.split_at(len);
            data = tail;
            return Some((entry[0], &entry[1..]));
        }
    })
}

/// What we learned about one device from its advertisements.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct AdvSummary {
    pub has_jbd_service: bool,
    pub has_jk_service: bool,
    pub has_jk_manufacturer: bool,
    /// One of Daly's manufacturer IDs, with Daly's marker in its data.
    pub has_daly_manufacturer: bool,
    pub name: String<32>,
}

impl AdvSummary {
    /// Merges one advertisement or scan response.
    pub fn merge(&mut self, data: &[u8]) {
        for (ty, payload) in ad_structures(data) {
            match ty {
                AD_UUID16_INCOMPLETE | AD_UUID16_COMPLETE => {
                    for &u in payload.as_chunks::<2>().0 {
                        self.add_service(u16::from_le_bytes(u));
                    }
                }
                AD_UUID128_INCOMPLETE | AD_UUID128_COMPLETE => {
                    for &u in payload.as_chunks::<16>().0 {
                        let mut base = u;
                        let short = u16::from_le_bytes([base[12], base[13]]);
                        base[12] = 0;
                        base[13] = 0;
                        if base == BASE_UUID_LE {
                            self.add_service(short);
                        }
                    }
                }
                AD_NAME_SHORT | AD_NAME_COMPLETE => {
                    // A complete name replaces a shortened one.
                    if ty == AD_NAME_COMPLETE || self.name.is_empty() {
                        self.name.clear();
                        for &b in payload {
                            let c = if b.is_ascii_graphic() || b == b' ' {
                                b as char
                            } else {
                                '?'
                            };
                            if self.name.push(c).is_err() {
                                break;
                            }
                        }
                    }
                }
                AD_MANUFACTURER if payload.len() >= 2 => {
                    let id = u16::from_le_bytes([payload[0], payload[1]]);
                    if bms_jk::MANUFACTURER_IDS.contains(&id) {
                        self.has_jk_manufacturer = true;
                    }
                    let data = &payload[2..];
                    if bms_daly::MANUFACTURER_IDS.contains(&id)
                        && bms_daly::MANUFACTURER_MARKERS
                            .iter()
                            .any(|m| data.windows(m.len()).any(|w| w == *m))
                    {
                        self.has_daly_manufacturer = true;
                    }
                }
                _ => {}
            }
        }
    }

    fn add_service(&mut self, uuid: u16) {
        match uuid {
            bms_jbd::SERVICE_UUID => self.has_jbd_service = true,
            bms_jk::SERVICE_UUID => self.has_jk_service = true,
            _ => {}
        }
    }

    /// Which BMS this device most likely is, if any.
    pub fn classify(&self) -> Option<BmsKind> {
        let name = self.name.as_bytes();
        let jk_name = name.get(..2).is_some_and(|p| p.eq_ignore_ascii_case(b"JK"));
        if self.has_jk_service && (self.has_jk_manufacturer || jk_name) {
            return Some(BmsKind::Jk);
        }
        if self.has_jk_service && is_ant_name(name) {
            return Some(BmsKind::Ant);
        }
        if name.starts_with(bms_daly::NAME_PREFIX) || self.has_daly_manufacturer {
            return Some(BmsKind::Daly);
        }
        if self.has_jbd_service && !is_other_ff00_name(name) {
            return Some(BmsKind::Jbd);
        }
        None
    }
}

/// `ANT-BLE…`, `ANT@BLE…` and similar: aiobmsble matches `ANT?BLE`.
fn is_ant_name(name: &[u8]) -> bool {
    name.len() >= 7 && name.starts_with(b"ANT") && &name[4..7] == b"BLE"
}

/// Names of BMSes that advertise the JBD service `0xFF00` but speak another
/// protocol: Seplos V2 (`BP` and two digits, the first 0 to 2) and TianPower
/// (`TP_`).
fn is_other_ff00_name(name: &[u8]) -> bool {
    let seplos = matches!(name, [b'B', b'P', b'0'..=b'2', b'0'..=b'9', ..]);
    seplos || name.starts_with(b"TP_")
}

/// A BLE device address as it appears on air (little-endian byte order).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Addr {
    pub bytes: [u8; 6],
    /// Random (static or private) rather than public address.
    pub random: bool,
}

impl Addr {
    /// The address as people write it (`A4:C1:..`): on-air bytes reversed.
    pub fn display(&self) -> [u8; 6] {
        let mut b = self.bytes;
        b.reverse();
        b
    }
}

/// One device seen during discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Candidate {
    pub addr: Addr,
    /// Strongest RSSI seen, in dBm.
    pub rssi: i8,
    pub summary: AdvSummary,
}

/// Devices seen during a discovery scan.
///
/// Only connectable devices are tracked. When the table is full, devices that
/// don't look like a BMS make room for new ones.
#[derive(Debug, Default)]
pub struct Candidates<const N: usize> {
    seen: Vec<Candidate, N>,
}

impl<const N: usize> Candidates<N> {
    pub const fn new() -> Self {
        Self { seen: Vec::new() }
    }

    pub fn clear(&mut self) {
        self.seen.clear();
    }

    /// Records one advertising report.
    pub fn observe(&mut self, addr: Addr, rssi: i8, data: &[u8]) {
        if let Some(c) = self.seen.iter_mut().find(|c| c.addr == addr) {
            c.rssi = c.rssi.max(rssi);
            c.summary.merge(data);
            return;
        }
        let mut summary = AdvSummary::default();
        summary.merge(data);
        let candidate = Candidate {
            addr,
            rssi,
            summary,
        };
        if self.seen.is_full() {
            // Evict a device that isn't (yet) recognised as a BMS. Its scan
            // response may still arrive, but a full table means a busy
            // environment and we favour devices we already recognise.
            match self
                .seen
                .iter()
                .position(|c| c.summary.classify().is_none())
            {
                Some(i) => {
                    self.seen.swap_remove(i);
                }
                None => return,
            }
        }
        let _ = self.seen.push(candidate);
    }

    /// Recognised BMSes, strongest signal first (the BMS in the same pack is
    /// usually the closest one).
    pub fn ranked(&self) -> Vec<(Addr, BmsKind, i8), N> {
        self.ranked_by(|_, _| true)
    }

    /// Like [`ranked`](Self::ranked), keeping only devices `keep` accepts.
    pub fn ranked_by(
        &self,
        mut keep: impl FnMut(&Candidate, BmsKind) -> bool,
    ) -> Vec<(Addr, BmsKind, i8), N> {
        let mut out: Vec<(Addr, BmsKind, i8), N> = self
            .seen
            .iter()
            .filter_map(|c| {
                let kind = c.summary.classify()?;
                keep(c, kind).then_some((c.addr, kind, c.rssi))
            })
            .collect();
        out.sort_unstable_by_key(|c| core::cmp::Reverse(c.2));
        out
    }

    pub fn get(&self, addr: Addr) -> Option<&Candidate> {
        self.seen.iter().find(|c| c.addr == addr)
    }
}

/// Longest PIN stored with a pairing.
pub const MAX_PIN_LEN: usize = 16;
pub type Pin = String<MAX_PIN_LEN>;

/// The BMS this device is paired with, as stored in flash.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Pairing {
    pub kind: BmsKind,
    pub addr: Addr,
    /// The PIN that unlocked the BMS, if it needed one.
    pub pin: Option<Pin>,
}

impl Pairing {
    /// Size of the stored record (a multiple of the flash write size).
    pub const LEN: usize = 32;
    const MAGIC: [u8; 4] = *b"BMSP";
    const VERSION: u8 = 2;
    /// Version 1 records (16 bytes, no PIN) are still read.
    const V1_LEN: usize = 16;

    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let mut b = [0u8; Self::LEN];
        b[..4].copy_from_slice(&Self::MAGIC);
        b[4] = Self::VERSION;
        b[5] = self.kind as u8;
        b[6] = self.addr.random as u8;
        b[7..13].copy_from_slice(&self.addr.bytes);
        if let Some(pin) = &self.pin {
            b[13] = pin.len() as u8;
            b[14..14 + pin.len()].copy_from_slice(pin.as_bytes());
        }
        let crc = crc16(&b[..30]);
        b[30..].copy_from_slice(&crc.to_le_bytes());
        b
    }

    /// Decodes a stored record. Erased flash (all `0xFF`), an unknown
    /// version or a bad checksum all read as "not paired".
    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        if b.len() < Self::V1_LEN || b[..4] != Self::MAGIC {
            return None;
        }
        let (crc_at, pin) = match b[4] {
            1 => (14, None),
            2 if b.len() >= Self::LEN => {
                let n = b[13] as usize;
                if n > MAX_PIN_LEN {
                    return None;
                }
                let pin = core::str::from_utf8(&b[14..14 + n]).ok()?;
                (30, (n > 0).then(|| Pin::try_from(pin).ok()).flatten())
            }
            _ => return None,
        };
        if crc16(&b[..crc_at]).to_le_bytes() != b[crc_at..crc_at + 2] {
            return None;
        }
        let mut bytes = [0u8; 6];
        bytes.copy_from_slice(&b[7..13]);
        Some(Self {
            kind: BmsKind::from_u8(b[5])?,
            addr: Addr {
                bytes,
                random: b[6] != 0,
            },
            pin,
        })
    }
}

/// CRC-16/CCITT-FALSE.
fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADDR_A: Addr = Addr {
        bytes: [1, 2, 3, 4, 5, 6],
        random: false,
    };
    const ADDR_B: Addr = Addr {
        bytes: [6, 5, 4, 3, 2, 1],
        random: true,
    };

    fn ad(entries: &[(u8, &[u8])]) -> std::vec::Vec<u8> {
        let mut v = std::vec::Vec::new();
        for (ty, payload) in entries {
            v.push(payload.len() as u8 + 1);
            v.push(*ty);
            v.extend_from_slice(payload);
        }
        v
    }

    extern crate std;

    #[test]
    fn crc_check_value() {
        assert_eq!(crc16(b"123456789"), 0x29B1);
    }

    #[test]
    fn jbd_by_service_uuid() {
        // Flags, 16-bit UUID list with 0xFF00, name in the scan response.
        let adv = ad(&[(0x01, &[0x06]), (AD_UUID16_COMPLETE, &[0x00, 0xFF])]);
        let rsp = ad(&[(AD_NAME_COMPLETE, b"SP04S034L4S200A")]);
        let mut s = AdvSummary::default();
        s.merge(&adv);
        assert_eq!(s.classify(), Some(BmsKind::Jbd));
        s.merge(&rsp);
        assert_eq!(s.name, "SP04S034L4S200A");
    }

    #[test]
    fn jbd_by_128_bit_uuid() {
        let mut uuid = BASE_UUID_LE;
        uuid[12] = 0x00;
        uuid[13] = 0xFF;
        let mut s = AdvSummary::default();
        s.merge(&ad(&[(AD_UUID128_COMPLETE, &uuid)]));
        assert_eq!(s.classify(), Some(BmsKind::Jbd));
    }

    #[test]
    fn jk_needs_more_than_ffe0() {
        let mut s = AdvSummary::default();
        s.merge(&ad(&[(AD_UUID16_COMPLETE, &[0xE0, 0xFF])]));
        assert_eq!(s.classify(), None, "an HM-10 module is not a BMS");

        let mut m = s.clone();
        m.merge(&ad(&[(AD_MANUFACTURER, &[0x65, 0x0B, 0x88, 0xA0])]));
        assert_eq!(m.classify(), Some(BmsKind::Jk));

        let mut n = s.clone();
        n.merge(&ad(&[(AD_NAME_COMPLETE, b"JK-B2A24S15P")]));
        assert_eq!(n.classify(), Some(BmsKind::Jk));

        let mut other = AdvSummary::default();
        other.merge(&ad(&[(AD_MANUFACTURER, &[0x4A, 0x4B])]));
        assert_eq!(
            other.classify(),
            None,
            "manufacturer ID alone is not enough"
        );
    }

    #[test]
    fn ff00_with_another_brands_name_is_not_jbd() {
        // Seplos V2 and TianPower advertise the JBD service but speak their
        // own protocol.
        for name in [&b"BP02"[..], b"BP21-0815", b"TP_12V100"] {
            let mut s = AdvSummary::default();
            s.merge(&ad(&[
                (AD_UUID16_COMPLETE, &[0x00, 0xFF]),
                (AD_NAME_COMPLETE, name),
            ]));
            assert_eq!(s.classify(), None, "{name:?}");
        }
        // Names that merely look similar stay JBD.
        for name in [&b"BP3"[..], b"BPX01", b"TP-1", b"SP04S034L4S200A"] {
            let mut s = AdvSummary::default();
            s.merge(&ad(&[
                (AD_UUID16_COMPLETE, &[0x00, 0xFF]),
                (AD_NAME_COMPLETE, name),
            ]));
            assert_eq!(s.classify(), Some(BmsKind::Jbd), "{name:?}");
        }
    }

    #[test]
    fn ant_by_name_and_ffe0() {
        // Advertisements from aiobmsble's test data.
        for name in [&b"ANT-BLE24C-001"[..], b"ANT@BLE24CBUB-1231\r"] {
            let mut s = AdvSummary::default();
            s.merge(&ad(&[
                (AD_UUID16_COMPLETE, &[0xE0, 0xFF]),
                (AD_NAME_COMPLETE, name),
                (AD_MANUFACTURER, &[0x13, 0x23, 0x88, 0xA0]),
            ]));
            assert_eq!(s.classify(), Some(BmsKind::Ant), "{name:?}");
        }
        let mut s = AdvSummary::default();
        s.merge(&ad(&[(AD_NAME_COMPLETE, b"ANT-BLE24C-001")]));
        assert_eq!(s.classify(), None, "the name alone is not enough");
    }

    #[test]
    fn daly_by_name_or_manufacturer_data() {
        // Advertisements from aiobmsble's test data.
        let mut s = AdvSummary::default();
        s.merge(&ad(&[(AD_NAME_COMPLETE, b"DL-40160901534C")]));
        assert_eq!(s.classify(), Some(BmsKind::Daly));

        let cases: [(&[u8], &[u8]); 3] = [
            (
                b"BT270-2",
                &[
                    0x02, 0x03, 0x16, 0x40, 0x17, 0x12, 0x01, 0x11, 0x97, 0x44, 0x4C,
                ],
            ),
            (
                b"Randomname",
                &[
                    0x04, 0x01, 0x01, 0x50, 0x18, 0x12, 0x01, 0xA4, 0x94, 0x4A, 0x48, 0x42,
                ],
            ),
            (
                b"MyName",
                &[
                    0x03, 0x03, 0x00, 0xB4, 0xC2, 0xE0, 0x00, 0x00, 0x00, 0x44, 0x4C, 0x00,
                ],
            ),
        ];
        for (name, mfr) in cases {
            let mut s = AdvSummary::default();
            s.merge(&ad(&[(AD_NAME_COMPLETE, name), (AD_MANUFACTURER, mfr)]));
            assert_eq!(s.classify(), Some(BmsKind::Daly), "{name:?}");
        }

        // The same company ID without Daly's marker is someone else.
        let mut s = AdvSummary::default();
        s.merge(&ad(&[(AD_MANUFACTURER, &[0x02, 0x03, 0x01, 0x02, 0x03])]));
        assert_eq!(s.classify(), None);
    }

    #[test]
    fn pairing_keeps_new_kinds() {
        for kind in [BmsKind::Daly, BmsKind::Ant] {
            let p = Pairing {
                kind,
                addr: ADDR_A,
                pin: None,
            };
            assert_eq!(Pairing::from_bytes(&p.to_bytes()), Some(p));
            assert!(!kind.uses_pin());
        }
        assert_eq!(BmsKind::from_u8(5), None);
    }

    #[test]
    fn malformed_ad_is_ignored() {
        let mut s = AdvSummary::default();
        s.merge(&[0x05, 0x03, 0x00]); // length runs past the end
        s.merge(&[0x00, 0x00, 0x03, 0x03, 0x00, 0xFF]); // padding, then valid
        assert_eq!(s.classify(), Some(BmsKind::Jbd));
    }

    #[test]
    fn complete_name_wins_over_short_name() {
        let mut s = AdvSummary::default();
        s.merge(&ad(&[(AD_NAME_COMPLETE, b"JK-full")]));
        s.merge(&ad(&[(AD_NAME_SHORT, b"x")]));
        assert_eq!(s.name, "JK-full");
    }

    #[test]
    fn ranks_by_rssi_and_skips_unknown_devices() {
        let mut c = Candidates::<4>::new();
        let jbd = ad(&[(AD_UUID16_COMPLETE, &[0x00, 0xFF])]);
        let jk = ad(&[
            (AD_UUID16_COMPLETE, &[0xE0, 0xFF]),
            (AD_MANUFACTURER, &[0x65, 0x0B]),
        ]);
        c.observe(ADDR_A, -80, &jbd);
        c.observe(ADDR_B, -60, &jk);
        c.observe(
            Addr {
                bytes: [9; 6],
                random: true,
            },
            -30,
            &[],
        );
        // Stronger reading of A later on.
        c.observe(ADDR_A, -50, &[]);
        let r = c.ranked();
        assert_eq!(r.len(), 2);
        assert_eq!(r[0], (ADDR_A, BmsKind::Jbd, -50));
        assert_eq!(r[1], (ADDR_B, BmsKind::Jk, -60));
    }

    #[test]
    fn full_table_evicts_unrecognised_devices() {
        let mut c = Candidates::<2>::new();
        let jbd = ad(&[(AD_UUID16_COMPLETE, &[0x00, 0xFF])]);
        c.observe(ADDR_A, -70, &jbd);
        c.observe(ADDR_B, -70, &[]);
        let third = Addr {
            bytes: [7; 6],
            random: false,
        };
        c.observe(third, -90, &jbd);
        assert_eq!(c.ranked().len(), 2);
        assert!(c.get(ADDR_B).is_none());
    }

    #[test]
    fn pairing_roundtrip() {
        let p = Pairing {
            kind: BmsKind::Jk,
            addr: ADDR_B,
            pin: None,
        };
        let b = p.to_bytes();
        assert_eq!(Pairing::from_bytes(&b), Some(p.clone()));
        assert_eq!(Pairing::from_bytes(&[0xFF; 32]), None);
        let mut bad = b;
        bad[8] ^= 1;
        assert_eq!(Pairing::from_bytes(&bad), None);
        assert_eq!(Pairing::from_bytes(&b[..10]), None);

        let with_pin = Pairing {
            pin: Some(Pin::try_from("123123").unwrap()),
            ..p
        };
        assert_eq!(Pairing::from_bytes(&with_pin.to_bytes()), Some(with_pin));
    }

    #[test]
    fn pairing_v1_still_reads() {
        // A record written by the first firmware release.
        let mut b = [0u8; 16];
        b[..4].copy_from_slice(b"BMSP");
        b[4] = 1;
        b[5] = 1;
        b[7..13].copy_from_slice(&ADDR_A.bytes);
        let crc = crc16(&b[..14]);
        b[14..].copy_from_slice(&crc.to_le_bytes());
        let p = Pairing::from_bytes(&b).unwrap();
        assert_eq!((p.kind, p.addr, p.pin), (BmsKind::Jbd, ADDR_A, None));
        assert_eq!(ADDR_A.display(), [6, 5, 4, 3, 2, 1]);
    }
}
