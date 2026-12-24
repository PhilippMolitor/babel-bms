//! The home WiFi network the board joins, as saved in flash, and what
//! joining it takes: the pauses between attempts and the list of networks
//! in range.
//!
//! Off until it is set up. The record is [`HomeSettings::LEN`] bytes with a
//! CRC in its own flash sector, so erased or damaged flash reads as off.

use core::fmt::Write;

use checked_bytes::WriteBytes;
use heapless::{String, Vec};

use crate::crc32::Crc32;
use crate::login::{self, PagePass};
use crate::wifi::{MAX_NAME, MAX_PASS, Name, Pass, valid_name, valid_pass};

const MAGIC: [u8; 4] = *b"BBHW";
const ON: u8 = 1;
const WEB: u8 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct HomeSettings {
    pub on: bool,
    /// Serve the setup page on this network.
    pub web: bool,
    /// The setup page asks for it on this network. Empty: none.
    pub page_pass: PagePass,
    /// Empty: no network chosen.
    pub ssid: Name,
    /// Empty: an open network.
    pub pass: Pass,
}

impl Default for HomeSettings {
    fn default() -> Self {
        Self {
            on: false,
            web: true,
            page_pass: PagePass::new(),
            ssid: Name::new(),
            pass: Pass::new(),
        }
    }
}

impl HomeSettings {
    /// Bytes in flash (a multiple of 4: flash writes whole words).
    pub const LEN: usize = 140;
    const FLAGS_AT: usize = 4;
    const SSID_AT: usize = 6;
    const PASS_AT: usize = Self::SSID_AT + MAX_NAME + 1;
    const PAGE_PASS_AT: usize = Self::PASS_AT + MAX_PASS + 1;
    const CRC_AT: usize = Self::LEN - 4;

    pub fn secured(&self) -> bool {
        !self.pass.is_empty()
    }

    /// Whether a change from `self` to `next` needs a new connection.
    pub fn rejoins(&self, next: &Self) -> bool {
        (self.on, &self.ssid, &self.pass) != (next.on, &next.ssid, &next.pass)
    }

    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let mut b = [0u8; Self::LEN];
        b[..4].copy_from_slice(&MAGIC);
        b[Self::FLAGS_AT] = if self.on { ON } else { 0 } | if self.web { WEB } else { 0 };
        // The record has room for the longest name and password their types hold.
        if b.put_at(Self::SSID_AT, self.ssid.as_bytes()).is_some() {
            b[Self::SSID_AT - 1] = self.ssid.len() as u8;
        }
        if b.put_at(Self::PASS_AT, self.pass.as_bytes()).is_some() {
            b[Self::PASS_AT - 1] = self.pass.len() as u8;
        }
        if b.put_at(Self::PAGE_PASS_AT, self.page_pass.as_bytes())
            .is_some()
        {
            b[Self::PAGE_PASS_AT - 1] = self.page_pass.len() as u8;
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
        let text = |at: usize| {
            let len = usize::from(*b.get(at - 1)?);
            core::str::from_utf8(b.get(at..at + len)?).ok()
        };
        let ssid = text(Self::SSID_AT)?;
        let pass = text(Self::PASS_AT)?;
        let page_pass = text(Self::PAGE_PASS_AT)?;
        let flags = *b.get(Self::FLAGS_AT)?;
        let on = flags & ON != 0;
        if !valid_name(ssid)
            || !valid_pass(pass)
            || !login::valid_pass(page_pass)
            || (on && ssid.is_empty())
        {
            return None;
        }
        Some(Self {
            on,
            web: flags & WEB != 0,
            page_pass: page_pass.try_into().ok()?,
            ssid: ssid.try_into().ok()?,
            pass: pass.try_into().ok()?,
        })
    }
}

/// `babelbms-1a2b`: the board's name on the home network, also as
/// `babelbms-1a2b.local`. The same digits as the hotspot's default name.
pub type HostName = String<16>;

pub fn host_name(mac: [u8; 6]) -> HostName {
    let mut n = HostName::new();
    let _ = write!(n, "babelbms-{:02x}{:02x}", mac[4], mac[5]);
    n
}

/// The growing pause between attempts to join.
#[derive(Debug, Clone, Copy)]
pub struct Backoff(u16);

impl Backoff {
    const MIN_SECS: u16 = 2;
    const MAX_SECS: u16 = 300;

    pub const fn new() -> Self {
        Self(Self::MIN_SECS)
    }

    /// Seconds to wait before the next attempt. Each call doubles the next.
    pub fn next_secs(&mut self) -> u16 {
        let now = self.0;
        self.0 = now.saturating_mul(2).min(Self::MAX_SECS);
        now
    }
}

impl Default for Backoff {
    fn default() -> Self {
        Self::new()
    }
}

/// A network in range.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Network {
    pub ssid: Name,
    /// Signal in dBm.
    pub rssi: i8,
    pub secured: bool,
}

/// The networks a scan found: one entry per name, the strongest first.
#[derive(Debug, Default)]
pub struct Networks(Vec<Network, { Self::MAX }>);

impl Networks {
    pub const MAX: usize = 20;

    /// Adds what one access point sent. The name comes from a stranger: one
    /// that is hidden, not text or has control characters is left out. Once
    /// full, the weakest network goes.
    pub fn add(&mut self, ssid: &[u8], rssi: i8, secured: bool) {
        let Some(ssid) = core::str::from_utf8(ssid)
            .ok()
            .filter(|s| !s.is_empty() && valid_name(s))
            .and_then(|s| Name::try_from(s).ok())
        else {
            return;
        };
        if let Some(at) = self.0.iter().position(|n| n.ssid == ssid) {
            if self.0.get(at).is_some_and(|n| n.rssi >= rssi) {
                return;
            }
            self.0.remove(at);
        }
        let at = self.0.iter().take_while(|n| n.rssi >= rssi).count();
        if at >= Self::MAX {
            return;
        }
        if self.0.is_full() {
            self.0.pop();
        }
        let _ = self.0.insert(
            at,
            Network {
                ssid,
                rssi,
                secured,
            },
        );
    }

    pub fn as_slice(&self) -> &[Network] {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(on: bool, web: bool, ssid: &str, pass: &str) -> HomeSettings {
        HomeSettings {
            on,
            web,
            page_pass: PagePass::new(),
            ssid: ssid.try_into().unwrap(),
            pass: pass.try_into().unwrap(),
        }
    }

    #[test]
    fn round_trips_through_flash() {
        for h in [
            HomeSettings::default(),
            s(true, false, "Home", ""),
            s(false, true, "Küche 2", "correct horse"),
            HomeSettings {
                page_pass: "w".repeat(login::MAX_PASS).as_str().try_into().unwrap(),
                ..s(true, true, &"n".repeat(MAX_NAME), &"p".repeat(MAX_PASS))
            },
        ] {
            assert_eq!(HomeSettings::from_bytes(&h.to_bytes()), Some(h));
        }
    }

    #[test]
    fn erased_or_damaged_flash_reads_as_nothing() {
        assert_eq!(HomeSettings::from_bytes(&[0xFF; HomeSettings::LEN]), None);
        let good = s(true, true, "Home", "12345678").to_bytes();
        assert_eq!(HomeSettings::from_bytes(&good[..50]), None);
        for at in 0..good.len() {
            let mut b = good;
            b[at] ^= 1;
            assert_eq!(HomeSettings::from_bytes(&b), None, "byte {at}");
        }
        // The hotspot's record is not this one.
        let hotspot = crate::wifi::HotspotSettings::default().to_bytes();
        assert_eq!(HomeSettings::from_bytes(&hotspot), None);
    }

    #[test]
    fn only_the_network_itself_needs_a_new_connection() {
        let h = s(true, true, "Home", "12345678");
        assert!(!h.rejoins(&s(true, false, "Home", "12345678")));
        assert!(h.rejoins(&s(true, true, "Home", "87654321")));
        assert!(h.rejoins(&s(true, true, "Shed", "12345678")));
        assert!(h.rejoins(&s(false, true, "Home", "12345678")));
    }

    #[test]
    fn names_the_board() {
        let mac = [0x24, 0x0A, 0xC4, 0x00, 0x1A, 0x2B];
        assert_eq!(host_name(mac), "babelbms-1a2b");
    }

    #[test]
    fn pauses_grow_to_five_minutes() {
        let mut b = Backoff::new();
        let pauses: [u16; 10] = core::array::from_fn(|_| b.next_secs());
        assert_eq!(pauses, [2, 4, 8, 16, 32, 64, 128, 256, 300, 300]);
    }

    #[test]
    fn lists_each_network_once_strongest_first() {
        let mut n = Networks::default();
        n.add(b"Far", -80, true);
        n.add(b"Home", -70, true);
        n.add(b"Home", -50, true); // a second access point, nearer
        n.add(b"Home", -90, true);
        n.add(b"Cafe", -60, false);
        n.add(b"", -30, true); // hidden
        n.add(&[0xFF, 0xFE], -30, true); // not text
        n.add(b"a\nb", -30, true);
        let names: std::vec::Vec<_> = n
            .as_slice()
            .iter()
            .map(|n| (n.ssid.as_str(), n.rssi, n.secured))
            .collect();
        assert_eq!(
            names,
            [
                ("Home", -50, true),
                ("Cafe", -60, false),
                ("Far", -80, true)
            ]
        );
    }

    #[test]
    fn a_full_list_keeps_the_strongest() {
        let mut n = Networks::default();
        for i in 0..40u8 {
            n.add(&[b'a' + i % 26, b'0' + i / 26], -90 + i as i8, true);
        }
        n.add(b"weak", -100, true);
        assert_eq!(n.as_slice().len(), Networks::MAX);
        assert!(n.as_slice().is_sorted_by(|a, b| a.rssi >= b.rssi));
        assert_eq!(n.as_slice().first().unwrap().rssi, -51);
        assert_eq!(n.as_slice().last().unwrap().rssi, -70);
    }

    #[test]
    fn garbage_never_panics() {
        let saved = s(true, true, "Home", "correct horse").to_bytes();
        checked_bytes::garbage::feed(&[&saved], |input| {
            let _ = HomeSettings::from_bytes(input);
            // Then with a checksum that holds, whatever the rest says.
            let mut sealed = [0u8; HomeSettings::LEN];
            for (to, &from) in sealed.iter_mut().zip(input) {
                *to = from;
            }
            let (body, crc) = sealed.split_at_mut(HomeSettings::CRC_AT);
            crc.copy_from_slice(&Crc32::of(body).to_le_bytes());
            if let Some(h) = HomeSettings::from_bytes(&sealed) {
                assert!(valid_name(&h.ssid) && valid_pass(&h.pass));
                assert!(!h.on || !h.ssid.is_empty());
            }
            let mut n = Networks::default();
            for ssid in input.chunks(33) {
                n.add(ssid, ssid.first().map_or(0, |&b| b as i8), false);
            }
        });
    }
}
