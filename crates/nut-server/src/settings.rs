//! The network UPS as saved in flash: when it reports a power cut, and the
//! login it asks for.
//!
//! The record is [`Settings::LEN`] bytes with a CRC in its own flash sector,
//! so erased or damaged flash reads as off.

use checked_bytes::{ReadBytes, WriteBytes};
use heapless::String;
use hid_power::Settings as Levels;
use onboard_web::crc32::Crc32;

pub const MAX_USER: usize = 32;
pub const MAX_PASS: usize = 32;

pub type User = String<MAX_USER>;
pub type Pass = String<MAX_PASS>;

const MAGIC: [u8; 4] = *b"BBNU";

/// The user name and password clients have to log in with. Both empty: any
/// will do.
#[derive(Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Login {
    pub user: User,
    pub pass: Pass,
}

/// Leaves the password out.
impl core::fmt::Debug for Login {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Login")
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

/// Whether `text` can be a user name or password. NUT's clients send them
/// as they are, without quotes, so a space would end them early.
pub fn valid_login(text: &str) -> bool {
    text.bytes()
        .all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\'))
}

impl Login {
    pub const ANY: Self = Self {
        user: User::new(),
        pass: Pass::new(),
    };

    /// Whether clients need the right login.
    pub fn is_needed(&self) -> bool {
        !self.user.is_empty()
    }

    fn is_valid(&self) -> bool {
        valid_login(&self.user)
            && valid_login(&self.pass)
            && self.user.is_empty() == self.pass.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Settings {
    /// On or off, and when clients see a power cut: as for the USB battery.
    pub levels: Levels,
    pub login: Login,
}

impl Settings {
    pub const DEFAULT: Self = Self {
        levels: Levels::DEFAULT,
        login: Login::ANY,
    };

    /// Bytes in flash.
    pub const LEN: usize = 84;
    const LEVELS_AT: usize = 4;
    /// Each text has its length in the byte before it.
    const USER_AT: usize = Self::LEVELS_AT + Levels::LEN + 1;
    const PASS_AT: usize = Self::USER_AT + MAX_USER + 1;
    const CRC_AT: usize = Self::LEN - 4;

    pub fn is_valid(&self) -> bool {
        self.levels.is_valid() && self.login.is_valid()
    }

    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let mut b = [0u8; Self::LEN];
        // The record has room for the longest texts their types hold.
        let _ = b.put_at(0, &MAGIC);
        let _ = b.put_at(Self::LEVELS_AT, &self.levels.to_bytes());
        for (at, text) in [
            (Self::USER_AT, self.login.user.as_str()),
            (Self::PASS_AT, self.login.pass.as_str()),
        ] {
            let _ = b.put_at(at - 1, &[text.len() as u8]);
            let _ = b.put_at(at, text.as_bytes());
        }
        let crc = Crc32::of(b.get(..Self::CRC_AT).unwrap_or_default());
        let _ = b.put_at(Self::CRC_AT, &crc.to_le_bytes());
        b
    }

    /// The saved settings, or `None` for erased, foreign or damaged bytes.
    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        let b = b.get(..Self::LEN)?;
        if b.array_at(0)? != MAGIC || b.le32_at(Self::CRC_AT)? != Crc32::of(b.get(..Self::CRC_AT)?)
        {
            return None;
        }
        let text = |at: usize| {
            let len = usize::from(b.u8_at(at - 1)?);
            core::str::from_utf8(b.get(at..at + len)?).ok()
        };
        let s = Self {
            levels: Levels::from_bytes(b.get(Self::LEVELS_AT..)?)?,
            login: Login {
                user: text(Self::USER_AT)?.try_into().ok()?,
                pass: text(Self::PASS_AT)?.try_into().ok()?,
            },
        };
        s.is_valid().then_some(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(user: &str, pass: &str) -> Settings {
        Settings {
            levels: Levels {
                enabled: true,
                warning_percent: 30,
                ..Levels::DEFAULT
            },
            login: Login {
                user: user.try_into().unwrap(),
                pass: pass.try_into().unwrap(),
            },
        }
    }

    #[test]
    fn round_trips_through_flash() {
        for x in [
            Settings::DEFAULT,
            s("", ""),
            s("monuser", "secret"),
            s(&"u".repeat(MAX_USER), &"p".repeat(MAX_PASS)),
        ] {
            assert_eq!(Settings::from_bytes(&x.to_bytes()), Some(x));
        }
    }

    #[test]
    fn erased_or_damaged_flash_reads_as_nothing() {
        assert_eq!(Settings::from_bytes(&[0xFF; Settings::LEN]), None);
        let good = s("monuser", "secret").to_bytes();
        for at in 0..good.len() {
            let mut b = good;
            b[at] ^= 1;
            assert_eq!(Settings::from_bytes(&b), None, "byte {at}");
        }
    }

    #[test]
    fn a_login_is_a_name_and_a_password() {
        assert!(!s("monuser", "").is_valid());
        assert!(!s("", "secret").is_valid());
        for bad in ["two words", "quo\"te", "back\\slash", "küche"] {
            assert!(!valid_login(bad), "{bad}");
        }
    }

    #[test]
    fn garbage_never_panics() {
        let saved = s("monuser", "secret").to_bytes();
        checked_bytes::garbage::feed(&[&saved], |input| {
            let _ = Settings::from_bytes(input);
            // Then with a checksum that holds, whatever the rest says.
            let mut sealed = [0u8; Settings::LEN];
            for (to, &from) in sealed.iter_mut().zip(input) {
                *to = from;
            }
            let (body, crc) = sealed.split_at_mut(Settings::CRC_AT);
            crc.copy_from_slice(&Crc32::of(body).to_le_bytes());
            assert!(Settings::from_bytes(&sealed).is_none_or(|s| s.is_valid()));
        });
    }
}
