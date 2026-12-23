//! What an alarm watches and does, in flash and in the setup protocol.

use core::fmt::{self, Write};
use core::ops::RangeInclusive;

use bms_core::BatteryState;
use heapless::Vec;

use crate::MAX_RULES;

/// A number of the pack that can cross a limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Metric {
    /// Charge level in percent.
    Soc,
    /// Any cell, in millivolts: the highest one for a limit above, the
    /// lowest for one below.
    Cell,
    /// Highest minus lowest cell, in millivolts.
    Delta,
    /// Pack voltage in millivolts.
    Voltage,
    /// Charging current in milliamps, 0 while not charging.
    Charge,
    /// Discharging current in milliamps, 0 while not discharging.
    Discharge,
    /// Any temperature sensor, in tenths of a degree Celsius: the highest or
    /// the lowest one, as with cells.
    Temperature,
}

impl Metric {
    /// The order is the number saved in flash.
    pub const ALL: [Self; 7] = [
        Self::Soc,
        Self::Cell,
        Self::Delta,
        Self::Voltage,
        Self::Charge,
        Self::Discharge,
        Self::Temperature,
    ];

    /// Its name in the setup protocol.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Soc => "soc",
            Self::Cell => "cell",
            Self::Delta => "delta",
            Self::Voltage => "voltage",
            Self::Charge => "charge",
            Self::Discharge => "discharge",
            Self::Temperature => "temp",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.as_str() == s)
    }

    /// The limits it can have.
    pub const fn range(self) -> RangeInclusive<i32> {
        match self {
            Self::Soc => 0..=100,
            Self::Cell | Self::Delta => 0..=5_000,
            Self::Voltage => 0..=200_000,
            Self::Charge | Self::Discharge => 0..=500_000,
            Self::Temperature => -400..=1_500,
        }
    }

    /// How far back over a limit `at` the reading usually has to go before
    /// the alarm ends, so that one hovering at the limit isn't a new alarm
    /// each time.
    pub fn gap(self, at: i32) -> i32 {
        let part = |of: i32, least: i32| (at / of).max(least);
        match self {
            Self::Soc => 2,
            Self::Cell => 50,
            Self::Delta => 10,
            Self::Voltage => part(100, 100),
            Self::Charge | Self::Discharge => part(10, 200),
            Self::Temperature => 20,
        }
    }

    /// The reading a limit on `side` is about, if the BMS reports it.
    fn read(self, side: Side, s: &BatteryState) -> Option<i32> {
        let above = side == Side::Above;
        match self {
            Self::Soc => Some(s.soc_percent.into()),
            Self::Cell => if above {
                s.max_cell_mv()
            } else {
                s.min_cell_mv()
            }
            .map(i32::from),
            Self::Delta => s.cell_delta_mv().map(i32::from),
            Self::Voltage => Some(i32::try_from(s.voltage_mv).unwrap_or(i32::MAX)),
            Self::Charge => Some(s.current_ma.max(0)),
            Self::Discharge => Some(s.current_ma.saturating_neg().max(0)),
            Self::Temperature => if above {
                s.max_temperature()
            } else {
                s.min_temperature()
            }
            .map(|t| t.0.into()),
        }
    }
}

/// On which side of a limit the alarm is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Side {
    Above,
    Below,
}

/// A limit, and where the alarm ends again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Limit {
    pub metric: Metric,
    pub side: Side,
    /// The alarm starts past this.
    pub at: i32,
    /// It ends once the reading is back here: at `at` or on its good side.
    pub clear: i32,
}

impl Limit {
    /// A limit that ends after the usual gap ([`Metric::gap`]).
    pub fn new(metric: Metric, side: Side, at: i32) -> Self {
        let gap = metric.gap(at);
        let back = match side {
            Side::Above => at.saturating_sub(gap),
            Side::Below => at.saturating_add(gap),
        };
        let range = metric.range();
        Self {
            metric,
            side,
            at,
            clear: back.max(*range.start()).min(*range.end()),
        }
    }

    pub fn is_valid(&self) -> bool {
        let range = self.metric.range();
        let ordered = match self.side {
            Side::Above => self.clear <= self.at,
            Side::Below => self.clear >= self.at,
        };
        ordered && range.contains(&self.at) && range.contains(&self.clear)
    }

    /// The reading the limit is about, if the BMS reports it: what the setup
    /// app shows next to the limit.
    pub fn reading(&self, s: &BatteryState) -> Option<i32> {
        self.metric.read(self.side, s)
    }

    /// Whether the reading is past the limit, or, for an alarm that is
    /// `active`, not yet back.
    fn holds(&self, s: &BatteryState, active: bool) -> bool {
        let limit = if active { self.clear } else { self.at };
        let past = |v: i32| match self.side {
            Side::Above => v > limit,
            Side::Below => v < limit,
        };
        self.reading(s).is_some_and(past)
    }
}

/// What starts an alarm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Trigger {
    Limit(Limit),
    /// The BMS reports one of its protections.
    Fault,
    /// No fresh reading from the BMS.
    NoData,
}

impl Trigger {
    /// `reading` is `None` while there is no fresh one.
    pub(crate) fn holds(&self, reading: Option<&BatteryState>, active: bool) -> bool {
        match self {
            Self::Limit(l) => reading.is_some_and(|s| l.holds(s, active)),
            Self::Fault => reading.is_some_and(|s| s.faults.any()),
            Self::NoData => reading.is_none(),
        }
    }
}

/// What the buzzer does about an alarm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Sound {
    #[default]
    None,
    /// A few beeps when it starts.
    Once,
    /// Beeps until it ends or someone silences it.
    Repeat,
}

/// One alarm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Rule {
    pub trigger: Trigger,
    /// How long the trigger has to hold first, in seconds.
    pub secs: u16,
    pub sound: Sound,
    /// Keeps the output on while the alarm lasts.
    pub out: bool,
}

impl Rule {
    pub const MAX_SECS: u16 = 600;
    /// Bytes in flash.
    const LEN: usize = 12;

    /// A rule with the usual wait: a motor starting pulls the voltage down
    /// for a moment, and a BMS may take a while to answer. It does nothing
    /// yet but show as active.
    pub fn new(trigger: Trigger) -> Self {
        Self {
            trigger,
            secs: match trigger {
                Trigger::Limit(_) => 5,
                Trigger::Fault => 0,
                Trigger::NoData => 60,
            },
            sound: Sound::None,
            out: false,
        }
    }

    pub fn is_valid(&self) -> bool {
        let limit = match &self.trigger {
            Trigger::Limit(l) => l.is_valid(),
            Trigger::Fault | Trigger::NoData => true,
        };
        limit && self.secs <= Self::MAX_SECS
    }

    /// `cell>3600,3550,5s,repeat,out`: what to watch, where it ends again,
    /// the wait, the sound, `out` for the output. Left out: the usual end
    /// and wait, no sound, no output.
    pub fn parse(s: &str) -> Option<Self> {
        let mut parts = s.split(',');
        let mut rule = Self::new(match parts.next()? {
            "fault" => Trigger::Fault,
            "no-data" => Trigger::NoData,
            limit => {
                let (name, at, side) = match (limit.split_once('>'), limit.split_once('<')) {
                    (Some((name, at)), None) => (name, at, Side::Above),
                    (None, Some((name, at))) => (name, at, Side::Below),
                    _ => return None,
                };
                Trigger::Limit(Limit::new(Metric::parse(name)?, side, at.parse().ok()?))
            }
        });
        for part in parts {
            match part {
                "once" => rule.sound = Sound::Once,
                "repeat" => rule.sound = Sound::Repeat,
                "out" => rule.out = true,
                _ => match (part.strip_suffix('s'), &mut rule.trigger) {
                    (Some(secs), _) => rule.secs = secs.parse().ok()?,
                    (None, Trigger::Limit(l)) => l.clear = part.parse().ok()?,
                    _ => return None,
                },
            }
        }
        rule.is_valid().then_some(rule)
    }

    /// As [`Self::parse`] reads it, nothing usual left out.
    pub fn write(&self, w: &mut impl Write) -> fmt::Result {
        match &self.trigger {
            Trigger::Limit(l) => {
                let side = match l.side {
                    Side::Above => '>',
                    Side::Below => '<',
                };
                write!(w, "{}{side}{},{}", l.metric.as_str(), l.at, l.clear)?;
            }
            Trigger::Fault => w.write_str("fault")?,
            Trigger::NoData => w.write_str("no-data")?,
        }
        write!(w, ",{}s", self.secs)?;
        w.write_str(match self.sound {
            Sound::None => "",
            Sound::Once => ",once",
            Sound::Repeat => ",repeat",
        })?;
        if self.out {
            w.write_str(",out")?;
        }
        Ok(())
    }

    fn to_bytes(self) -> [u8; Self::LEN] {
        let (kind, side, at, clear) = match self.trigger {
            Trigger::Limit(l) => {
                let kind = Metric::ALL.iter().take_while(|m| **m != l.metric).count();
                (kind as u8, l.side, l.at, l.clear)
            }
            Trigger::Fault => (FAULT, Side::Above, 0, 0),
            Trigger::NoData => (NO_DATA, Side::Above, 0, 0),
        };
        let flags = self.out as u8 | ((side == Side::Below) as u8) << 1 | (self.sound as u8) << 2;
        let [s0, s1] = self.secs.to_le_bytes();
        let [a0, a1, a2, a3] = at.to_le_bytes();
        let [c0, c1, c2, c3] = clear.to_le_bytes();
        [kind, flags, s0, s1, a0, a1, a2, a3, c0, c1, c2, c3]
    }

    fn from_bytes(b: &[u8; Self::LEN]) -> Option<Self> {
        let [kind, flags, s0, s1, a0, a1, a2, a3, c0, c1, c2, c3] = *b;
        let trigger = match kind {
            FAULT => Trigger::Fault,
            NO_DATA => Trigger::NoData,
            _ => Trigger::Limit(Limit {
                metric: *Metric::ALL.get(usize::from(kind))?,
                side: if flags & 2 == 0 {
                    Side::Above
                } else {
                    Side::Below
                },
                at: i32::from_le_bytes([a0, a1, a2, a3]),
                clear: i32::from_le_bytes([c0, c1, c2, c3]),
            }),
        };
        let rule = Self {
            trigger,
            secs: u16::from_le_bytes([s0, s1]),
            sound: *[Sound::None, Sound::Once, Sound::Repeat].get(usize::from(flags >> 2))?,
            out: flags & 1 != 0,
        };
        rule.is_valid().then_some(rule)
    }
}

/// Triggers without a limit, in flash, where the others have their metric.
const FAULT: u8 = 0x80;
const NO_DATA: u8 = 0x81;
/// "No more rules" in flash.
const END: u8 = 0xFF;

/// The rules, in the order the app shows them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Rules(pub Vec<Rule, MAX_RULES>);

impl Rules {
    /// Rules with `;` between them; none for an empty string.
    pub fn parse(s: &str) -> Option<Self> {
        let mut rules = Vec::new();
        for rule in s.split(';').filter(|_| !s.is_empty()) {
            rules.push(Rule::parse(rule)?).ok()?;
        }
        Some(Self(rules))
    }

    pub fn write(&self, w: &mut impl Write) -> fmt::Result {
        for (i, rule) in self.0.iter().enumerate() {
            if i > 0 {
                w.write_char(';')?;
            }
            rule.write(w)?;
        }
        Ok(())
    }
}

/// The alarms as saved. A new board has them off, and no rules.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Settings {
    /// Off: no rule runs, but all are kept.
    pub enabled: bool,
    pub rules: Rules,
}

impl Settings {
    /// Bytes in flash: magic, on or off, the rules, checksum.
    pub const LEN: usize = 4 + MAX_RULES * Rule::LEN + 1;
    const MAGIC: [u8; 3] = *b"AL1";

    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let mut b = [END; Self::LEN];
        let [m0, m1, m2] = Self::MAGIC;
        let head = [m0, m1, m2, self.enabled as u8];
        let rules = self.rules.0.iter().flat_map(|r| r.to_bytes());
        for (to, from) in b.iter_mut().zip(head.into_iter().chain(rules)) {
            *to = from;
        }
        if let Some((sum, body)) = b.split_last_mut() {
            *sum = checksum(body);
        }
        b
    }

    /// `None` for erased, foreign, damaged or invalid bytes.
    pub fn from_bytes(b: &[u8; Self::LEN]) -> Option<Self> {
        let (sum, body) = b.split_last()?;
        let ([m0, m1, m2, enabled], saved) = body.split_first_chunk()?;
        if [*m0, *m1, *m2] != Self::MAGIC || *sum != checksum(body) || *enabled > 1 {
            return None;
        }
        let mut rules = Vec::new();
        let (saved, _) = saved.as_chunks::<{ Rule::LEN }>();
        for rule in saved.iter().take_while(|r| r.first() != Some(&END)) {
            rules.push(Rule::from_bytes(rule)?).ok()?;
        }
        Some(Self {
            enabled: *enabled == 1,
            rules: Rules(rules),
        })
    }
}

fn checksum(b: &[u8]) -> u8 {
    b.iter().fold(0xA7u8, |a, &x| a.rotate_left(1) ^ x)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::string::String;

    use super::*;

    fn all_kinds() -> Settings {
        let rules = "cell>3600,3550,5s,repeat,out;soc<10,12,5s,once;temp<-50,0,600s,out;\
                     delta>100,90,0s;voltage<40000,41000,5s;charge>20000,18000,5s,once;\
                     fault,0s,repeat,out;no-data,60s,out";
        Settings {
            enabled: true,
            rules: Rules::parse(rules).unwrap(),
        }
    }

    #[test]
    fn text_and_bytes_roundtrip() {
        let s = all_kinds();
        assert_eq!(s.rules.0.len(), MAX_RULES);
        let mut line = String::new();
        s.rules.write(&mut line).unwrap();
        assert_eq!(Rules::parse(&line), Some(s.rules.clone()));
        assert!(line.starts_with("cell>3600,3550,5s,repeat,out;soc<10,12,5s,once;"));
        assert_eq!(Settings::from_bytes(&s.to_bytes()), Some(s));
        let none = Settings::default();
        assert!(!none.enabled);
        assert_eq!(Settings::from_bytes(&none.to_bytes()), Some(none));
        assert_eq!(Rules::parse(""), Some(Rules::default()));
    }

    #[test]
    fn what_is_left_out_is_the_usual() {
        for (short, full) in [
            ("cell>3600", "cell>3600,3550,5s"),
            ("cell<3000,out", "cell<3000,3050,5s,out"),
            ("soc<10,repeat", "soc<10,12,5s,repeat"),
            // Never past the metric's own range.
            ("soc<100", "soc<100,100,5s"),
            ("delta>5", "delta>5,0,5s"),
            ("discharge>100000", "discharge>100000,90000,5s"),
            ("fault,once", "fault,0s,once"),
            ("no-data", "no-data,60s"),
        ] {
            let rule = Rule::parse(short).unwrap();
            let mut line = String::new();
            rule.write(&mut line).unwrap();
            assert_eq!(line, full);
            assert_eq!(Rule::parse(full), Some(rule));
        }
    }

    #[test]
    fn malformed_rules_are_refused() {
        for bad in [
            "",
            ";",
            "cell",
            "cell>",
            "cell>x",
            "cell>3600<3500",
            "cells>3600",
            "soc>101",
            "temp<-401",
            "soc<10,9",
            "cell>3600,3601",
            "soc<10,601s",
            "soc<10,-1s",
            "soc<10,s",
            "soc<10,loud",
            "soc<10,",
            "fault>1",
            "fault,5",
            "soc<10;",
        ] {
            let read = Rules::parse(bad);
            assert_eq!(read, None.or(bad.is_empty().then(Rules::default)), "{bad}");
        }
        // One more than fits.
        let nine = ["fault"; MAX_RULES + 1].join(";");
        assert_eq!(Rules::parse(&nine), None);
    }

    #[test]
    fn every_usual_limit_is_valid() {
        for metric in Metric::ALL {
            assert_eq!(Metric::parse(metric.as_str()), Some(metric));
            for side in [Side::Above, Side::Below] {
                for at in metric.range() {
                    let l = Limit::new(metric, side, at);
                    assert!(l.is_valid(), "{l:?}");
                }
            }
        }
    }

    #[test]
    fn refuses_erased_damaged_and_invalid_records() {
        assert_eq!(Settings::from_bytes(&[0xFF; Settings::LEN]), None);
        assert_eq!(Settings::from_bytes(&[0; Settings::LEN]), None);
        let good = all_kinds().to_bytes();
        for i in 0..Settings::LEN {
            let mut b = good;
            b[i] ^= 1;
            assert_eq!(Settings::from_bytes(&b), None, "byte {i}");
        }
        // The checksum holds, the first rule doesn't: an unknown trigger, an
        // unknown sound, a wait too long, an end on the wrong side.
        for (at, value) in [(4, 7), (5, 0x0C), (7, 0xFF), (13, 0xFF)] {
            let mut b = good;
            b[at] = value;
            b[Settings::LEN - 1] = checksum(&b[..Settings::LEN - 1]);
            assert_eq!(Settings::from_bytes(&b), None, "byte {at}");
        }
    }

    #[test]
    fn garbage_never_panics() {
        let good = all_kinds().to_bytes();
        checked_bytes::garbage::feed(&[&good], |input| {
            let mut b = [END; Settings::LEN];
            for (to, from) in b.iter_mut().zip(input) {
                *to = *from;
            }
            let _ = Settings::from_bytes(&b);
            let _ = Rules::parse(&String::from_utf8_lossy(input));
            // Then with a checksum that holds: whatever is read is valid.
            let (sum, body) = b.split_last_mut().unwrap();
            *sum = checksum(body);
            if let Some(s) = Settings::from_bytes(&b) {
                assert!(s.rules.0.iter().all(Rule::is_valid));
            }
        });
        let text = b"cell>3600,3550,5s,repeat,out;soc<10,12,5s,once;fault,0s";
        checked_bytes::garbage::feed(&[text], |input| {
            if let Some(r) = Rules::parse(&String::from_utf8_lossy(input)) {
                assert!(r.0.iter().all(Rule::is_valid));
            }
        });
    }
}
