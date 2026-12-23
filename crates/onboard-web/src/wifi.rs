//! The hotspot's name and password, set from the setup app.
//!
//! Out of the box the hotspot is open and named `BabelBMS-1A2B` after the
//! board's MAC address. An empty name means that default; an empty password
//! means an open network, else WPA2 with that password.
//!
//! Saved in its own flash sector as [`HotspotSettings::LEN`] bytes with a CRC,
//! so erased or damaged flash reads as the defaults.

use core::fmt::Write;

use checked_bytes::WriteBytes;
use heapless::String;

use crate::crc32::Crc32;

/// Longest network name WiFi allows.
pub const MAX_NAME: usize = 32;
/// WPA2 passphrases are 8 to 63 characters.
pub const MIN_PASS: usize = 8;
pub const MAX_PASS: usize = 63;

pub type Name = String<MAX_NAME>;
pub type Pass = String<MAX_PASS>;

const MAGIC: [u8; 4] = *b"BBWF";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct HotspotSettings {
    /// Empty: the default name from the MAC address.
    pub name: Name,
    /// Empty: an open network.
    pub pass: Pass,
}

/// Whether `name` can name the network (empty picks the default).
pub fn valid_name(name: &str) -> bool {
    name.len() <= MAX_NAME && !name.chars().any(char::is_control)
}

/// Whether `pass` works as a WPA2 passphrase (empty means open).
pub fn valid_pass(pass: &str) -> bool {
    pass.is_empty()
        || ((MIN_PASS..=MAX_PASS).contains(&pass.len())
            && pass.bytes().all(|b| (0x20..0x7F).contains(&b)))
}

/// The default network name for a board with this MAC address.
pub fn default_name(mac: [u8; 6]) -> Name {
    let mut n = Name::new();
    let _ = write!(n, "BabelBMS-{:02X}{:02X}", mac[4], mac[5]);
    n
}

impl HotspotSettings {
    /// Bytes in flash (a multiple of 4: flash writes whole words).
    pub const LEN: usize = 108;
    const NAME_AT: usize = 5;
    const PASS_AT: usize = Self::NAME_AT + MAX_NAME + 1;
    const CRC_AT: usize = Self::LEN - 4;

    /// The name the hotspot uses on a board with this MAC address.
    pub fn name_or_default(&self, mac: [u8; 6]) -> Name {
        if self.name.is_empty() {
            default_name(mac)
        } else {
            self.name.clone()
        }
    }

    pub fn secured(&self) -> bool {
        !self.pass.is_empty()
    }

    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let mut b = [0u8; Self::LEN];
        b[..4].copy_from_slice(&MAGIC);
        // The record has room for the longest name and password their types hold.
        if b.put_at(Self::NAME_AT, self.name.as_bytes()).is_some() {
            b[4] = self.name.len() as u8;
        }
        if b.put_at(Self::PASS_AT, self.pass.as_bytes()).is_some() {
            b[Self::PASS_AT - 1] = self.pass.len() as u8;
        }
        let crc = Crc32::of(&b[..Self::CRC_AT]);
        b[Self::CRC_AT..].copy_from_slice(&crc.to_le_bytes());
        b
    }

    /// The saved settings, or `None` for erased, foreign or damaged bytes.
    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        let b = b.get(..Self::LEN)?;
        if b.get(..4)? != MAGIC {
            return None;
        }
        let crc = u32::from_le_bytes(b.get(Self::CRC_AT..)?.try_into().ok()?);
        if crc != Crc32::of(b.get(..Self::CRC_AT)?) {
            return None;
        }
        let text = |at: usize, len: u8| {
            let raw = b.get(at..at + usize::from(len))?;
            core::str::from_utf8(raw).ok()
        };
        let name = text(Self::NAME_AT, *b.get(4)?)?;
        let pass = text(Self::PASS_AT, *b.get(Self::PASS_AT - 1)?)?;
        if !valid_name(name) || !valid_pass(pass) {
            return None;
        }
        Some(Self {
            name: name.try_into().ok()?,
            pass: pass.try_into().ok()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(name: &str, pass: &str) -> HotspotSettings {
        HotspotSettings {
            name: name.try_into().unwrap(),
            pass: pass.try_into().unwrap(),
        }
    }

    #[test]
    fn round_trips_through_flash() {
        for w in [
            s("", ""),
            s("Garage pack", "correct horse"),
            s(&"n".repeat(MAX_NAME), &"p".repeat(MAX_PASS)),
        ] {
            assert_eq!(HotspotSettings::from_bytes(&w.to_bytes()), Some(w));
        }
    }

    #[test]
    fn erased_or_damaged_flash_reads_as_nothing() {
        assert_eq!(
            HotspotSettings::from_bytes(&[0xFF; HotspotSettings::LEN]),
            None
        );
        let mut b = s("x", "12345678").to_bytes();
        b[6] ^= 1;
        assert_eq!(HotspotSettings::from_bytes(&b), None);
        assert_eq!(HotspotSettings::from_bytes(&b[..10]), None);
    }

    #[test]
    fn checks_names_and_passwords() {
        assert!(valid_name(""));
        assert!(valid_name("Pack 2"));
        assert!(!valid_name(&"n".repeat(MAX_NAME + 1)));
        assert!(!valid_name("a\nb"));
        assert!(valid_pass(""));
        assert!(!valid_pass("1234567"));
        assert!(valid_pass("12345678"));
        assert!(!valid_pass(&"p".repeat(MAX_PASS + 1)));
        assert!(!valid_pass("pässwort1"));
    }

    #[test]
    fn default_name_and_security() {
        let mac = [0x24, 0x0A, 0xC4, 0x00, 0x1A, 0x2B];
        assert_eq!(s("", "").name_or_default(mac), "BabelBMS-1A2B");
        assert_eq!(s("Pack", "").name_or_default(mac), "Pack");
        assert!(!s("", "").secured());
        assert!(s("", "12345678").secured());
    }

    #[test]
    fn garbage_never_panics() {
        let saved = s("My Pack", "correct horse").to_bytes();
        checked_bytes::garbage::feed(&[&saved], |input| {
            let _ = HotspotSettings::from_bytes(input);
            // Then with a checksum that holds, whatever the rest says.
            let mut sealed = [0u8; HotspotSettings::LEN];
            for (to, &from) in sealed.iter_mut().zip(input) {
                *to = from;
            }
            let (body, crc) = sealed.split_at_mut(HotspotSettings::CRC_AT);
            crc.copy_from_slice(&Crc32::of(body).to_le_bytes());
            if let Some(w) = HotspotSettings::from_bytes(&sealed) {
                assert!(valid_name(&w.name) && valid_pass(&w.pass));
            }
            let text = core::str::from_utf8(input).unwrap_or_default();
            let _ = (valid_name(text), valid_pass(text));
        });
    }
}
