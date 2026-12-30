//! Averages over the last readings, and which way the current flows.
//!
//! A BMS may report each reading as a single sample, so on a changing load
//! two in a row can be far apart. The state's own current and voltage stay
//! the latest reading; what needs a steadier value takes it from here, and
//! gets the same one in every output.

use crate::{BatteryState, IDLE_CURRENT_MA};

/// How long the current has to go another way before that counts.
pub const FLOW_HOLD_MS: u64 = 3_000;

/// Which way the current flows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Flow {
    Idle,
    Charging,
    Discharging,
}

impl Flow {
    /// The way a single reading says.
    pub const fn of(current_ma: i32) -> Self {
        if current_ma > IDLE_CURRENT_MA {
            Self::Charging
        } else if current_ma < -IDLE_CURRENT_MA {
            Self::Discharging
        } else {
            Self::Idle
        }
    }
}

/// Averages of the readings up to this one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Averages {
    /// Current over the last minute, or since the current last changed its
    /// way if that is shorter.
    pub current_ma: Option<i32>,
    /// Pack voltage over the last minute.
    pub voltage_mv: Option<u32>,
    /// Power over the last 10 s, `None` until there are readings from all of
    /// them.
    pub power_10s_mw: Option<i64>,
}

/// The mean of what came in during the last `N` steps of time.
#[derive(Debug, Clone)]
struct Rolling<const N: usize> {
    step_ms: u64,
    /// The sum and number of values in each step.
    steps: [(i64, u32); N],
    /// The latest step, counted from time 0.
    latest: u64,
}

impl<const N: usize> Rolling<N> {
    const fn new(window_ms: u64) -> Self {
        Self {
            step_ms: window_ms / N as u64,
            steps: [(0, 0); N],
            latest: 0,
        }
    }

    fn clear(&mut self) {
        self.steps = [(0, 0); N];
    }

    fn push(&mut self, now_ms: u64, value: i64) {
        let step = now_ms / self.step_ms;
        // The steps since the latest one had no values.
        for passed in 0..step.saturating_sub(self.latest).min(N as u64) {
            if let Some(s) = self.steps.get_mut(((step - passed) % N as u64) as usize) {
                *s = (0, 0);
            }
        }
        self.latest = step;
        if let Some((sum, count)) = self.steps.get_mut((step % N as u64) as usize) {
            *sum = sum.saturating_add(value);
            *count = count.saturating_add(1);
        }
    }

    fn mean(&self) -> Option<i64> {
        let sum = self.steps.iter().fold(0i64, |a, s| a.saturating_add(s.0));
        let count: i64 = self.steps.iter().map(|s| i64::from(s.1)).sum();
        sum.checked_div(count)
    }

    /// The mean once there are values from the whole window.
    fn full_mean(&self) -> Option<i64> {
        self.steps
            .iter()
            .all(|s| s.1 > 0)
            .then(|| self.mean())
            .flatten()
    }
}

/// The sum of every power reading so far. The difference between two of
/// these gives the average in between.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PowerTotal {
    sum_mw: i64,
    readings: u32,
}

impl PowerTotal {
    /// Average power in milliwatts since `before`, `None` without a reading
    /// since then.
    pub fn average_since(&self, before: &Self) -> Option<i64> {
        let readings = self.readings.wrapping_sub(before.readings);
        self.sum_mw
            .wrapping_sub(before.sum_mw)
            .checked_div(i64::from(readings))
    }
}

/// Takes every reading and works out the averages for all outputs.
#[derive(Debug, Clone)]
pub struct Tracker {
    current: Rolling<12>,
    voltage: Rolling<12>,
    power: Rolling<5>,
    total: PowerTotal,
    flow: Option<Flow>,
    /// When the current last went the way `flow` says.
    flow_seen_ms: u64,
}

impl Default for Tracker {
    fn default() -> Self {
        Self::new()
    }
}

impl Tracker {
    pub const fn new() -> Self {
        Self {
            current: Rolling::new(60_000),
            voltage: Rolling::new(60_000),
            power: Rolling::new(10_000),
            total: PowerTotal {
                sum_mw: 0,
                readings: 0,
            },
            flow: None,
            flow_seen_ms: 0,
        }
    }

    /// Starts over, for when the BMS was lost: what comes next may be
    /// another pack. [`Tracker::total`] goes on.
    pub fn restart(&mut self) {
        *self = Self {
            total: self.total,
            ..Self::new()
        };
    }

    /// Takes a reading made at `now_ms`, on any clock that only goes forward.
    pub fn push(&mut self, now_ms: u64, reading: &BatteryState) {
        let now = Flow::of(reading.current_ma);
        if self.flow == Some(now) {
            self.flow_seen_ms = now_ms;
        } else if self.flow.is_none() || now_ms.saturating_sub(self.flow_seen_ms) >= FLOW_HOLD_MS {
            self.flow = Some(now);
            self.flow_seen_ms = now_ms;
            // The current from before says nothing about the time left now.
            self.current.clear();
        }
        let power = reading.power_mw();
        self.current.push(now_ms, reading.current_ma.into());
        self.voltage.push(now_ms, reading.voltage_mv.into());
        self.power.push(now_ms, power);
        self.total = PowerTotal {
            sum_mw: self.total.sum_mw.wrapping_add(power),
            readings: self.total.readings.wrapping_add(1),
        };
    }

    /// Writes the averages and the flow into `state`.
    pub fn apply(&self, state: &mut BatteryState) {
        state.flow = self.flow;
        state.averages = Averages {
            current_ma: self.current.mean().and_then(|v| v.try_into().ok()),
            voltage_mv: self.voltage.mean().and_then(|v| v.try_into().ok()),
            power_10s_mw: self.power.full_mean(),
        };
    }

    pub const fn total(&self) -> PowerTotal {
        self.total
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(current_ma: i32) -> BatteryState {
        BatteryState {
            voltage_mv: 50_000,
            current_ma,
            remaining_mah: 50_000,
            full_charge_mah: 100_000,
            ..Default::default()
        }
    }

    /// A tracker, its clock, and what the outputs get.
    struct Bench(Tracker, u64);

    impl Bench {
        fn new() -> Self {
            Self(Tracker::new(), 1_000_000)
        }

        /// One reading, a second after the last.
        fn read(&mut self, ma: i32) -> BatteryState {
            self.1 += 1000;
            let mut s = reading(ma);
            self.0.push(self.1, &s);
            self.0.apply(&mut s);
            s
        }
    }

    #[test]
    fn a_jumping_current_gives_a_steady_time_left() {
        let mut b = Bench::new();
        for _ in 0..60 {
            b.read(-5_000);
            b.read(-15_000);
        }
        let (low, high) = (b.read(-5_000), b.read(-15_000));
        // The reading itself stays as the BMS said it.
        assert_eq!((low.current_ma, high.current_ma), (-5_000, -15_000));
        // 50 Ah at 10 A, within 2 %.
        for s in [low, high] {
            let left = s.time_to_empty_s().unwrap();
            assert!(left.abs_diff(5 * 3600) < 360, "{left}");
        }
    }

    #[test]
    fn old_readings_leave_the_average() {
        let mut b = Bench::new();
        for _ in 0..100 {
            b.read(-20_000);
        }
        let mut last = b.read(-10_000);
        for _ in 0..60 {
            last = b.read(-10_000);
        }
        assert_eq!(last.averages.current_ma, Some(-10_000));
        // Nor do they stay through a silence.
        b.1 += 3_600_000;
        assert_eq!(b.read(-7_000).averages.current_ma, Some(-7_000));
    }

    #[test]
    fn a_short_change_of_direction_does_not_count() {
        let mut b = Bench::new();
        assert!(b.read(-5_000).is_discharging());
        for _ in 0..20 {
            assert!(b.read(200).is_discharging());
            assert!(b.read(0).is_discharging());
            assert!(b.read(-200).is_discharging());
        }
        // Not even when the readings in between disagree with each other.
        assert!(b.read(5_000).is_discharging());
        assert!(b.read(0).is_discharging());
        let s = b.read(5_000);
        assert!(s.is_charging());
        // The time to full comes from the charging current alone.
        assert_eq!(s.time_to_empty_s(), None);
        assert_eq!(s.time_to_full_s(), Some(10 * 3600));
    }

    #[test]
    fn power_needs_the_whole_ten_seconds() {
        let mut b = Bench::new();
        assert_eq!(b.read(-1_000).averages.power_10s_mw, None);
        for _ in 0..10 {
            b.read(-1_000);
        }
        assert_eq!(b.read(-1_000).averages.power_10s_mw, Some(-50_000));
        // A gap in the middle, and it isn't known again.
        b.1 += 5_000;
        assert_eq!(b.read(-1_000).averages.power_10s_mw, None);
    }

    #[test]
    fn the_total_tells_the_average_between_two_moments() {
        let mut b = Bench::new();
        b.read(-9_000);
        let before = b.0.total();
        assert_eq!(b.0.total().average_since(&before), None);
        b.read(-1_000);
        b.0.restart();
        b.read(-3_000);
        assert_eq!(b.0.total().average_since(&before), Some(-100_000));
    }

    #[test]
    fn a_restart_forgets_the_last_pack() {
        let mut b = Bench::new();
        for _ in 0..30 {
            b.read(-20_000);
        }
        b.0.restart();
        let s = b.read(4_000);
        assert!(s.is_charging());
        assert_eq!(s.averages.current_ma, Some(4_000));
        assert_eq!(s.averages.power_10s_mw, None);
    }
}
