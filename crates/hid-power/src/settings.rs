//! What the computer is told about the pack, set from the setup app.
//!
//! Operating systems treat a USB Power Device differently
//! (`docs/research.md` §2): Windows makes it a system battery, macOS and Linux a UPS. To macOS
//! and Linux, "on battery" means the mains failed: they alert at once and
//! count down to shutdown. [`OnBattery`] picks when the board claims that.

/// When the board tells the computer it runs on the pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum OnBattery {
    /// Whenever the pack discharges, like a laptop battery. Best on Windows.
    Always,
    /// Only once the charge is at the warning level and falling. Until then
    /// the computer sees external power, so macOS and Linux don't raise a
    /// UPS power-failure alert the moment the board is plugged in.
    #[default]
    WhenLow,
    /// Never: the charge is shown, but the computer never warns or shuts
    /// down because of it.
    Never,
}

impl OnBattery {
    pub const ALL: [Self; 3] = [Self::Always, Self::WhenLow, Self::Never];

    /// The setup protocol's name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::WhenLow => "low",
            Self::Never => "never",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.as_str() == s)
    }
}

/// The computer-side settings, kept in flash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Settings {
    /// Show the pack to the computer as a battery at all. Off, the board's
    /// HID interface carries a vendor-defined collection no OS treats as a
    /// battery ([`crate::DISABLED_DESCRIPTOR`]). Read at start-up.
    pub enabled: bool,
    pub on_battery: OnBattery,
    /// The low-battery warning level, in percent.
    pub warning_percent: u8,
    /// The level at which the board asks the computer to shut down, in percent.
    pub shutdown_percent: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl Settings {
    /// Off until switched on in the setup app. Then: battery power only when
    /// low, warn at 20 %, shut down at 5 %.
    pub const DEFAULT: Self = Self {
        enabled: false,
        on_battery: OnBattery::WhenLow,
        warning_percent: 20,
        shutdown_percent: 5,
    };

    /// What a board without saved settings did before the battery became
    /// opt-in. A board set up back then keeps it.
    pub const EARLIER_DEFAULT: Self = Self {
        enabled: true,
        ..Self::DEFAULT
    };

    pub const LEN: usize = 7;
    /// Highest warning level the app offers.
    pub const MAX_WARNING: u8 = 95;
    const MAGIC: [u8; 2] = *b"HD";

    /// Shutdown below warning, both inside 1..=[`Self::MAX_WARNING`].
    pub fn is_valid(&self) -> bool {
        self.shutdown_percent >= 1
            && self.shutdown_percent < self.warning_percent
            && self.warning_percent <= Self::MAX_WARNING
    }

    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let mut b = [
            Self::MAGIC[0],
            Self::MAGIC[1],
            self.enabled as u8,
            self.on_battery as u8,
            self.warning_percent,
            self.shutdown_percent,
            0,
        ];
        b[6] = checksum(&b[..6]);
        b
    }

    /// `None` for erased, foreign, damaged or invalid bytes.
    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        let b = b.get(..Self::LEN)?;
        if b.get(..2)? != Self::MAGIC || *b.get(6)? != checksum(b.get(..6)?) || *b.get(2)? > 1 {
            return None;
        }
        let s = Self {
            enabled: *b.get(2)? == 1,
            on_battery: *OnBattery::ALL.get(usize::from(*b.get(3)?))?,
            warning_percent: *b.get(4)?,
            shutdown_percent: *b.get(5)?,
        };
        s.is_valid().then_some(s)
    }
}

fn checksum(b: &[u8]) -> u8 {
    b.iter().fold(0x5Bu8, |a, &x| a.rotate_left(1) ^ x)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_roundtrip() {
        for on_battery in OnBattery::ALL {
            for enabled in [false, true] {
                let s = Settings {
                    enabled,
                    on_battery,
                    warning_percent: 30,
                    shutdown_percent: 10,
                };
                assert_eq!(Settings::from_bytes(&s.to_bytes()), Some(s));
            }
        }
    }

    #[test]
    fn rejects_erased_damaged_and_invalid_bytes() {
        assert_eq!(Settings::from_bytes(&[0xFF; Settings::LEN]), None);
        assert_eq!(Settings::from_bytes(&[]), None);
        let mut b = Settings::default().to_bytes();
        b[4] ^= 1;
        assert_eq!(Settings::from_bytes(&b), None);
        // A valid checksum over invalid levels.
        let bad = Settings {
            warning_percent: 5,
            shutdown_percent: 5,
            ..Settings::default()
        };
        assert_eq!(Settings::from_bytes(&bad.to_bytes()), None);
        // An unknown mode.
        let mut b = Settings::default().to_bytes();
        b[3] = 7;
        b[6] = checksum(&b[..6]);
        assert_eq!(Settings::from_bytes(&b), None);
    }

    #[test]
    fn the_battery_is_opt_in() {
        assert!(!Settings::default().enabled);
        // Boards set up when it wasn't keep it.
        assert!(Settings::EARLIER_DEFAULT.enabled && Settings::EARLIER_DEFAULT.is_valid());
    }

    #[test]
    fn levels() {
        assert!(Settings::default().is_valid());
        let s = |w, sh| Settings {
            warning_percent: w,
            shutdown_percent: sh,
            ..Settings::default()
        };
        assert!(!s(20, 0).is_valid());
        assert!(!s(20, 20).is_valid());
        assert!(!s(96, 5).is_valid());
        assert!(s(95, 94).is_valid());
    }

    #[test]
    fn mode_names() {
        for m in OnBattery::ALL {
            assert_eq!(OnBattery::parse(m.as_str()), Some(m));
        }
        assert_eq!(OnBattery::parse("sometimes"), None);
    }
}
