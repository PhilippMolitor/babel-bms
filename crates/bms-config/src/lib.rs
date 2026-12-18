//! The settings block baked into a firmware image.
//!
//! The firmware carries one 128-byte block in flash with:
//!
//! - up to [`MAX_PINS`] BLE PINs to try on a password-protected BMS, and
//! - an optional filter that says which BMS to pair with (protocol,
//!   advertised name, Bluetooth address).
//!
//! The block is written at build time (`cargo xtask uf2 --pin ..`) and can be
//! rewritten in a finished `.uf2` without rebuilding: [`find_in_uf2`] locates
//! it and [`patch_uf2`] replaces it. That is what the web tool does in the
//! browser.
//!
//! Layout (all offsets in bytes):
//!
//! | Offset | Size | Field |
//! |---|---|---|
//! | 0 | 8 | magic `BMSHIDCF` |
//! | 8 | 1 | format version (1) |
//! | 9 | 1 | BMS kind filter: 0 any, 1 JBD, 2 JK |
//! | 10 | 1 | number of PINs (0..=3) |
//! | 11 | 1 | flags: bit 0 = address filter set |
//! | 12 | 6 | Bluetooth address, display order (`A4:C1:..` = `A4 C1 ..`) |
//! | 18 | 1 | name filter length (0 = any name) |
//! | 19 | 1 | reserved (0) |
//! | 20 | 32 | name filter, UTF-8, zero padded |
//! | 52 | 3 × 16 | PINs, printable ASCII, zero padded |
//! | 100 | 26 | reserved (0) |
//! | 126 | 2 | CRC-16/CCITT-FALSE of bytes 0..126, little-endian |
//!
//! The block is 128-byte aligned in flash, so it never straddles a UF2
//! block (256-byte payloads).
#![no_std]

use heapless::{String, Vec};

pub const LEN: usize = 128;
pub const MAGIC: [u8; 8] = *b"BMSHIDCF";
pub const VERSION: u8 = 1;
pub const MAX_PINS: usize = 3;
pub const MAX_PIN_LEN: usize = 16;
pub const MAX_NAME_LEN: usize = 32;

const KIND: usize = 9;
const PIN_COUNT: usize = 10;
const FLAGS: usize = 11;
const MAC: usize = 12;
const NAME_LEN: usize = 18;
const NAME: usize = 20;
const PINS: usize = 52;
const CRC: usize = 126;
const FLAG_MAC: u8 = 1;

pub type Pin = String<MAX_PIN_LEN>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Error {
    /// Wrong magic, version or checksum.
    Invalid,
    TooManyPins,
    /// A PIN is empty, too long or not printable ASCII.
    BadPin,
    NameTooLong,
    /// The kind byte is not 0, 1 or 2.
    BadKind,
    /// The image holds no settings block (firmware too old?).
    NotFound,
    /// The image holds more than one settings block.
    Ambiguous,
    /// The data is not a UF2 file.
    NotUf2,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Error::Invalid => "settings block is corrupt",
            Error::TooManyPins => "at most 3 PINs",
            Error::BadPin => "PINs must be 1 to 16 printable ASCII characters",
            Error::NameTooLong => "the BMS name can be at most 32 bytes",
            Error::BadKind => "unknown BMS type",
            Error::NotFound => {
                "no settings block in this firmware (is it a bms-hid .uf2 from v0.2 or later?)"
            }
            Error::Ambiguous => "more than one settings block in this firmware",
            Error::NotUf2 => "not a UF2 file",
        })
    }
}

/// Which BMS to pair with. The default (all `None`/empty) pairs with the
/// strongest supported BMS in range.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Filter {
    /// 1 = JBD, 2 = JK (as `bms_ble::BmsKind`).
    pub kind: Option<u8>,
    /// Exact advertised name.
    pub name: String<MAX_NAME_LEN>,
    /// Bluetooth address in display order.
    pub mac: Option<[u8; 6]>,
}

impl Filter {
    pub fn is_empty(&self) -> bool {
        self.kind.is_none() && self.name.is_empty() && self.mac.is_none()
    }

    /// Whether a device passes the filter. `name` is `None` when the
    /// advertisement had no name; that only passes without a name filter.
    pub fn matches(&self, kind: u8, mac: [u8; 6], name: Option<&str>) -> bool {
        self.kind.is_none_or(|k| k == kind)
            && self.mac.is_none_or(|m| m == mac)
            && (self.name.is_empty() || name == Some(self.name.as_str()))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Config {
    /// PINs to try, in order.
    pub pins: Vec<Pin, MAX_PINS>,
    pub filter: Filter,
}

/// Checks a PIN typed by a person.
pub fn valid_pin(pin: &str) -> bool {
    (1..=MAX_PIN_LEN).contains(&pin.len()) && pin.bytes().all(|b| b.is_ascii_graphic())
}

impl Config {
    /// Builds a config from PIN strings, validating them.
    pub fn with_pins<'a>(pins: impl IntoIterator<Item = &'a str>) -> Result<Self, Error> {
        let mut c = Self::default();
        for p in pins {
            c.add_pin(p)?;
        }
        Ok(c)
    }

    pub fn add_pin(&mut self, pin: &str) -> Result<(), Error> {
        if !valid_pin(pin) {
            return Err(Error::BadPin);
        }
        let p = Pin::try_from(pin).map_err(|_| Error::BadPin)?;
        self.pins.push(p).map_err(|_| Error::TooManyPins)
    }

    pub fn set_name(&mut self, name: &str) -> Result<(), Error> {
        self.filter.name = String::try_from(name).map_err(|_| Error::NameTooLong)?;
        Ok(())
    }

    pub fn encode(&self) -> Result<[u8; LEN], Error> {
        let mut b = [0u8; LEN];
        b[..8].copy_from_slice(&MAGIC);
        b[8] = VERSION;
        b[KIND] = match self.filter.kind {
            None => 0,
            Some(k @ 1..=2) => k,
            Some(_) => return Err(Error::BadKind),
        };
        b[PIN_COUNT] = self.pins.len() as u8;
        if let Some(mac) = self.filter.mac {
            b[FLAGS] |= FLAG_MAC;
            b[MAC..MAC + 6].copy_from_slice(&mac);
        }
        let name = self.filter.name.as_bytes();
        b[NAME_LEN] = name.len() as u8;
        b[NAME..NAME + name.len()].copy_from_slice(name);
        for (i, pin) in self.pins.iter().enumerate() {
            if !valid_pin(pin) {
                return Err(Error::BadPin);
            }
            let at = PINS + i * MAX_PIN_LEN;
            b[at..at + pin.len()].copy_from_slice(pin.as_bytes());
        }
        let crc = crc16(&b[..CRC]);
        b[CRC..].copy_from_slice(&crc.to_le_bytes());
        Ok(b)
    }

    pub fn decode(b: &[u8]) -> Result<Self, Error> {
        if b.len() < LEN || b[..8] != MAGIC || b[8] != VERSION {
            return Err(Error::Invalid);
        }
        if crc16(&b[..CRC]).to_le_bytes() != b[CRC..LEN] {
            return Err(Error::Invalid);
        }
        let mut c = Self::default();
        c.filter.kind = match b[KIND] {
            0 => None,
            k @ 1..=2 => Some(k),
            _ => return Err(Error::BadKind),
        };
        if b[FLAGS] & FLAG_MAC != 0 {
            let mut mac = [0u8; 6];
            mac.copy_from_slice(&b[MAC..MAC + 6]);
            c.filter.mac = Some(mac);
        }
        let n = b[NAME_LEN] as usize;
        if n > MAX_NAME_LEN {
            return Err(Error::NameTooLong);
        }
        let name = core::str::from_utf8(&b[NAME..NAME + n]).map_err(|_| Error::Invalid)?;
        c.set_name(name)?;
        let count = b[PIN_COUNT] as usize;
        if count > MAX_PINS {
            return Err(Error::TooManyPins);
        }
        for i in 0..count {
            let slot = &b[PINS + i * MAX_PIN_LEN..PINS + (i + 1) * MAX_PIN_LEN];
            let len = slot.iter().position(|&x| x == 0).unwrap_or(MAX_PIN_LEN);
            let pin = core::str::from_utf8(&slot[..len]).map_err(|_| Error::BadPin)?;
            c.add_pin(pin)?;
        }
        Ok(c)
    }
}

/// Finds the settings block in a raw flash image (or any byte buffer).
/// Returns its offset; there must be exactly one valid block.
pub fn find(image: &[u8]) -> Result<usize, Error> {
    let mut found = None;
    let mut at = 0;
    while at + LEN <= image.len() {
        if image[at..at + 8] == MAGIC && Config::decode(&image[at..at + LEN]).is_ok() {
            if found.is_some() {
                return Err(Error::Ambiguous);
            }
            found = Some(at);
        }
        at += 4;
    }
    found.ok_or(Error::NotFound)
}

// --- UF2 -----------------------------------------------------------------

pub const UF2_BLOCK: usize = 512;
const UF2_MAGIC0: u32 = 0x0A32_4655;
const UF2_MAGIC1: u32 = 0x9E5D_5157;
const UF2_MAGIC_END: u32 = 0x0AB1_6F30;
const UF2_DATA: usize = 32;
const UF2_MAX_PAYLOAD: usize = 476;

fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// Payload of a UF2 block, or `None` if the block is malformed.
fn uf2_payload(block: &[u8]) -> Option<(u32, core::ops::Range<usize>)> {
    if block.len() != UF2_BLOCK
        || word(block, 0) != UF2_MAGIC0
        || word(block, 4) != UF2_MAGIC1
        || word(block, UF2_BLOCK - 4) != UF2_MAGIC_END
    {
        return None;
    }
    let size = word(block, 16) as usize;
    if size > UF2_MAX_PAYLOAD {
        return None;
    }
    Some((word(block, 12), UF2_DATA..UF2_DATA + size))
}

/// Where the settings block sits in a UF2 file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Location {
    /// Byte offset in the `.uf2` file.
    pub file_offset: usize,
    /// Flash address on the device.
    pub flash_addr: u32,
}

/// Finds the settings block in a `.uf2` file and decodes it.
pub fn find_in_uf2(uf2: &[u8]) -> Result<(Location, Config), Error> {
    if uf2.is_empty() || !uf2.len().is_multiple_of(UF2_BLOCK) {
        return Err(Error::NotUf2);
    }
    let mut found: Option<(Location, Config)> = None;
    for (n, block) in uf2.chunks(UF2_BLOCK).enumerate() {
        let (addr, payload) = uf2_payload(block).ok_or(Error::NotUf2)?;
        let data = &block[payload.clone()];
        let mut at = 0;
        while at + LEN <= data.len() {
            if data[at..at + 8] == MAGIC
                && let Ok(c) = Config::decode(&data[at..at + LEN])
            {
                if found.is_some() {
                    return Err(Error::Ambiguous);
                }
                let loc = Location {
                    file_offset: n * UF2_BLOCK + payload.start + at,
                    flash_addr: addr + at as u32,
                };
                found = Some((loc, c));
            }
            at += 4;
        }
    }
    found.ok_or(Error::NotFound)
}

/// Replaces the settings block in a `.uf2` file in place.
pub fn patch_uf2(uf2: &mut [u8], config: &Config) -> Result<Location, Error> {
    let bytes = config.encode()?;
    let (loc, _) = find_in_uf2(uf2)?;
    uf2[loc.file_offset..loc.file_offset + LEN].copy_from_slice(&bytes);
    Ok(loc)
}

/// CRC-16/CCITT-FALSE.
pub fn crc16(data: &[u8]) -> u16 {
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

/// Parses `A4:C1:37:12:34:56` (or with `-`, or bare hex) into display order.
pub fn parse_mac(s: &str) -> Option<[u8; 6]> {
    let mut out = [0u8; 6];
    let mut n = 0;
    let mut hi: Option<u8> = None;
    for c in s.trim().chars() {
        if c == ':' || c == '-' || c == ' ' {
            continue;
        }
        let v = c.to_digit(16)? as u8;
        match hi.take() {
            None => hi = Some(v),
            Some(h) => {
                *out.get_mut(n)? = h << 4 | v;
                n += 1;
            }
        }
    }
    (n == 6 && hi.is_none()).then_some(out)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec as StdVec;

    fn sample() -> Config {
        let mut c = Config::with_pins(["123456", "abc!"]).unwrap();
        c.filter.kind = Some(1);
        c.set_name("JBD-SP04S034").unwrap();
        c.filter.mac = parse_mac("a4:c1:37:12:34:56");
        c
    }

    #[test]
    fn roundtrip() {
        let c = sample();
        let b = c.encode().unwrap();
        assert_eq!(&b[..8], b"BMSHIDCF");
        assert_eq!(Config::decode(&b), Ok(c));
        let empty = Config::default();
        assert_eq!(Config::decode(&empty.encode().unwrap()), Ok(empty));
    }

    #[test]
    fn rejects_bad_input() {
        assert_eq!(
            Config::with_pins(["1", "2", "3", "4"]),
            Err(Error::TooManyPins)
        );
        assert_eq!(Config::with_pins([""]), Err(Error::BadPin));
        assert_eq!(Config::with_pins(["12 34"]), Err(Error::BadPin));
        assert_eq!(Config::with_pins(["12345678901234567"]), Err(Error::BadPin));
        let mut b = sample().encode().unwrap();
        b[60] ^= 1;
        assert_eq!(Config::decode(&b), Err(Error::Invalid));
        assert_eq!(Config::decode(&[0xFF; LEN]), Err(Error::Invalid));
    }

    #[test]
    fn filter() {
        let f = sample().filter;
        let mac = [0xA4, 0xC1, 0x37, 0x12, 0x34, 0x56];
        assert!(f.matches(1, mac, Some("JBD-SP04S034")));
        assert!(!f.matches(2, mac, Some("JBD-SP04S034")));
        assert!(!f.matches(1, mac, None));
        assert!(!f.matches(1, [0; 6], Some("JBD-SP04S034")));
        assert!(Filter::default().matches(2, [0; 6], None));
    }

    #[test]
    fn macs() {
        assert_eq!(
            parse_mac("A4-C1-37-12-34-56"),
            Some([0xA4, 0xC1, 0x37, 0x12, 0x34, 0x56])
        );
        assert_eq!(
            parse_mac("a4c137123456"),
            Some([0xA4, 0xC1, 0x37, 0x12, 0x34, 0x56])
        );
        assert_eq!(parse_mac("a4c13712345"), None);
        assert_eq!(parse_mac("a4c1371234567"), None);
        assert_eq!(parse_mac("zz:c1:37:12:34:56"), None);
    }

    fn uf2_with(payloads: &[(u32, &[u8])]) -> StdVec<u8> {
        let mut out = StdVec::new();
        for (n, (addr, data)) in payloads.iter().enumerate() {
            let mut b = [0u8; UF2_BLOCK];
            let words = [
                UF2_MAGIC0,
                UF2_MAGIC1,
                0x2000,
                *addr,
                data.len() as u32,
                n as u32,
                payloads.len() as u32,
                0xADA5_2840,
            ];
            for (i, w) in words.iter().enumerate() {
                b[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
            }
            b[32..32 + data.len()].copy_from_slice(data);
            b[508..].copy_from_slice(&UF2_MAGIC_END.to_le_bytes());
            out.extend_from_slice(&b);
        }
        out
    }

    #[test]
    fn uf2_patch() {
        let mut page = [0xEEu8; 256];
        // a stray magic (like the constant the firmware compares against)
        page[0..8].copy_from_slice(&MAGIC);
        page[128..256].copy_from_slice(&Config::default().encode().unwrap());
        let mut uf2 = uf2_with(&[(0x26000, &[0u8; 256]), (0x26100, &page)]);
        let (loc, c) = find_in_uf2(&uf2).unwrap();
        assert_eq!(c, Config::default());
        assert_eq!(loc.flash_addr, 0x26180);
        assert_eq!(loc.file_offset, 512 + 32 + 128);

        let new = sample();
        patch_uf2(&mut uf2, &new).unwrap();
        assert_eq!(find_in_uf2(&uf2).unwrap().1, new);
        // the rest is untouched
        assert_eq!(&uf2[512 + 32..512 + 40], &MAGIC);
        assert_eq!(find(&page), Ok(128));
    }

    #[test]
    fn uf2_errors() {
        assert_eq!(find_in_uf2(&[0u8; 100]), Err(Error::NotUf2));
        let uf2 = uf2_with(&[(0, &[0u8; 256])]);
        assert_eq!(find_in_uf2(&uf2), Err(Error::NotFound));
        let mut page = [0u8; 256];
        page[..128].copy_from_slice(&Config::default().encode().unwrap());
        page[128..].copy_from_slice(&Config::default().encode().unwrap());
        assert_eq!(find_in_uf2(&uf2_with(&[(0, &page)])), Err(Error::Ambiguous));
    }
}
