//! Alarms: rules such as "cell above 3.6 V" or "below 10 %", and what they
//! do to a buzzer and to an output pin (a relay, a lamp, a fan).
//!
//! - [`Rule`]: what to watch ([`Trigger`]), how long it has to hold, and what
//!   happens then. [`Settings`] is the list of them, as saved in flash and
//!   sent over the setup protocol (`ALARMS`).
//! - [`Alarms`]: runs the rules on the readings and says what the buzzer and
//!   the output do at any moment. The firmware only moves the pins.
//!
//! Without fresh readings every alarm on a reading ends, and the output goes
//! back to rest: nobody knows whether the reason still holds. Whoever needs
//! the output to act then adds a rule for that ([`Trigger::NoData`]).
#![no_std]

mod rule;
mod run;

pub use rule::{Limit, Metric, Rule, Rules, Settings, Side, Sound, Trigger};
pub use run::{Alarms, Drive, Output};

/// The most rules a board keeps.
pub const MAX_RULES: usize = 8;

/// The level of a pin while its part is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Active {
    High,
    Low,
}

/// What a buzzer needs from its pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Buzzer {
    /// It makes its own tone while the pin is at this level ("active").
    Level(Active),
    /// It only follows the pin, so the board makes the tone ("passive").
    Tone,
}

/// The tone for a passive buzzer. Small piezo discs are loudest between 2
/// and 4 kHz.
pub const TONE_HZ: u32 = 2700;

impl Buzzer {
    pub const ALL: [Self; 3] = [
        Self::Level(Active::High),
        Self::Level(Active::Low),
        Self::Tone,
    ];

    /// Its name in the setup protocol.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Level(a) => a.as_str(),
            Self::Tone => "tone",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|b| b.as_str() == s)
    }
}

impl Active {
    pub const ALL: [Self; 2] = [Self::High, Self::Low];

    /// Its name in the setup protocol.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Low => "low",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.as_str() == s)
    }
}
