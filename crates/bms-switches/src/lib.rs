//! Switches and buttons on the board's pins that switch the BMS: charging,
//! discharging and the balancer, one part each.
//!
//! The firmware samples each pin every [`SAMPLE_MS`] and hands the level to
//! that part's [`Watcher`], which says when to ask the BMS for something.
//! What it asks for is built around one danger: the pack may power the very
//! computer the board hangs on, so discharging must not go off by accident.
//!
//! - Only a change made while the board runs counts. Where a switch stands
//!   at start-up, or when the BMS comes back, switches nothing: a board that
//!   enforced it could cut its own power again at every start.
//! - A change while no BMS is connected is dropped, not kept for later.
//! - A level counts once it held for [`DEBOUNCE`] samples, and switching
//!   discharging off takes [`HOLD`]: a bouncing contact, a knock or a short
//!   press doesn't do it.
#![no_std]

use bms_core::{BatteryState, FetUpdate};

/// Time between two samples.
pub const SAMPLE_MS: u64 = 10;
/// Samples a level has to hold before it counts: 50 ms.
pub const DEBOUNCE: u32 = 5;
/// Samples it has to hold to switch discharging off: 1 s.
pub const HOLD: u32 = 100;
/// Samples for which a button goes by what it last asked for instead of the
/// reading, which takes a moment to follow: 3 s.
const SETTLE: u32 = 300;

/// What a switch or button switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Function {
    Charge,
    Discharge,
    Balancer,
}

impl Function {
    pub const ALL: [Self; 3] = [Self::Charge, Self::Discharge, Self::Balancer];

    /// Whether the BMS has it on. `None` when it doesn't report it, which
    /// also means that it can't be switched.
    pub fn is_on(self, s: &BatteryState) -> Option<bool> {
        match self {
            Self::Charge => Some(s.charge_fet_on),
            Self::Discharge => Some(s.discharge_fet_on),
            Self::Balancer => s.balancer_enabled,
        }
    }

    /// The request that switches it.
    pub fn update(self, on: bool) -> FetUpdate {
        let mut u = FetUpdate::default();
        *match self {
            Self::Charge => &mut u.charge,
            Self::Discharge => &mut u.discharge,
            Self::Balancer => &mut u.balancer,
        } = Some(on);
        u
    }
}

/// Where the pin rests while the contact is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Pull {
    /// High: the contact goes to GND.
    Up,
    /// Low: the contact goes to 3V3.
    Down,
}

/// How the part behaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Kind {
    /// Stays where it is put: closed is on, open is off.
    Latching,
    /// Springs back: each press switches over.
    Momentary,
}

/// A switch or button, and how it is wired.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Contact {
    pub kind: Kind,
    pub pull: Pull,
}

impl Contact {
    /// Every contact with its name in the setup protocol. The order is the
    /// number saved in flash.
    const NAMES: [(Self, &'static str); 4] = [
        (Self::new(Kind::Latching, Pull::Up), "switch-up"),
        (Self::new(Kind::Latching, Pull::Down), "switch-down"),
        (Self::new(Kind::Momentary, Pull::Up), "button-up"),
        (Self::new(Kind::Momentary, Pull::Down), "button-down"),
    ];

    pub const fn new(kind: Kind, pull: Pull) -> Self {
        Self { kind, pull }
    }

    pub fn all() -> impl Iterator<Item = Self> {
        Self::NAMES.into_iter().map(|(c, _)| c)
    }

    pub fn as_str(self) -> &'static str {
        let own = Self::NAMES.into_iter().find(|(c, _)| *c == self);
        own.map_or("", |(_, name)| name)
    }

    pub fn parse(s: &str) -> Option<Self> {
        let named = Self::NAMES.into_iter().find(|(_, name)| *name == s);
        named.map(|(c, _)| c)
    }

    pub fn to_byte(self) -> u8 {
        Self::all().take_while(|c| *c != self).count() as u8
    }

    pub fn from_byte(b: u8) -> Option<Self> {
        Self::all().nth(b.into())
    }

    /// Whether the contact is closed, from the level of its pin.
    fn is_closed(self, high: bool) -> bool {
        high == (self.pull == Pull::Down)
    }
}

/// Why a flip or a press did nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Ignored {
    NoBms,
    Unsupported,
}

/// Watches one switch or button.
#[derive(Debug)]
pub struct Watcher {
    function: Function,
    contact: Contact,
    /// Closed at the last sample, and for how many samples it has been so.
    closed: bool,
    run: u32,
    /// The position that counts. `None` until the first one is known.
    settled: Option<bool>,
    /// A press that switches discharging off once held long enough.
    armed: bool,
    /// What a button last asked for, and for how many samples that stands.
    asked: Option<(bool, u32)>,
}

impl Watcher {
    pub const fn new(function: Function, contact: Contact) -> Self {
        Self {
            function,
            contact,
            closed: false,
            run: 0,
            settled: None,
            armed: false,
            asked: None,
        }
    }

    pub fn function(&self) -> Function {
        self.function
    }

    /// Takes the pin's level. Returns what to switch the function to, if
    /// this sample settles that, or why nothing happens. `reading` gives the
    /// BMS's state while one is connected; it is only called when needed.
    pub fn sample(
        &mut self,
        high: bool,
        reading: impl FnOnce() -> Option<BatteryState>,
    ) -> Option<Result<bool, Ignored>> {
        let closed = self.contact.is_closed(high);
        self.run = if closed == self.closed {
            self.run.saturating_add(1)
        } else {
            1
        };
        self.closed = closed;
        self.asked = self
            .asked
            .and_then(|(on, left)| Some((on, left.checked_sub(1)?)));
        match self.contact.kind {
            Kind::Latching => self.switch(reading),
            Kind::Momentary => self.button(reading),
        }
    }

    /// Whether the position changed. The first one known is no change.
    fn settle(&mut self, samples: u32) -> bool {
        if self.settled == Some(self.closed) || self.run < samples {
            return false;
        }
        self.settled.replace(self.closed).is_some()
    }

    /// Asks also for what the reading already shows: it may be behind a
    /// flip a moment ago.
    fn switch(
        &mut self,
        reading: impl FnOnce() -> Option<BatteryState>,
    ) -> Option<Result<bool, Ignored>> {
        let on = self.closed;
        let cuts = self.function == Function::Discharge && !on && self.settled.is_some();
        if !self.settle(if cuts { HOLD } else { DEBOUNCE }) {
            return None;
        }
        Some(self.now(reading).map(|_| on))
    }

    fn button(
        &mut self,
        reading: impl FnOnce() -> Option<BatteryState>,
    ) -> Option<Result<bool, Ignored>> {
        let changed = self.settle(DEBOUNCE);
        if self.settled != Some(true) {
            self.armed = false;
            return None;
        }
        let held = self.armed && self.closed && self.run >= HOLD;
        if !changed && !held {
            return None;
        }
        let on = match self.now(reading) {
            Ok(on) => on,
            Err(e) => {
                self.armed = false;
                return Some(Err(e));
            }
        };
        self.armed = !held && on && self.function == Function::Discharge;
        // Held, but discharging went off by itself meanwhile.
        if self.armed || (held && !on) {
            return None;
        }
        self.asked = Some((!on, SETTLE));
        Some(Ok(!on))
    }

    /// Whether the function is on now, as far as anyone can tell.
    fn now(&self, reading: impl FnOnce() -> Option<BatteryState>) -> Result<bool, Ignored> {
        let state = reading().ok_or(Ignored::NoBms)?;
        let on = self.function.is_on(&state).ok_or(Ignored::Unsupported)?;
        Ok(self.asked.map_or(on, |(asked, _)| asked))
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;

    const SWITCH: Contact = Contact::new(Kind::Latching, Pull::Up);
    const BUTTON: Contact = Contact::new(Kind::Momentary, Pull::Up);

    fn pack() -> BatteryState {
        BatteryState {
            charge_fet_on: true,
            discharge_fet_on: true,
            balancer_enabled: Some(true),
            ..BatteryState::default()
        }
    }

    /// A contact and the BMS it acts on. `follows`: the readings show a
    /// request at once.
    struct Bench {
        watcher: Watcher,
        bms: Option<BatteryState>,
        follows: bool,
    }

    impl Bench {
        /// Started with the contact as given, long enough ago to count.
        fn new(function: Function, contact: Contact, closed: bool) -> Self {
            let mut b = Self {
                watcher: Watcher::new(function, contact),
                bms: Some(pack()),
                follows: true,
            };
            assert_eq!(b.hold(closed, 2 * HOLD), [], "acted at start-up");
            b
        }

        fn hold(&mut self, closed: bool, samples: u32) -> Vec<Result<bool, Ignored>> {
            let high = closed == (self.watcher.contact.pull == Pull::Down);
            let mut got = Vec::new();
            for _ in 0..samples {
                let bms = self.bms.clone();
                let Some(r) = self.watcher.sample(high, || bms) else {
                    continue;
                };
                got.push(r);
                if let (Ok(on), true, Some(s)) = (r, self.follows, &mut self.bms) {
                    match self.watcher.function {
                        Function::Charge => s.charge_fet_on = on,
                        Function::Discharge => s.discharge_fet_on = on,
                        Function::Balancer => s.balancer_enabled = Some(on),
                    }
                }
            }
            got
        }

        fn press(&mut self, samples: u32) -> Vec<Result<bool, Ignored>> {
            let mut got = self.hold(true, samples);
            got.extend(self.hold(false, DEBOUNCE));
            got
        }
    }

    #[test]
    fn a_switch_follows_its_flips_and_not_its_start_position() {
        for f in Function::ALL {
            for pull in [Pull::Up, Pull::Down] {
                let c = Contact::new(Kind::Latching, pull);
                // `new` checks that neither position does anything by itself.
                let mut b = Bench::new(f, c, false);
                assert_eq!(b.hold(true, HOLD), [Ok(true)]);
                assert_eq!(b.hold(false, HOLD), [Ok(false)]);
                let mut b = Bench::new(f, c, true);
                assert_eq!(b.hold(false, 2 * HOLD), [Ok(false)]);
            }
        }
    }

    #[test]
    fn a_button_switches_over_on_each_press() {
        for f in [Function::Charge, Function::Balancer] {
            let mut b = Bench::new(f, BUTTON, false);
            assert_eq!(b.press(DEBOUNCE), [Ok(false)]);
            assert_eq!(b.press(5 * HOLD), [Ok(true)]);
        }
    }

    #[test]
    fn a_button_held_at_start_up_does_nothing() {
        let mut b = Bench::new(Function::Discharge, BUTTON, true);
        assert_eq!(b.hold(true, 5 * HOLD), []);
        assert_eq!(b.hold(false, HOLD), []);
        assert_eq!(b.press(HOLD), [Ok(false)]);
    }

    #[test]
    fn bounces_and_noise_do_nothing() {
        for contact in Contact::all() {
            let mut b = Bench::new(Function::Charge, contact, false);
            for _ in 0..HOLD {
                assert_eq!(b.hold(true, DEBOUNCE - 1), []);
                assert_eq!(b.hold(false, 1), []);
            }
        }
    }

    #[test]
    fn discharging_goes_off_only_after_a_second() {
        let mut b = Bench::new(Function::Discharge, BUTTON, false);
        assert_eq!(b.press(HOLD - 1), []);
        // Two short presses don't add up.
        assert_eq!(b.press(HOLD - 1), []);
        assert_eq!(b.press(HOLD), [Ok(false)]);
        // On again at once, and holding on doesn't take it back.
        assert_eq!(b.hold(true, DEBOUNCE), [Ok(true)]);
        assert_eq!(b.hold(true, 5 * HOLD), []);

        let mut b = Bench::new(Function::Discharge, SWITCH, true);
        assert_eq!(b.hold(false, HOLD - 1), []);
        assert_eq!(b.hold(true, HOLD), []);
        assert_eq!(b.hold(false, HOLD), [Ok(false)]);
        assert_eq!(b.hold(true, DEBOUNCE), [Ok(true)]);
    }

    #[test]
    fn a_flip_without_a_bms_is_dropped_for_good() {
        for contact in [SWITCH, BUTTON] {
            for f in Function::ALL {
                let mut b = Bench::new(f, contact, false);
                b.bms = None;
                assert_eq!(b.hold(true, HOLD), [Err(Ignored::NoBms)]);
                b.bms = Some(pack());
                assert_eq!(b.hold(true, 5 * HOLD), []);
            }
        }
        // Gone while the button is held.
        let mut b = Bench::new(Function::Discharge, BUTTON, false);
        assert_eq!(b.hold(true, HOLD / 2), []);
        b.bms = None;
        assert_eq!(b.hold(true, HOLD), [Err(Ignored::NoBms)]);
        b.bms = Some(pack());
        assert_eq!(b.hold(true, HOLD), []);
    }

    #[test]
    fn a_bms_without_a_balancer_switch_is_left_alone() {
        for contact in [SWITCH, BUTTON] {
            let mut b = Bench::new(Function::Balancer, contact, false);
            b.bms = Some(BatteryState::default());
            assert_eq!(b.hold(true, HOLD), [Err(Ignored::Unsupported)]);
        }
    }

    #[test]
    fn quick_changes_dont_wait_for_the_readings() {
        let mut b = Bench::new(Function::Charge, BUTTON, false);
        b.follows = false;
        assert_eq!(b.press(DEBOUNCE), [Ok(false)]);
        assert_eq!(b.press(DEBOUNCE), [Ok(true)]);
        assert_eq!(b.press(DEBOUNCE), [Ok(false)]);
        // The BMS never did it: what it reports counts again.
        b.hold(false, SETTLE);
        assert_eq!(b.press(DEBOUNCE), [Ok(false)]);

        let mut b = Bench::new(Function::Charge, SWITCH, true);
        b.follows = false;
        assert_eq!(b.hold(false, DEBOUNCE), [Ok(false)]);
        assert_eq!(b.hold(true, DEBOUNCE), [Ok(true)]);
    }

    #[test]
    fn names_and_bytes_roundtrip() {
        for (i, c) in Contact::all().enumerate() {
            assert_eq!(Contact::parse(c.as_str()), Some(c));
            assert_eq!(usize::from(c.to_byte()), i);
            assert_eq!(Contact::from_byte(c.to_byte()), Some(c));
        }
        assert_eq!(Contact::parse(""), None);
        assert_eq!(Contact::from_byte(4), None);
        assert_eq!(Contact::from_byte(0xFF), None);
    }

    #[test]
    fn any_reading_will_do() {
        for state in bms_core::garbage::states() {
            for f in Function::ALL {
                let mut w = Watcher::new(f, BUTTON);
                for high in [true, false, true].into_iter().cycle().take(9) {
                    for _ in 0..HOLD {
                        let _ = w.sample(high, || Some(state.clone()));
                    }
                }
            }
        }
    }
}
