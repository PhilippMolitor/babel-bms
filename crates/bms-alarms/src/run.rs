//! Runs the rules: which alarms are active, and what the pins do about it.
//!
//! Times are milliseconds on any clock that only goes forward.

use bms_core::BatteryState;

use crate::rule::{Rule, Settings, Sound};
use crate::{MAX_RULES, Trigger};

/// A beep and the pause after it.
const BEEP_MS: u64 = 150;
const BEEP_EVERY_MS: u64 = 300;
/// Beeps in a row.
const BEEPS: u64 = 3;
/// From one row of beeps to the next while an alarm repeats.
const REPEAT_MS: u64 = 4_000;
/// How long a test keeps the output on, and the buzzer beeping.
const TEST_MS: u64 = 1_000;

/// What an alarm acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Output {
    Buzzer,
    /// The pin for a relay or anything else.
    Out,
}

/// What the pins do now: on or off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Drive {
    pub buzzer: bool,
    pub out: bool,
}

/// Where a rule stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Phase {
    #[default]
    Quiet,
    /// The trigger holds since then, but not long enough yet.
    Waiting {
        since: u64,
    },
    Active {
        since: u64,
        silenced: bool,
    },
}

/// The rules at work.
#[derive(Debug, Default)]
pub struct Alarms {
    settings: Settings,
    /// One per rule.
    phases: [Phase; MAX_RULES],
    /// A test of one pin, and when it began.
    test: Option<(Output, u64)>,
}

impl Alarms {
    pub fn new(settings: Settings) -> Self {
        Self {
            settings,
            ..Self::default()
        }
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Takes changed rules. One that stayed the same goes on where it was,
    /// wherever it is in the list now: an edit next to it mustn't let go of
    /// the output or start the beeping over.
    pub fn set(&mut self, settings: Settings) {
        let mut phases = [Phase::Quiet; MAX_RULES];
        if settings.enabled && self.settings.enabled {
            for (to, rule) in phases.iter_mut().zip(&settings.rules.0) {
                let mut old = self.settings.rules.0.iter().zip(self.phases);
                *to = old.find(|(r, _)| *r == rule).map_or(*to, |(_, p)| p);
            }
        }
        self.settings = settings;
        self.phases = phases;
    }

    /// Checks every rule against the reading, `None` while there is no fresh
    /// one. Call it at least once a second.
    pub fn update(&mut self, now: u64, reading: Option<&BatteryState>) {
        if !self.settings.enabled {
            return;
        }
        for (phase, rule) in self.phases.iter_mut().zip(&self.settings.rules.0) {
            let active = matches!(phase, Phase::Active { .. });
            if !rule.trigger.holds(reading, active) {
                *phase = Phase::Quiet;
                continue;
            }
            let since = match *phase {
                Phase::Quiet => now,
                Phase::Waiting { since } => since,
                Phase::Active { .. } => continue,
            };
            *phase = if now.saturating_sub(since) >= u64::from(rule.secs) * 1000 {
                Phase::Active {
                    since: now,
                    silenced: false,
                }
            } else {
                Phase::Waiting { since }
            };
        }
    }

    /// The active alarms: their rule, since when, and whether silenced.
    fn active_rules(&self) -> impl Iterator<Item = (&Rule, u64, bool)> {
        let all = self.settings.rules.0.iter().zip(self.phases);
        all.filter_map(|(rule, phase)| match phase {
            Phase::Active { since, silenced } => Some((rule, since, silenced)),
            _ => None,
        })
    }

    /// The active alarms, bit 0 for the first rule.
    pub fn active(&self) -> u8 {
        let on = |p: &Phase| matches!(p, Phase::Active { .. });
        let bits = self.phases.iter().enumerate();
        bits.fold(0, |all, (i, p)| all | (on(p) as u8) << i)
    }

    /// Whether an alarm keeps the buzzer beeping, so that there is something
    /// to silence.
    pub fn ringing(&self) -> bool {
        self.active_rules()
            .any(|(r, _, silenced)| r.sound == Sound::Repeat && !silenced)
    }

    /// Stops the beeping for the alarms active now. The next one beeps
    /// again, and so does one of these that ended and came back. The output
    /// stays as it is.
    pub fn silence(&mut self) {
        for p in &mut self.phases {
            if let Phase::Active { silenced, .. } = p {
                *silenced = true;
            }
        }
    }

    /// Tries one pin for a moment, whatever the rules say.
    pub fn test(&mut self, now: u64, output: Output) {
        self.test = Some((output, now));
    }

    /// Whether the pins may still change by themselves: `false` until the
    /// next command while the alarms are off.
    pub fn is_busy(&self, now: u64) -> bool {
        self.settings.enabled || self.tested(now).is_some()
    }

    fn tested(&self, now: u64) -> Option<(Output, u64)> {
        let running = |(_, at): &(Output, u64)| now.saturating_sub(*at) < TEST_MS;
        self.test.filter(running)
    }

    /// What the pins do at this moment. Beeps need this every 50 ms or so.
    pub fn drive(&self, now: u64) -> Drive {
        let test = self.tested(now);
        let row = |since: u64| {
            let ms = now.saturating_sub(since);
            ms < BEEPS * BEEP_EVERY_MS && ms % BEEP_EVERY_MS < BEEP_MS
        };
        let sounding = self.active_rules().filter_map(|(r, since, silenced)| {
            let passed = now.saturating_sub(since);
            match r.sound {
                _ if silenced => None,
                Sound::None => None,
                Sound::Once => (passed < REPEAT_MS).then_some((since, since)),
                Sound::Repeat => Some((since, now - passed % REPEAT_MS)),
            }
        });
        // One rhythm at a time, the newest alarm's: two rows of beeps on top
        // of each other are one long noise.
        let beep = match test {
            Some((Output::Buzzer, at)) => row(at),
            _ => sounding.max().is_some_and(|(_, start)| row(start)),
        };
        Drive {
            buzzer: beep,
            out: matches!(test, Some((Output::Out, _))) || self.active_rules().any(|(r, ..)| r.out),
        }
    }

    /// The trigger of rule `i`, for the log.
    pub fn trigger(&self, i: usize) -> Option<&Trigger> {
        self.settings.rules.0.get(i).map(|r| &r.trigger)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;
    use crate::Rules;

    const TICK: u64 = 50;

    fn settings(rules: &str) -> Settings {
        Settings {
            enabled: true,
            rules: Rules::parse(rules).unwrap(),
        }
    }

    fn cells(mv: &[u16]) -> Option<BatteryState> {
        Some(BatteryState {
            soc_percent: 50,
            cell_mv: mv.iter().copied().collect(),
            ..BatteryState::default()
        })
    }

    fn soc(soc_percent: u8) -> Option<BatteryState> {
        Some(BatteryState {
            soc_percent,
            ..BatteryState::default()
        })
    }

    struct Bench {
        alarms: Alarms,
        now: u64,
    }

    impl Bench {
        fn new(rules: &str) -> Self {
            Self {
                alarms: Alarms::new(settings(rules)),
                now: 1_000_000,
            }
        }

        /// Runs with the same reading for a while. Returns how many beeps
        /// began.
        fn run(&mut self, reading: &Option<BatteryState>, ms: u64) -> usize {
            let mut beeps = 0;
            let mut was = self.alarms.drive(self.now).buzzer;
            for _ in 0..ms / TICK {
                self.now += TICK;
                self.alarms.update(self.now, reading.as_ref());
                let on = self.alarms.drive(self.now).buzzer;
                beeps += (on && !was) as usize;
                was = on;
            }
            beeps
        }

        fn out(&self) -> bool {
            self.alarms.drive(self.now).out
        }
    }

    #[test]
    fn an_alarm_starts_past_its_limit_and_ends_where_it_clears() {
        let mut b = Bench::new("cell>3600,3500,0s,out");
        for (mv, on) in [
            (3600, false),
            (3601, true),
            (3501, true),
            (3500, false),
            // Back between the two: not a new alarm.
            (3600, false),
        ] {
            b.run(&cells(&[3300, mv]), TICK);
            assert_eq!(b.out(), on, "{mv}");
            assert_eq!(b.alarms.active(), on as u8, "{mv}");
        }
    }

    #[test]
    fn cells_and_sensors_are_judged_by_the_worst_one() {
        let t = |c: &[i16]| {
            Some(BatteryState {
                temperatures: c.iter().map(|c| bms_core::DeciCelsius(*c)).collect(),
                ..BatteryState::default()
            })
        };
        for (rule, reading, on) in [
            ("cell>3600,0s", cells(&[3300, 3650, 3300]), true),
            ("cell<3000,0s", cells(&[3300, 2900, 3300]), true),
            ("cell<3000,0s", cells(&[3300, 3650]), false),
            ("delta>100,0s", cells(&[3300, 3450]), true),
            ("temp>450,0s", t(&[200, 460]), true),
            ("temp<0,0s", t(&[200, -10]), true),
            // No sensor, no cells: nothing to judge.
            ("temp<0,0s", t(&[]), false),
            ("cell<3000,0s", cells(&[]), false),
        ] {
            let mut b = Bench::new(rule);
            b.run(&reading, TICK);
            assert_eq!(b.alarms.active() != 0, on, "{rule}");
        }
    }

    #[test]
    fn currents_count_in_their_own_direction() {
        let i = |current_ma| {
            Some(BatteryState {
                current_ma,
                ..BatteryState::default()
            })
        };
        let mut b = Bench::new("charge>1000,0s;discharge>1000,0s;discharge<500,0s");
        for (ma, active) in [(2000, 0b101), (-2000, 0b010), (0, 0b100), (i32::MIN, 0b010)] {
            b.run(&i(ma), TICK);
            assert_eq!(b.alarms.active(), active, "{ma}");
        }
    }

    #[test]
    fn a_short_dip_is_no_alarm() {
        let mut b = Bench::new("soc<10,5s,repeat,out");
        for _ in 0..5 {
            assert_eq!(b.run(&soc(5), 4_900), 0);
            b.run(&soc(50), TICK);
        }
        assert_eq!(b.alarms.active(), 0);
        b.run(&soc(5), 5_000 + TICK);
        assert_eq!(b.alarms.active(), 1);
        assert!(b.out());
    }

    #[test]
    fn once_beeps_a_row_and_repeat_goes_on() {
        let mut b = Bench::new("soc<10,0s,once");
        assert_eq!(b.run(&soc(5), 60_000), 3);
        assert!(!b.alarms.ringing());
        let mut b = Bench::new("soc<10,0s,repeat");
        assert_eq!(b.run(&soc(5), 5 * REPEAT_MS), 15);
        assert!(b.alarms.ringing());
        // Ended: quiet at once.
        assert_eq!(b.run(&soc(50), 60_000), 0);
    }

    #[test]
    fn two_alarms_dont_beep_over_each_other() {
        let mut b = Bench::new("soc<10,0s,repeat;soc<5,0s,repeat");
        b.run(&soc(8), 250);
        // The second one starts in the first one's pause.
        assert_eq!(b.run(&soc(3), REPEAT_MS), 3);
    }

    #[test]
    fn silence_holds_until_an_alarm_is_new() {
        let mut b = Bench::new("soc<10,0s,repeat,out;soc<5,0s,repeat");
        b.run(&soc(8), 1_000);
        b.alarms.silence();
        assert!(!b.alarms.ringing());
        assert_eq!(b.run(&soc(8), 60_000), 0);
        // The output isn't silenced.
        assert!(b.out());
        assert_eq!(b.run(&soc(3), 1_000), 3);
        assert!(b.alarms.ringing());
        b.alarms.silence();
        b.run(&soc(50), 1_000);
        assert_eq!(b.run(&soc(8), 1_000), 3);
    }

    #[test]
    fn stale_data_ends_alarms_and_starts_its_own() {
        let mut b = Bench::new("soc<10,0s,out");
        b.run(&soc(5), 1_000);
        assert!(b.out());
        b.run(&None, TICK);
        assert!(!b.out());

        let mut b = Bench::new("no-data,60s,out;fault,0s");
        assert_eq!(b.run(&None, 59_000), 0);
        assert!(!b.out());
        b.run(&None, 2_000);
        assert!(b.out());
        assert_eq!(b.alarms.active(), 0b01);
        let mut faulty = soc(50);
        faulty.as_mut().unwrap().faults.short_circuit = true;
        b.run(&faulty, TICK);
        assert_eq!(b.alarms.active(), 0b10);
    }

    #[test]
    fn switched_off_nothing_happens() {
        let mut off = settings("soc<10,0s,repeat,out");
        off.enabled = false;
        let mut b = Bench::new("soc<10,0s,repeat,out");
        b.run(&soc(5), 1_000);
        b.alarms.set(off);
        assert_eq!(b.alarms.drive(b.now), Drive::default());
        assert_eq!(b.run(&soc(5), 60_000), 0);
        assert_eq!((b.alarms.active(), b.out()), (0, false));
    }

    #[test]
    fn an_edit_leaves_the_other_alarms_alone() {
        let mut b = Bench::new("soc<10,0s,repeat;soc<20,0s,out");
        b.run(&soc(5), 1_000);
        b.alarms.silence();
        // The first is gone, the second moves up, another is new.
        b.alarms.set(settings("soc<20,0s,out;cell>3600"));
        assert!(b.out());
        b.alarms.set(settings("cell>3600;soc<20,0s,out;soc<15,0s"));
        assert_eq!(b.alarms.active(), 0b010);
        b.run(&soc(5), TICK);
        assert_eq!(b.alarms.active(), 0b110);
    }

    #[test]
    fn a_test_moves_its_pin_only_and_ends() {
        let mut b = Bench::new("soc<10");
        b.alarms.set(Settings::default());
        assert!(!b.alarms.is_busy(b.now));
        b.alarms.test(b.now, Output::Out);
        assert!(b.alarms.is_busy(b.now));
        let on = |b: &Bench| (b.alarms.drive(b.now).buzzer, b.out());
        assert_eq!(on(&b), (false, true));
        assert_eq!(b.run(&None, TEST_MS), 0);
        assert_eq!(on(&b), (false, false));
        assert!(!b.alarms.is_busy(b.now));
        b.alarms.test(b.now, Output::Buzzer);
        assert_eq!(on(&b), (true, false));
        // The first beep began with the test.
        assert_eq!(b.run(&None, 10 * TEST_MS), 2);
    }

    #[test]
    fn any_reading_will_do() {
        let mut b = Bench::new(
            "cell>3600,0s,out;soc<10,0s,once;temp<0,0s;delta>100,0s;\
             voltage<40000,0s;charge>20000,0s;discharge>20000,0s,repeat;fault,0s",
        );
        let seen: Vec<u8> = bms_core::garbage::states()
            .map(|s| {
                b.run(&Some(s), 2 * TICK);
                b.alarms.active()
            })
            .collect();
        // Each rule had its turn.
        assert_eq!(seen.iter().fold(0, |a, b| a | b), 0xFF);
        // A clock that jumps back is no reason to crash.
        b.alarms.update(0, None);
        let _ = (b.alarms.drive(0), b.alarms.is_busy(0));
    }
}
