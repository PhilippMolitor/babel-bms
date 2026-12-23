//! Bluetooth scan and pairing logic: which advertisements look like a
//! supported BMS, and the rules a link to one follows.
//!
//! Nothing here touches a radio: the firmware feeds raw advertising data in
//! and gets decisions out, so the logic is tested on the host.
//!
//! - [`Candidates`] collects advertisements (and scan responses) during a
//!   scan the setup app asked for and ranks the devices that look like a
//!   supported BMS. The board never pairs by itself.
//! - [`link`] holds the rules a live connection follows: when to give up
//!   on a silent BMS and which PINs to try.
//! - [`relay`] holds the Bluetooth passthrough's rules: the stand-in a
//!   phone app connects to while the board holds the BMS.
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

mod adv;
mod candidates;
pub mod link;
mod pairing;
pub mod relay;

pub use adv::{AdvSummary, ad_structures};
pub use candidates::{Candidate, Candidates};
pub use pairing::{MAX_PIN_LEN, Pairing, Pin};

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

/// Builders shared by the tests of several modules.
#[cfg(test)]
mod testing {
    extern crate std;

    use super::Addr;

    pub const ADDR_A: Addr = Addr {
        bytes: [1, 2, 3, 4, 5, 6],
        random: false,
    };
    pub const ADDR_B: Addr = Addr {
        bytes: [6, 5, 4, 3, 2, 1],
        random: true,
    };

    /// Advertising data from `(AD type, payload)` entries.
    pub fn ad(entries: &[(u8, &[u8])]) -> std::vec::Vec<u8> {
        let mut v = std::vec::Vec::new();
        for (ty, payload) in entries {
            v.push(payload.len() as u8 + 1);
            v.push(*ty);
            v.extend_from_slice(payload);
        }
        v
    }
}
