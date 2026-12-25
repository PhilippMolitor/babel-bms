//! The `SECRET` lines: the passwords and PINs saved on the board, for a
//! backup of its settings. No other reply has them.

use core::fmt::{self, Write};

use heapless::String;

use crate::codec::{arg, decode, encode_into};

/// The longest one: the password for an MQTT broker.
pub const MAX_SECRET: usize = mqtt_out::settings::MAX_PASS;

/// What a password or PIN is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum SecretOf {
    /// The PIN of the paired BMS.
    Bms,
    /// The PIN phone apps are asked for (`RELAY`).
    App,
    Hotspot,
    Wifi,
    /// The setup page on the home network.
    Page,
    Mqtt,
    Nut,
}

impl SecretOf {
    /// In the order the board sends them.
    pub const ALL: [Self; 7] = [
        Self::Bms,
        Self::App,
        Self::Hotspot,
        Self::Wifi,
        Self::Page,
        Self::Mqtt,
        Self::Nut,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bms => "bms",
            Self::App => "app",
            Self::Hotspot => "hotspot",
            Self::Wifi => "wifi",
            Self::Page => "page",
            Self::Mqtt => "mqtt",
            Self::Nut => "nut",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|o| o.as_str() == s)
    }
}

/// A saved password or PIN. `Debug` leaves the value out, so it doesn't end
/// up in a log.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret {
    pub of: SecretOf,
    pub value: String<MAX_SECRET>,
}

impl Secret {
    /// `None` when there is none: an empty value.
    pub fn new(of: SecretOf, value: &str) -> Option<Self> {
        let value = String::try_from(value).ok()?;
        (!value.is_empty()).then_some(Self { of, value })
    }

    pub(crate) fn parse(l: &str) -> Option<Self> {
        let value: String<MAX_SECRET> = decode(arg(l, "value")?)?;
        Self::new(SecretOf::parse(arg(l, "of")?)?, &value)
    }

    pub(crate) fn write<W: Write>(&self, w: &mut W) -> fmt::Result {
        write!(w, "SECRET of={} value=", self.of.as_str())?;
        encode_into(w, &self.value)
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Secret({})", self.of.as_str())
    }
}

#[cfg(feature = "defmt")]
impl defmt::Format for Secret {
    fn format(&self, f: defmt::Formatter<'_>) {
        defmt::write!(f, "Secret({})", self.of);
    }
}
