//! Made-up packs for the demo: how a battery behaves under a changing load,
//! as its BMS would report it.

use bms_ble::{Addr, BmsKind};
use bms_core::{BatteryState, DeciCelsius, FetUpdate, Tracker};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Chemistry {
    /// 3.6 V cells, as in scooters and e-bikes.
    LiIon,
    /// 3.2 V cells, as in solar storage.
    LiFePo4,
}

impl Chemistry {
    /// A resting cell's voltage in mV at 0, 10, .. 100 % charge.
    const fn curve(self) -> [f64; 11] {
        match self {
            Self::LiIon => [
                3000.0, 3420.0, 3520.0, 3580.0, 3630.0, 3690.0, 3770.0, 3860.0, 3950.0, 4050.0,
                4180.0,
            ],
            Self::LiFePo4 => [
                2800.0, 3200.0, 3230.0, 3255.0, 3275.0, 3285.0, 3292.0, 3312.0, 3325.0, 3332.0,
                3420.0,
            ],
        }
    }

    fn cell_mv(self, charge: f64) -> f64 {
        let at = charge.clamp(0.0, 1.0) * 10.0;
        let curve = self.curve();
        let point = |i: usize| curve.get(i).copied().unwrap_or(4180.0);
        let i = at as usize;
        point(i) + (point((i + 1).min(10)) - point(i)) * at.fract()
    }
}

/// A pack with its BMS.
#[derive(Debug, PartialEq)]
pub(crate) struct Spec {
    pub(crate) kind: BmsKind,
    pub(crate) name: &'static str,
    pub(crate) addr: Addr,
    pub(crate) rssi: i8,
    chemistry: Chemistry,
    cells: u8,
    design_mah: f64,
    /// Charge at the start, 0..=1.
    charge: f64,
    cycles: u16,
    /// What its load takes at most.
    peak_ma: f64,
    /// The BMS reports its balancer switch (only JK does).
    balancer: bool,
}

const fn addr(b: [u8; 6]) -> Addr {
    let [a, b, c, d, e, f] = b;
    Addr {
        bytes: [f, e, d, c, b, a],
        random: false,
    }
}

/// The pack the demo starts with: an e-bike's.
pub(crate) const BIKE: Spec = Spec {
    kind: BmsKind::Jk,
    name: "JK-BD6A17S8P",
    addr: addr([0xC8, 0x47, 0x80, 0x12, 0x3D, 0x5E]),
    rssi: -52,
    chemistry: Chemistry::LiIon,
    cells: 13,
    design_mah: 21_000.0,
    charge: 0.74,
    cycles: 63,
    peak_ma: 24_000.0,
    balancer: true,
};

pub(crate) const VAN: Spec = Spec {
    kind: BmsKind::Jbd,
    name: "JBD-SP04S034",
    addr: addr([0xA4, 0xC1, 0x37, 0x20, 0x6B, 0x91]),
    rssi: -63,
    chemistry: Chemistry::LiFePo4,
    cells: 4,
    design_mah: 105_000.0,
    charge: 0.58,
    cycles: 112,
    peak_ma: 30_000.0,
    balancer: false,
};

pub(crate) const STORAGE: Spec = Spec {
    kind: BmsKind::Daly,
    name: "DL-41181201189F",
    addr: addr([0x41, 0x18, 0x12, 0x01, 0x18, 0x9F]),
    rssi: -74,
    chemistry: Chemistry::LiFePo4,
    cells: 16,
    design_mah: 104_000.0,
    charge: 0.81,
    cycles: 41,
    peak_ma: 45_000.0,
    balancer: false,
};

pub(crate) const SCOOTER: Spec = Spec {
    kind: BmsKind::Ant,
    name: "ANT-BLE20PHUB",
    addr: addr([0x20, 0xA1, 0x11, 0x02, 0x23, 0x45]),
    rssi: -83,
    chemistry: Chemistry::LiIon,
    cells: 20,
    design_mah: 40_000.0,
    charge: 0.46,
    cycles: 187,
    peak_ma: 60_000.0,
    balancer: false,
};

/// What a scan finds.
pub(crate) const NEARBY: [&Spec; 4] = [&BIKE, &VAN, &STORAGE, &SCOOTER];

/// One round of the load: in use, a break, then on a charger.
const ROUND_S: f64 = 150.0;
const BREAK_AT_S: f64 = 105.0;
const CHARGE_AT_S: f64 = 115.0;

/// The longest step worked out at once: a browser wakes a hidden tab rarely.
const STEP_MS: u64 = 500;
/// How often a board reads its BMS.
const READ_MS: u64 = 1_000;

#[derive(Debug, Clone)]
pub(crate) struct Pack {
    pub(crate) spec: &'static Spec,
    ms: u64,
    charge: f64,
    ma: f64,
    /// Above the surroundings, in °C.
    heat: f64,
    /// How far the cells are apart, 1 at the start.
    spread: f64,
    /// Nearly empty: only charging until it is full.
    filling: bool,
    charge_fet: bool,
    discharge_fet: bool,
    balancer: bool,
    /// The averages the board keeps, and when it reads the BMS next.
    tracker: Tracker,
    read_at: u64,
}

impl Pack {
    pub(crate) fn new(spec: &'static Spec) -> Self {
        Self {
            spec,
            ms: 0,
            charge: spec.charge,
            ma: 0.0,
            heat: 3.0,
            spread: 1.0,
            filling: false,
            charge_fet: true,
            discharge_fet: true,
            balancer: true,
            tracker: Tracker::new(),
            read_at: 0,
        }
    }

    /// Lets `ms` pass; more than a minute counts as a minute.
    pub(crate) fn run(&mut self, ms: u64) {
        let mut left = ms.min(60_000);
        while left > 0 {
            let step = left.min(STEP_MS);
            self.step(step);
            left -= step;
        }
    }

    fn step(&mut self, ms: u64) {
        self.ms += ms;
        let dt = ms as f64 / 1000.0;
        // Towards the wanted current within a second or two.
        self.ma += (self.wanted_ma() - self.ma) * (dt / 0.8).min(1.0);
        self.charge = (self.charge + self.ma * dt / 3600.0 / self.full_mah()).clamp(0.0, 1.0);
        let load = self.ma.abs() / self.spec.peak_ma;
        self.heat += (14.0 * load - self.heat) * dt / 120.0;
        let settles = if self.balancer { 0.35 } else { 2.0 };
        self.spread += (settles - self.spread) * dt / 90.0;
        self.filling = self.charge < if self.filling { 0.9 } else { 0.12 };
        if self.ms >= self.read_at {
            self.read_at = self.ms + READ_MS;
            let reading = self.reading();
            self.tracker.push(self.ms, &reading);
        }
    }

    /// The current at the pack's terminals; positive charges.
    fn wanted_ma(&self) -> f64 {
        let t = self.ms as f64 / 1000.0;
        let round = t % ROUND_S;
        if self.filling || round >= CHARGE_AT_S {
            if self.charge_fet && self.charge < 0.99 {
                return self.spec.peak_ma * 0.3;
            }
        } else if round < BREAK_AT_S && self.discharge_fet {
            let effort =
                0.42 + 0.25 * (t / 6.1).sin() + 0.18 * (t / 2.3).sin() + 0.12 * (t / 17.0).cos();
            return -self.spec.peak_ma * effort.clamp(0.04, 1.0);
        }
        0.0
    }

    fn full_mah(&self) -> f64 {
        self.spec.design_mah * 0.97
    }

    /// Switches as the BMS would.
    pub(crate) fn switch(&mut self, u: &FetUpdate) {
        (self.charge_fet, self.discharge_fet) = u.resolve((self.charge_fet, self.discharge_fet));
        self.balancer = u.balancer.unwrap_or(self.balancer);
    }

    /// What the board makes of the BMS's reading.
    pub(crate) fn state(&self) -> BatteryState {
        let mut s = self.reading();
        self.tracker.apply(&mut s);
        s
    }

    /// What the BMS reports.
    fn reading(&self) -> BatteryState {
        let load = self.ma / self.spec.peak_ma;
        // The voltage sags under load and rises on a charger.
        let mean = self.spec.chemistry.cell_mv(self.charge) + 55.0 * load;
        let cell = |i: u8| {
            // Neighbours differ a little, and one cell lags behind.
            let own = f64::from(u16::from(i) * 7 % 11) - 5.0;
            let weak = if i == 6 % self.spec.cells { -11.0 } else { 0.0 };
            (mean + (own + weak + 6.0 * load * own.signum()) * self.spread).round() as u16
        };
        let warm = |share: f64| DeciCelsius(((21.5 + self.heat * share) * 10.0) as i16);
        BatteryState {
            voltage_mv: (0..self.spec.cells).map(|i| u32::from(cell(i))).sum(),
            current_ma: self.ma as i32,
            remaining_mah: (self.charge * self.full_mah()) as u32,
            full_charge_mah: self.full_mah() as u32,
            design_mah: self.spec.design_mah as u32,
            soc_percent: (self.charge * 100.0).round() as u8,
            cycle_count: self.spec.cycles,
            charge_fet_on: self.charge_fet,
            discharge_fet_on: self.discharge_fet,
            cell_mv: (0..self.spec.cells).map(cell).collect(),
            temperatures: [warm(1.0), warm(0.8), warm(1.3)].into_iter().collect(),
            balancer_enabled: self.spec.balancer.then_some(self.balancer),
            ..BatteryState::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_within_what_its_cells_can_do() {
        for spec in NEARBY {
            let (lo, hi) = match spec.chemistry {
                Chemistry::LiIon => (2900, 4250),
                Chemistry::LiFePo4 => (2700, 3500),
            };
            let mut p = Pack::new(spec);
            let mut least = 100;
            // Two days, a minute at a time.
            for _ in 0..2 * 24 * 60 {
                p.run(60_000);
                let s = p.state();
                assert_eq!(s.cell_mv.len(), usize::from(spec.cells));
                assert!(s.cell_mv.iter().all(|mv| (lo..hi).contains(mv)), "{s:?}");
                assert!(s.remaining_mah <= s.full_charge_mah && s.soc_percent <= 100);
                least = least.min(s.soc_percent);
            }
            assert!(least >= 8, "{} ran flat: {least}", spec.name);
        }
    }

    #[test]
    fn is_used_and_charged_in_turn() {
        let mut p = Pack::new(&BIKE);
        p.run(30_000);
        assert!(p.state().is_discharging());
        p.run(60_000);
        p.run(35_000);
        assert!(p.state().is_charging());
    }

    #[test]
    fn a_switch_stops_its_current() {
        let off = |charge, discharge| FetUpdate {
            charge,
            discharge,
            balancer: None,
        };
        let mut p = Pack::new(&BIKE);
        p.run(30_000);
        p.switch(&off(None, Some(false)));
        p.run(10_000);
        assert!(!p.state().is_discharging() && !p.state().discharge_fet_on);
        p.switch(&off(Some(false), Some(true)));
        p.run(55_000);
        p.run(30_000);
        assert!(!p.state().is_charging(), "{:?}", p.state());
    }

    #[test]
    fn balancing_brings_the_cells_together() {
        let after = |on| {
            let mut p = Pack::new(&BIKE);
            p.switch(&FetUpdate {
                balancer: Some(on),
                ..FetUpdate::default()
            });
            (0..5).for_each(|_| p.run(60_000));
            p.state().cell_delta_mv().unwrap()
        };
        assert!(after(true) < after(false));
        // Only JK tells its switch.
        assert_eq!(Pack::new(&VAN).state().balancer_enabled, None);
    }
}
