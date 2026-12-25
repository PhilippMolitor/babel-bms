//! The groups of settings: each is saved, and can be lost, on its own.

use core::fmt;

/// One record in flash. The number is its key there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Group {
    /// The paired BMS and its PIN.
    Pairing = 0,
    Can = 1,
    Hotspot = 2,
    /// Bluetooth or wired UART, and the UART protocol.
    Link = 3,
    /// The USB battery. Unused on the ESP32-C3, which has none.
    Hid = 4,
    /// The stand-in for phone apps.
    Relay = 5,
    /// Which feature uses which pins.
    Pins = 6,
    /// Which display is connected.
    Display = 7,
    /// What the display shows.
    Layout = 8,
    Mqtt = 9,
    /// The network UPS.
    Nut = 10,
    /// The home WiFi network.
    Wifi = 11,
    /// The Home Assistant broadcast.
    Bthome = 12,
    Alarms = 13,
}

impl Group {
    pub const ALL: [Self; 14] = [
        Self::Pairing,
        Self::Can,
        Self::Hotspot,
        Self::Link,
        Self::Hid,
        Self::Relay,
        Self::Pins,
        Self::Display,
        Self::Layout,
        Self::Mqtt,
        Self::Nut,
        Self::Wifi,
        Self::Bthome,
        Self::Alarms,
    ];

    /// As the setup protocol spells it: the command that sets it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pairing => "pair",
            Self::Can => "can",
            Self::Hotspot => "hotspot",
            Self::Link => "link",
            Self::Hid => "hid",
            Self::Relay => "relay",
            Self::Pins => "pins",
            Self::Display => "disp",
            Self::Layout => "layout",
            Self::Mqtt => "mqtt",
            Self::Nut => "nut",
            Self::Wifi => "wifi",
            Self::Bthome => "bthome",
            Self::Alarms => "alarms",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|g| g.as_str() == s)
    }
}

/// A set of groups.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Groups(pub(crate) u16);

impl Groups {
    pub const NONE: Self = Self(0);

    pub const fn contains(self, g: Group) -> bool {
        self.0 >> g as u16 & 1 == 1
    }

    #[must_use]
    pub const fn with(self, g: Group) -> Self {
        Self(self.0 | 1 << g as u16)
    }

    #[must_use]
    pub const fn without(self, g: Group) -> Self {
        Self(self.0 & !(1 << g as u16))
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn iter(self) -> impl Iterator<Item = Group> {
        Group::ALL.into_iter().filter(move |g| self.contains(*g))
    }

    /// Names with `,` between them; none for an empty string.
    pub fn parse(s: &str) -> Option<Self> {
        s.split(',')
            .filter(|_| !s.is_empty())
            .try_fold(Self::NONE, |all, g| Some(all.with(Group::parse(g)?)))
    }
}

/// The names with `,` between them.
impl fmt::Display for Groups {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, g) in self.iter().enumerate() {
            if i > 0 {
                f.write_str(",")?;
            }
            f.write_str(g.as_str())?;
        }
        Ok(())
    }
}

impl fmt::Debug for Groups {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Groups({self})")
    }
}
