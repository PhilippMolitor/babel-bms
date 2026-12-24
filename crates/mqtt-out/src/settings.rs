//! The broker to publish to, as saved in flash. Off until one is entered.
//!
//! The record is [`Settings::LEN`] bytes with a CRC in its own flash sector,
//! so erased or damaged flash reads as off.

use checked_bytes::WriteBytes;
use heapless::String;
use onboard_web::crc32::Crc32;

pub const MAX_HOST: usize = 64;
pub const MAX_USER: usize = 32;
pub const MAX_PASS: usize = 64;
pub const MAX_PREFIX: usize = 64;

pub type Host = String<MAX_HOST>;
pub type User = String<MAX_USER>;
pub type Pass = String<MAX_PASS>;
pub type Prefix = String<MAX_PREFIX>;

const MAGIC: [u8; 4] = *b"BBMQ";

#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Settings {
    pub enabled: bool,
    /// The broker's name or IPv4 address. Empty: none entered.
    pub host: Host,
    pub port: u16,
    /// Empty: log in without a name and password.
    pub user: User,
    pub pass: Pass,
    /// What the topics start with. Empty: the board's name.
    pub prefix: Prefix,
    /// Seconds between readings.
    pub every_secs: u16,
    /// The broker keeps the last reading for those who subscribe later.
    pub retain: bool,
    /// Tell Home Assistant about the battery.
    pub discovery: bool,
}

/// Leaves the password out.
impl core::fmt::Debug for Settings {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Settings")
            .field("enabled", &self.enabled)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("prefix", &self.prefix)
            .field("every_secs", &self.every_secs)
            .field("retain", &self.retain)
            .field("discovery", &self.discovery)
            .finish_non_exhaustive()
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Whether `host` can be a name or an IPv4 address (empty: none). No
/// scheme, port or path: those are the usual slips.
pub fn valid_host(host: &str) -> bool {
    host.len() <= MAX_HOST
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// Whether `prefix` can start a topic (empty: the board's name). Only
/// characters that mean nothing special in a topic, a `val_tpl` or a URL:
/// `+` and `#` are wildcards, and `$` starts the broker's own topics.
pub fn valid_prefix(prefix: &str) -> bool {
    prefix.is_empty()
        || prefix.len() <= MAX_PREFIX
            && prefix.split('/').all(|level| {
                !level.is_empty()
                    && level
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
            })
}

/// Whether `text` can be a user name or password.
pub fn valid_login(text: &str) -> bool {
    !text.chars().any(char::is_control)
}

impl Settings {
    /// MQTT without TLS.
    pub const DEFAULT_PORT: u16 = 1883;

    pub const DEFAULT_EVERY_SECS: u16 = 10;
    /// An hour.
    pub const MAX_EVERY_SECS: u16 = 3600;

    pub const DEFAULT: Self = Self {
        enabled: false,
        host: Host::new(),
        port: Self::DEFAULT_PORT,
        user: User::new(),
        pass: Pass::new(),
        prefix: Prefix::new(),
        every_secs: Self::DEFAULT_EVERY_SECS,
        retain: false,
        discovery: true,
    };

    /// Bytes in flash.
    pub const LEN: usize = 244;
    /// Bits: on, retain, discovery.
    const FLAGS_AT: usize = 4;
    const PORT_AT: usize = 5;
    /// Each text has its length in the byte before it.
    const HOST_AT: usize = 8;
    const USER_AT: usize = Self::HOST_AT + MAX_HOST + 1;
    const PASS_AT: usize = Self::USER_AT + MAX_USER + 1;
    const PREFIX_AT: usize = Self::PASS_AT + MAX_PASS + 1;
    const EVERY_AT: usize = Self::PREFIX_AT + MAX_PREFIX;
    const CRC_AT: usize = Self::LEN - 4;

    pub fn secured(&self) -> bool {
        !self.pass.is_empty()
    }

    pub fn is_valid(&self) -> bool {
        valid_host(&self.host)
            && valid_login(&self.user)
            && valid_login(&self.pass)
            && valid_prefix(&self.prefix)
            && (1..=Self::MAX_EVERY_SECS).contains(&self.every_secs)
            && self.port != 0
            && (!self.enabled || !self.host.is_empty())
    }

    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let mut b = [0u8; Self::LEN];
        // The record has room for the longest texts their types hold.
        let _ = b.put_at(0, &MAGIC);
        let flags = self.enabled as u8 | (self.retain as u8) << 1 | (self.discovery as u8) << 2;
        let _ = b.put_at(Self::FLAGS_AT, &[flags]);
        let _ = b.put_at(Self::PORT_AT, &self.port.to_le_bytes());
        for (at, text) in [
            (Self::HOST_AT, self.host.as_str()),
            (Self::USER_AT, self.user.as_str()),
            (Self::PASS_AT, self.pass.as_str()),
            (Self::PREFIX_AT, self.prefix.as_str()),
        ] {
            let _ = b.put_at(at - 1, &[text.len() as u8]);
            let _ = b.put_at(at, text.as_bytes());
        }
        let _ = b.put_at(Self::EVERY_AT, &self.every_secs.to_le_bytes());
        let crc = Crc32::of(b.get(..Self::CRC_AT).unwrap_or_default());
        let _ = b.put_at(Self::CRC_AT, &crc.to_le_bytes());
        b
    }

    /// The saved settings, or `None` for erased, foreign or damaged bytes.
    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        use checked_bytes::ReadBytes;

        let b = b.get(..Self::LEN)?;
        if b.array_at(0)? != MAGIC || b.le32_at(Self::CRC_AT)? != Crc32::of(b.get(..Self::CRC_AT)?)
        {
            return None;
        }
        let text = |at: usize| {
            let len = usize::from(b.u8_at(at - 1)?);
            core::str::from_utf8(b.get(at..at + len)?).ok()
        };
        let flags = b.u8_at(Self::FLAGS_AT)?;
        let s = Self {
            enabled: flags & 1 != 0,
            host: text(Self::HOST_AT)?.try_into().ok()?,
            port: b.le16_at(Self::PORT_AT)?,
            user: text(Self::USER_AT)?.try_into().ok()?,
            pass: text(Self::PASS_AT)?.try_into().ok()?,
            prefix: text(Self::PREFIX_AT)?.try_into().ok()?,
            every_secs: b.le16_at(Self::EVERY_AT)?,
            retain: flags & 2 != 0,
            discovery: flags & 4 != 0,
        };
        s.is_valid().then_some(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(enabled: bool, host: &str, user: &str, pass: &str) -> Settings {
        Settings {
            enabled,
            host: host.try_into().unwrap(),
            port: 1884,
            user: user.try_into().unwrap(),
            pass: pass.try_into().unwrap(),
            ..Settings::DEFAULT
        }
    }

    #[test]
    fn round_trips_through_flash() {
        for x in [
            Settings::DEFAULT,
            s(true, "homeassistant.local", "", ""),
            s(false, "192.168.1.5", "küche", "p w"),
            s(
                true,
                &"h".repeat(MAX_HOST),
                &"u".repeat(MAX_USER),
                &"p".repeat(MAX_PASS),
            ),
            Settings {
                prefix: "x".repeat(MAX_PREFIX).as_str().try_into().unwrap(),
                every_secs: Settings::MAX_EVERY_SECS,
                retain: true,
                discovery: false,
                ..Settings::DEFAULT
            },
        ] {
            assert_eq!(Settings::from_bytes(&x.to_bytes()), Some(x));
        }
    }

    #[test]
    fn erased_or_damaged_flash_reads_as_nothing() {
        assert_eq!(Settings::from_bytes(&[0xFF; Settings::LEN]), None);
        let good = s(true, "broker", "user", "secret").to_bytes();
        for at in 0..good.len() {
            let mut b = good;
            b[at] ^= 1;
            assert_eq!(Settings::from_bytes(&b), None, "byte {at}");
        }
    }

    #[test]
    fn needs_a_broker_to_be_on() {
        assert!(!s(true, "", "", "").is_valid());
        assert!(s(false, "", "", "").is_valid());
        for slip in ["mqtt://broker", "broker:1883", "broker/", "a broker"] {
            assert!(!valid_host(slip), "{slip}");
        }
    }

    #[test]
    fn a_prefix_has_no_wildcards_or_empty_levels() {
        for good in ["", "garage", "home/garage/pack_1"] {
            assert!(valid_prefix(good), "{good}");
        }
        for bad in [
            "/garage", "garage/", "a//b", "a/+/b", "a/#", "$SYS", "my pack",
        ] {
            assert!(!valid_prefix(bad), "{bad}");
        }
    }

    #[test]
    fn debug_output_has_no_password() {
        extern crate std;
        let text = std::format!("{:?}", s(true, "broker", "user", "secret"));
        assert!(text.contains("broker") && !text.contains("secret"));
    }

    #[test]
    fn garbage_never_panics() {
        let saved = s(true, "broker", "user", "secret").to_bytes();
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
