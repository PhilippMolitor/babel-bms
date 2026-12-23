//! The `ALARMS` line: the rules, all in one line, and what they are doing.

use core::fmt::{self, Write};

use bms_alarms::{MAX_RULES, Output, Rules, Settings};

use crate::codec::{arg, args, parse_bool};
use crate::reply::{parse_list, write_list};

/// Something to do once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum AlarmAction {
    /// Stop the beeping for the alarms active now.
    Silence,
    /// Beep, or switch the output on, for a second.
    Test(Output),
}

impl AlarmAction {
    const ALL: [Self; 3] = [
        Self::Silence,
        Self::Test(Output::Buzzer),
        Self::Test(Output::Out),
    ];

    fn as_str(self) -> &'static str {
        match self {
            Self::Silence => "silence",
            Self::Test(Output::Buzzer) => "test-buzzer",
            Self::Test(Output::Out) => "test-out",
        }
    }
}

/// Changes to the alarms; `None` keeps a setting as it is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct AlarmsUpdate {
    pub enabled: Option<bool>,
    /// Replaces the whole list.
    pub rules: Option<Rules>,
    pub action: Option<AlarmAction>,
}

impl AlarmsUpdate {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// `settings` with these changes.
    pub fn apply(&self, settings: &Settings) -> Settings {
        Settings {
            enabled: self.enabled.unwrap_or(settings.enabled),
            rules: self.rules.as_ref().unwrap_or(&settings.rules).clone(),
        }
    }

    /// `None` if a value is malformed.
    pub(crate) fn parse(l: &str) -> Option<Self> {
        let mut u = Self::default();
        for (k, v) in args(l) {
            match k {
                "on" => u.enabled = Some(parse_bool(v)?),
                "rules" => u.rules = Some(Rules::parse(v)?),
                "do" => {
                    let mut all = AlarmAction::ALL.into_iter();
                    u.action = Some(all.find(|a| a.as_str() == v)?);
                }
                _ => {}
            }
        }
        Some(u)
    }

    pub(crate) fn write<W: Write>(&self, w: &mut W) -> fmt::Result {
        if let Some(on) = self.enabled {
            write!(w, " on={}", on as u8)?;
        }
        if let Some(rules) = &self.rules {
            w.write_str(" rules=")?;
            rules.write(w)?;
        }
        if let Some(a) = self.action {
            write!(w, " do={}", a.as_str())?;
        }
        Ok(())
    }
}

/// The alarms' settings and state, as in an `ALARMS` line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct AlarmsStatus {
    pub settings: Settings,
    /// The rules whose alarm is on now, bit 0 for the first.
    pub active: u8,
    /// One of them keeps the buzzer beeping: there is something to silence.
    pub ringing: bool,
}

impl AlarmsStatus {
    /// Whether rule `i`'s alarm is on.
    pub fn is_active(&self, i: usize) -> bool {
        i < MAX_RULES && self.active >> i & 1 == 1
    }

    pub(crate) fn parse(l: &str) -> Option<Self> {
        let numbers: heapless::Vec<u8, MAX_RULES> = parse_list(arg(l, "active")?)?;
        let mut active = 0;
        for n in numbers {
            active |= 1u8.checked_shl(n.into())?;
        }
        Some(Self {
            settings: Settings {
                enabled: parse_bool(arg(l, "on")?)?,
                rules: Rules::parse(arg(l, "rules")?)?,
            },
            active,
            ringing: parse_bool(arg(l, "ringing")?)?,
        })
    }

    pub(crate) fn write<W: Write>(&self, w: &mut W) -> fmt::Result {
        write!(w, " on={} rules=", self.settings.enabled as u8)?;
        self.settings.rules.write(w)?;
        write_list(w, "active", (0..MAX_RULES).filter(|i| self.is_active(*i)))?;
        write!(w, " ringing={}", self.ringing as u8)
    }
}
