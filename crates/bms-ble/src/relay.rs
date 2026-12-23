//! Phone app passthrough ("relay"): while the board reads the BMS, it also
//! advertises a stand-in with the BMS's own service and characteristics, so
//! a phone app keeps working while the board holds the BMS's only Bluetooth
//! connection. The app's writes go to the BMS and the BMS's answers come
//! back to the app. A JBD BMS on the wired UART gets a stand-in as well
//! (`bms_uart::app`): its protocol is the same there.
//!
//! This module holds what can be tested on the host: the settings saved in
//! flash, the advertisement, and which traffic crosses in each direction.
//! A JBD module can ask for a PIN before it answers reads; the stand-in
//! asks the app for its own PIN ([`bms_jbd::auth::Server`]), by default the
//! one that unlocked the BMS.

use core::fmt::Write;

use bms_jbd::auth;
pub use bms_jbd::auth::PIN_LEN;
use checked_bytes::WriteBytes;
use heapless::{String, Vec};

use crate::BmsKind;
use crate::pairing::crc16;

/// Longest stand-in name: with the flags and the service UUID it still fits
/// the 31-byte advertisement.
pub const MAX_NAME: usize = 20;

pub type Name = String<MAX_NAME>;
pub type RelayPin = String<PIN_LEN>;

/// Whether `name` can name the stand-in (empty picks the default).
pub fn valid_name(name: &str) -> bool {
    name.len() <= MAX_NAME && !name.chars().any(char::is_control)
}

/// Whether `pin` works as a JBD app PIN: six printable ASCII characters
/// (the app's PIN field), or empty for the BMS's own.
pub fn valid_pin(pin: &str) -> bool {
    pin.is_empty() || (pin.len() == PIN_LEN && pin.bytes().all(|b| (0x21..0x7F).contains(&b)))
}

/// The default stand-in name for a board with this Bluetooth address
/// (display order).
pub fn default_name(mac: [u8; 6]) -> Name {
    let mut n = Name::new();
    let _ = write!(n, "BabelBMS-{:02X}{:02X}", mac[4], mac[5]);
    n
}

/// The stand-in's attribute table version, part of its address
/// ([`address`]). Bump it (up to 7) whenever the table the firmware builds
/// changes.
const LAYOUT: u8 = 1;

/// The address the stand-in advertises from (display order): a random
/// static address made of the board's own address, the BMS kind and the
/// [`LAYOUT`].
///
/// iPhones keep a peripheral's services by its address and don't look them
/// up again on the next connection, not even when told they changed. So an
/// app connecting to the stand-in under the board's own address looked for
/// the services it saw there last (another BMS's, or older firmware's),
/// never subscribed, and showed no data. One address per kind and layout
/// gives every distinct attribute table its own address.
pub fn address(mac: [u8; 6], kind: BmsKind) -> [u8; 6] {
    let mut a = mac;
    // Top two bits set: random static. The kind (1 to 4) and the layout
    // leave the remaining bits neither all ones nor all zeros.
    a[0] = 0xC0 | (LAYOUT & 0x07) << 3 | (kind as u8 & 0x07);
    a
}

/// Answers the PIN handshake of an app that connected to the stand-in of a
/// board with Bluetooth address `mac`; `None` for a BMS without PINs.
///
/// The app encrypts its PIN with the address it connected to, which is the
/// stand-in's own ([`address`]), not the board's.
pub fn gate(kind: BmsKind, mac: [u8; 6], pin: Option<[u8; PIN_LEN]>) -> Option<auth::Server> {
    kind.uses_pin()
        .then(|| auth::Server::new(address(mac, kind), pin))
}

/// Where the stand-in's PIN comes from, as the setup app shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum PinSource {
    /// No PIN: the BMS can't have one, or it has none and none was set.
    None,
    /// The PIN that unlocks the BMS.
    Bms,
    /// The PIN set in the setup app.
    Own,
}

impl PinSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Bms => "bms",
            Self::Own => "own",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "none" => Some(Self::None),
            "bms" => Some(Self::Bms),
            "own" => Some(Self::Own),
            _ => None,
        }
    }
}

const MAGIC: [u8; 4] = *b"BBRL";

/// The passthrough settings, saved in their own flash sector. Off until
/// switched on in the setup app.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct RelaySettings {
    pub enabled: bool,
    /// Empty: [`default_name`].
    pub name: Name,
    /// Empty: the PIN that unlocks the BMS, if it has one.
    pub pin: RelayPin,
}

impl RelaySettings {
    /// What a board without saved settings did before the passthrough became
    /// opt-in. A board set up back then keeps it.
    pub fn earlier_default() -> Self {
        Self {
            enabled: true,
            ..Self::default()
        }
    }

    /// Bytes in flash (a multiple of 4: flash writes whole words).
    pub const LEN: usize = 36;
    const NAME_AT: usize = 6;
    const PIN_AT: usize = Self::NAME_AT + MAX_NAME + 1;
    const CRC_AT: usize = Self::LEN - 2;

    /// The name the stand-in advertises on a board with this address.
    pub fn name_or_default(&self, mac: [u8; 6]) -> Name {
        if self.name.is_empty() {
            default_name(mac)
        } else {
            self.name.clone()
        }
    }

    /// The PIN the app must give for a BMS of `kind` that was unlocked with
    /// `bms_pin`, and where it comes from. Only JBD modules have PINs, and
    /// a BMS PIN that isn't six characters can't be typed into the app.
    pub fn pin_for(
        &self,
        kind: BmsKind,
        bms_pin: Option<&str>,
    ) -> (Option<[u8; PIN_LEN]>, PinSource) {
        if !kind.uses_pin() {
            return (None, PinSource::None);
        }
        if let Ok(p) = <[u8; PIN_LEN]>::try_from(self.pin.as_bytes()) {
            return (Some(p), PinSource::Own);
        }
        match bms_pin.and_then(|p| <[u8; PIN_LEN]>::try_from(p.as_bytes()).ok()) {
            Some(p) => (Some(p), PinSource::Bms),
            None => (None, PinSource::None),
        }
    }

    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let mut b = [0u8; Self::LEN];
        b[..4].copy_from_slice(&MAGIC);
        b[4] = self.enabled as u8;
        // The record has room for the longest name and PIN their types hold.
        if b.put_at(Self::NAME_AT, self.name.as_bytes()).is_some() {
            b[5] = self.name.len() as u8;
        }
        if b.put_at(Self::PIN_AT, self.pin.as_bytes()).is_some() {
            b[Self::PIN_AT - 1] = self.pin.len() as u8;
        }
        let crc = crc16(&b[..Self::CRC_AT]);
        b[Self::CRC_AT..].copy_from_slice(&crc.to_le_bytes());
        b
    }

    /// The saved settings, or `None` for erased, foreign or damaged bytes.
    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        let b = b.get(..Self::LEN)?;
        if b.get(..4)? != MAGIC {
            return None;
        }
        let crc = u16::from_le_bytes(b.get(Self::CRC_AT..)?.try_into().ok()?);
        if crc != crc16(b.get(..Self::CRC_AT)?) {
            return None;
        }
        let text = |at: usize, len: u8| {
            let raw = b.get(at..at + usize::from(len))?;
            core::str::from_utf8(raw).ok()
        };
        let name = text(Self::NAME_AT, *b.get(5)?)?;
        let pin = text(Self::PIN_AT, *b.get(Self::PIN_AT - 1)?)?;
        if !valid_name(name) || !valid_pin(pin) {
            return None;
        }
        Some(Self {
            enabled: *b.get(4)? != 0,
            name: name.try_into().ok()?,
            pin: pin.try_into().ok()?,
        })
    }
}

/// The stand-in's advertisement: connectable, with the BMS's service UUID
/// (what apps scan for) and the name.
pub fn advertisement(kind: BmsKind, name: &str) -> Vec<u8, 31> {
    let mut a = Vec::new();
    // LE General Discoverable, BR/EDR not supported.
    let _ = a.extend_from_slice(&[2, 0x01, 0x06]);
    let uuid = kind.service_uuid().to_le_bytes();
    let _ = a.extend_from_slice(&[3, 0x03, uuid[0], uuid[1]]);
    let room = a.capacity() - a.len() - 2;
    let bytes = name.as_bytes();
    // Complete local name, or the start of it ("shortened") if too long.
    let (ty, n) = if bytes.len() <= room {
        (0x09, bytes.len())
    } else {
        (0x08, room)
    };
    if n > 0 {
        let _ = a.push(n as u8 + 1);
        let _ = a.push(ty);
        let _ = a.extend_from_slice(bytes.get(..n).unwrap_or_default());
    }
    a
}

/// Whether a notification from the BMS goes on to the app. A JBD app that
/// hasn't given its PIN gets nothing, and nobody sees the board's own
/// unlock handshake with the BMS (`FF AA` frames).
pub fn to_app(kind: BmsKind, app_unlocked: bool, data: &[u8]) -> bool {
    match kind {
        BmsKind::Jbd => app_unlocked && !data.starts_with(&auth::START),
        BmsKind::Jk | BmsKind::Daly | BmsKind::Ant => true,
    }
}

/// The most notification payload a connection with this ATT MTU carries.
/// BMS notifications longer than that go to the app in pieces, which apps
/// reassemble as they do the BMS's own.
pub fn payload_len(att_mtu: u16) -> usize {
    usize::from(att_mtu).saturating_sub(3).max(20)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::{AdvSummary, ad_structures};

    fn s(enabled: bool, name: &str, pin: &str) -> RelaySettings {
        RelaySettings {
            enabled,
            name: name.try_into().unwrap(),
            pin: pin.try_into().unwrap(),
        }
    }

    const MAC: [u8; 6] = [0x24, 0x0A, 0xC4, 0x00, 0x1A, 0x2B];

    #[test]
    fn round_trips_through_flash() {
        for r in [
            RelaySettings::default(),
            s(false, "Garage pack", "123456"),
            s(true, &"n".repeat(MAX_NAME), ""),
        ] {
            assert_eq!(RelaySettings::from_bytes(&r.to_bytes()), Some(r));
        }
    }

    #[test]
    fn the_passthrough_is_opt_in() {
        assert!(!RelaySettings::default().enabled);
        // Boards set up when it wasn't keep it.
        assert!(RelaySettings::earlier_default().enabled);
    }

    #[test]
    fn erased_or_damaged_flash_reads_as_nothing() {
        assert_eq!(RelaySettings::from_bytes(&[0xFF; RelaySettings::LEN]), None);
        let mut b = s(true, "x", "").to_bytes();
        b[6] ^= 1;
        assert_eq!(RelaySettings::from_bytes(&b), None);
        assert_eq!(RelaySettings::from_bytes(&b[..10]), None);
    }

    #[test]
    fn checks_names_and_pins() {
        assert!(valid_name(""));
        assert!(valid_name("JK-Pack 2"));
        assert!(!valid_name(&"n".repeat(MAX_NAME + 1)));
        assert!(!valid_name("a\nb"));
        assert!(valid_pin(""));
        assert!(valid_pin("123456"));
        assert!(!valid_pin("12345"));
        assert!(!valid_pin("1234567"));
        assert!(!valid_pin("12 456"));
        assert!(!valid_pin("12345ä"));
    }

    #[test]
    fn default_name_follows_the_address() {
        assert_eq!(s(true, "", "").name_or_default(MAC), "BabelBMS-1A2B");
        assert_eq!(s(true, "Pack", "").name_or_default(MAC), "Pack");
    }

    #[test]
    fn pin_defaults_to_the_bms_pin_on_jbd_only() {
        let open = s(true, "", "");
        assert_eq!(open.pin_for(BmsKind::Jbd, None), (None, PinSource::None));
        assert_eq!(
            open.pin_for(BmsKind::Jbd, Some("123123")),
            (Some(*b"123123"), PinSource::Bms)
        );
        // A saved PIN the app can't type (not six characters) isn't used.
        assert_eq!(
            open.pin_for(BmsKind::Jbd, Some("1234")),
            (None, PinSource::None)
        );
        let own = s(true, "", "654321");
        assert_eq!(
            own.pin_for(BmsKind::Jbd, Some("123123")),
            (Some(*b"654321"), PinSource::Own)
        );
        for kind in [BmsKind::Jk, BmsKind::Daly, BmsKind::Ant] {
            assert_eq!(own.pin_for(kind, Some("123123")), (None, PinSource::None));
        }
        for p in [PinSource::None, PinSource::Bms, PinSource::Own] {
            assert_eq!(PinSource::parse(p.as_str()), Some(p));
        }
    }

    /// The service UUIDs and the name in an advertisement.
    fn decode(a: &[u8]) -> (std::vec::Vec<u16>, AdvSummary) {
        let mut uuids = std::vec::Vec::new();
        for (ty, payload) in ad_structures(a) {
            if ty == 0x03 {
                uuids.extend(payload.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])));
            }
        }
        let mut summary = AdvSummary::default();
        summary.merge(a);
        (uuids, summary)
    }

    #[test]
    fn advertisement_names_the_service_and_the_stand_in() {
        let (uuids, summary) = decode(&advertisement(BmsKind::Jbd, "BabelBMS-1A2B"));
        assert_eq!(uuids, [0xFF00]);
        assert_eq!(summary.name, "BabelBMS-1A2B");
        assert!(summary.has_jbd_service);
        let long = "n".repeat(MAX_NAME);
        let a = advertisement(BmsKind::Daly, &long);
        assert!(a.len() <= 31);
        let (uuids, summary) = decode(&a);
        assert_eq!(uuids, [0xFFF0]);
        assert_eq!(summary.name, long.as_str());
        assert_eq!(advertisement(BmsKind::Jk, "").len(), 7);
    }

    #[test]
    fn jbd_data_reaches_only_an_unlocked_app() {
        let data = [0xDD, 0x03, 0x00, 0x1B];
        let auth = auth::frame(auth::CMD_RANDOM, &[7]);
        assert!(to_app(BmsKind::Jbd, true, &data));
        assert!(!to_app(BmsKind::Jbd, false, &data));
        assert!(!to_app(BmsKind::Jbd, true, &auth));
        assert!(to_app(BmsKind::Jk, false, &data));
        assert!(to_app(BmsKind::Ant, false, &auth));
    }

    #[test]
    fn an_app_unlocks_with_the_address_it_connected_to() {
        use auth::{Outcome, Step, Unlock, Verdict};
        let mut server = gate(BmsKind::Jbd, MAC, Some(*b"246810")).unwrap();
        let (mut app, mut out) = Unlock::start(address(MAC, BmsKind::Jbd), *b"246810");
        let outcome = loop {
            let Verdict::Answer(a) = server.on_write(&out, 0x5C) else {
                panic!("not answered");
            };
            match app.on_reply(auth::parse(&a).unwrap()) {
                Step::Send(f) => out = f,
                Step::Done(o) => break o,
                Step::Ignore => panic!("answer ignored"),
            }
        };
        assert_eq!(outcome, Outcome::Unlocked);
        assert!(server.is_open());
        assert!(gate(BmsKind::Jk, MAC, None).is_none());
    }

    #[test]
    fn each_kind_gets_its_own_static_address() {
        let all = [BmsKind::Jbd, BmsKind::Jk, BmsKind::Daly, BmsKind::Ant].map(|k| address(MAC, k));
        for (i, a) in all.iter().enumerate() {
            // Random static: the two top bits set; the board's own bytes kept.
            assert_eq!(a[0] & 0xC0, 0xC0);
            assert_eq!(a[1..], MAC[1..]);
            assert_ne!(*a, MAC);
            assert!(all[i + 1..].iter().all(|b| b != a));
        }
        let ones = address([0xFF; 6], BmsKind::Ant);
        assert_ne!(ones, [0xFF; 6]);
    }

    #[test]
    fn notifications_fit_the_app_connection() {
        assert_eq!(payload_len(23), 20);
        assert_eq!(payload_len(247), 244);
        assert_eq!(payload_len(0), 20);
    }
}
