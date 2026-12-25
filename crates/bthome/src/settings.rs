//! The broadcast's settings, as saved in flash.

use core::fmt;

use checked_bytes::{ReadBytes, WriteBytes, crc16_modbus};

const MAGIC: [u8; 4] = *b"BBTH";
const ON: u8 = 1;
const ENCRYPT: u8 = 2;
const HAS_KEY: u8 = 4;

/// The key Home Assistant asks for, made by the board. Shown as 32 hex
/// digits; `Debug` leaves it out, so it doesn't end up in a log.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Key(pub [u8; 16]);

impl Key {
    pub fn parse(s: &str) -> Option<Self> {
        if s.len() != 32 {
            return None;
        }
        let (pairs, _) = s.as_bytes().as_chunks::<2>();
        let mut key = [0u8; 16];
        for (b, [high, low]) in key.iter_mut().zip(pairs) {
            let digit = |c: u8| char::from(c).to_digit(16);
            *b = (digit(*high)? << 4 | digit(*low)?) as u8;
        }
        Some(Self(key))
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(..)")
    }
}

#[cfg(feature = "defmt")]
impl defmt::Format for Key {
    fn format(&self, f: defmt::Formatter<'_>) {
        defmt::write!(f, "Key(..)");
    }
}

/// Off until switched on in the setup app, and encrypted unless that is
/// switched off there.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Settings {
    pub on: bool,
    pub encrypt: bool,
    /// `None` until it is first switched on.
    pub key: Option<Key>,
    /// Upper half of the packet counter: the last one given out.
    counter: u16,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            on: false,
            encrypt: true,
            key: None,
            counter: 0,
        }
    }
}

impl Settings {
    /// Bytes in flash (a multiple of 4: flash writes whole words).
    pub const LEN: usize = 28;
    const KEY_AT: usize = 8;
    const CRC_AT: usize = Self::LEN - 2;

    /// Gives out the next upper half of the packet counter. The settings
    /// must be saved before it is used. `None` when there is none left (after
    /// 65,535 starts): only a new key helps then.
    pub fn claim(&mut self) -> Option<u16> {
        self.counter = self.counter.checked_add(1)?;
        Some(self.counter)
    }

    /// Changes the key. The counter goes on from where it was, so a
    /// Home Assistant that is told the new key needn't forget the old
    /// counter, except when none is left.
    pub fn set_key(&mut self, key: Key) {
        self.key = Some(key);
        if self.counter == u16::MAX {
            self.counter = 0;
        }
    }

    /// Takes a key from a backup. One that isn't in use here was in use
    /// before, by a board that has forgotten how far its counter was, and
    /// Home Assistant ignores packets that count from lower down again. So
    /// the counter goes on from the middle, further than nearly any board
    /// gets, with as many starts left.
    pub fn restore_key(&mut self, key: Key) {
        if self.key != Some(key) {
            self.set_key(key);
            self.counter = self.counter.max(u16::MAX / 2);
        }
    }

    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let mut b = [0u8; Self::LEN];
        b[..4].copy_from_slice(&MAGIC);
        let flag = |on: bool, bit| if on { bit } else { 0 };
        b[4] = flag(self.on, ON) | flag(self.encrypt, ENCRYPT) | flag(self.key.is_some(), HAS_KEY);
        b[6..8].copy_from_slice(&self.counter.to_le_bytes());
        if let Some(k) = &self.key {
            let _ = b.put_at(Self::KEY_AT, &k.0);
        }
        let crc = crc16_modbus(&b[..Self::CRC_AT]);
        b[Self::CRC_AT..].copy_from_slice(&crc.to_le_bytes());
        b
    }

    /// The saved settings, or `None` for erased, foreign or damaged bytes.
    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        let b = b.get(..Self::LEN)?;
        if b.get(..4)? != MAGIC || b.le16_at(Self::CRC_AT)? != crc16_modbus(b.get(..Self::CRC_AT)?)
        {
            return None;
        }
        let flags = b.u8_at(4)?;
        Some(Self {
            on: flags & ON != 0,
            encrypt: flags & ENCRYPT != 0,
            key: (flags & HAS_KEY != 0)
                .then(|| b.array_at(Self::KEY_AT).map(Key))
                .flatten(),
            counter: b.le16_at(6)?,
        })
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::string::ToString;

    const HEX: &str = "231d39c1d7cc1ab1aee224cd096db932";

    #[test]
    fn key_as_text() {
        let key = Key::parse(HEX).unwrap();
        assert_eq!(key.to_string(), HEX);
        assert_eq!(std::format!("{key:?}"), "Key(..)");
        for bad in ["", "231d", &HEX.replace('2', "g"), &HEX.replace("23", "+3")] {
            assert_eq!(Key::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn saved_and_read_back() {
        for key in [None, Key::parse(HEX)] {
            for (on, encrypt) in [(false, true), (true, true), (true, false)] {
                let s = Settings {
                    on,
                    encrypt,
                    key,
                    counter: 0xA1B2,
                };
                assert_eq!(Settings::from_bytes(&s.to_bytes()), Some(s));
            }
        }
        assert_eq!(Settings::from_bytes(&[0xFF; Settings::LEN]), None);
    }

    #[test]
    fn counter_only_goes_up() {
        let mut s = Settings::default();
        assert_eq!(s.claim(), Some(1));
        s = Settings::from_bytes(&s.to_bytes()).unwrap();
        assert_eq!(s.claim(), Some(2));
        s.set_key(Key([1; 16]));
        assert_eq!(s.claim(), Some(3));
        s.counter = u16::MAX;
        assert_eq!(s.claim(), None);
        assert_eq!(s.claim(), None);
        s.set_key(Key([2; 16]));
        assert_eq!(s.claim(), Some(1));
    }

    #[test]
    fn a_restored_key_counts_on_from_further_up() {
        let mut s = Settings::default();
        s.restore_key(Key([1; 16]));
        assert_eq!(s.key, Some(Key([1; 16])));
        assert_eq!(s.claim(), Some(0x8000));
        // The key in use: nothing to skip.
        s.restore_key(Key([1; 16]));
        assert_eq!(s.claim(), Some(0x8001));
        s.counter = 0x9000;
        s.restore_key(Key([2; 16]));
        assert_eq!(s.claim(), Some(0x9001));
    }
}
