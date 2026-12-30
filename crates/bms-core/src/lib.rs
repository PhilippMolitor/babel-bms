//! Hardware-independent battery state model.
//!
//! BMS protocol crates (`bms-jbd`, `bms-jk`, `bms-daly`, `bms-ant`) fill a
//! [`BatteryState`]; the outputs read it: `hid-power` turns it into USB HID
//! reports, `vesc-can` and `inverter-can` into CAN frames. Nothing here touches
//! hardware, so it builds and tests on the host.
#![no_std]

mod average;
#[cfg(feature = "garbage")]
pub mod garbage;

use heapless::Vec;

pub use average::{Averages, FLOW_HOLD_MS, Flow, PowerTotal, Tracker};

/// Maximum number of series cells tracked.
pub const MAX_CELLS: usize = 32;
/// Maximum number of temperature probes tracked.
pub const MAX_TEMPS: usize = 8;

/// Temperature in tenths of a degree Celsius.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct DeciCelsius(pub i16);

impl DeciCelsius {
    /// Converts to tenths of a Kelvin (the unit HID Power Devices use).
    pub const fn to_deci_kelvin(self) -> u16 {
        let dk = self.0 as i32 + 2731;
        if dk < 0 { 0 } else { dk as u16 }
    }

    /// Builds from tenths of a Kelvin (the unit JBD reports). A value past
    /// what fits stays at the top instead of wrapping to a negative one.
    pub const fn from_deci_kelvin(dk: u16) -> Self {
        let dc = dk as i32 - 2731;
        Self(if dc > i16::MAX as i32 {
            i16::MAX
        } else {
            dc as i16
        })
    }
}

/// Protection / fault state reported by the BMS, normalised across vendors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Faults {
    pub cell_overvoltage: bool,
    pub cell_undervoltage: bool,
    pub pack_overvoltage: bool,
    pub pack_undervoltage: bool,
    pub charge_overtemp: bool,
    pub charge_undertemp: bool,
    pub discharge_overtemp: bool,
    pub discharge_undertemp: bool,
    pub charge_overcurrent: bool,
    pub discharge_overcurrent: bool,
    pub short_circuit: bool,
    pub frontend_error: bool,
    pub fet_locked: bool,
}

impl Faults {
    /// True if any protection is active.
    pub const fn any(&self) -> bool {
        self.cell_overvoltage
            || self.cell_undervoltage
            || self.pack_overvoltage
            || self.pack_undervoltage
            || self.charge_overtemp
            || self.charge_undertemp
            || self.discharge_overtemp
            || self.discharge_undertemp
            || self.charge_overcurrent
            || self.discharge_overcurrent
            || self.short_circuit
            || self.frontend_error
            || self.fet_locked
    }

    /// True if a protection that stops charging is active.
    pub const fn stops_charge(&self) -> bool {
        self.cell_overvoltage
            || self.pack_overvoltage
            || self.charge_overtemp
            || self.charge_undertemp
            || self.charge_overcurrent
            || self.short_circuit
            || self.frontend_error
    }

    /// True if a protection that stops discharging is active.
    pub const fn stops_discharge(&self) -> bool {
        self.cell_undervoltage
            || self.pack_undervoltage
            || self.discharge_overtemp
            || self.discharge_undertemp
            || self.discharge_overcurrent
            || self.short_circuit
            || self.frontend_error
    }
}

/// Snapshot of everything we know about the pack.
///
/// The numbers are the BMS's latest reading, as it reported them. Only
/// [`flow`](Self::flow) and [`averages`](Self::averages) come from more than
/// one; a [`Tracker`] fills them in.
///
/// Sign convention: `current_ma > 0` means the pack is charging.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct BatteryState {
    /// Pack voltage in millivolts.
    pub voltage_mv: u32,
    /// Pack current in milliamps, positive while charging.
    pub current_ma: i32,
    /// Remaining capacity in milliamp-hours.
    pub remaining_mah: u32,
    /// Full charge capacity in milliamp-hours.
    pub full_charge_mah: u32,
    /// Design (nominal) capacity in milliamp-hours.
    pub design_mah: u32,
    /// State of charge as reported by the BMS, 0..=100.
    pub soc_percent: u8,
    pub cycle_count: u16,
    pub charge_fet_on: bool,
    pub discharge_fet_on: bool,
    pub faults: Faults,
    /// Per-cell voltages in millivolts, if the BMS reported them.
    pub cell_mv: Vec<u16, MAX_CELLS>,
    pub temperatures: Vec<DeciCelsius, MAX_TEMPS>,
    /// True while the BMS is balancing any cell.
    pub balancing: bool,
    /// One bit per cell (bit 0 = cell 1) that is being balanced, if the BMS
    /// reports it per cell. Zero when unknown, even while `balancing` is set.
    pub balancing_cells: u64,
    /// The BMS's balancer switch: whether it may balance at all. `None` when
    /// the BMS doesn't report it, which also means it can't be switched.
    pub balancer_enabled: Option<bool>,
    /// State of health as reported by the BMS, 0..=100, if it reports one.
    pub soh_percent: Option<u8>,
    /// Which way the current flows, without the odd reading that disagrees.
    /// `None` without a [`Tracker`]: the current alone then says it.
    pub flow: Option<Flow>,
    pub averages: Averages,
}

/// Currents smaller than this (in mA) count as idle, to ignore sensor noise.
pub const IDLE_CURRENT_MA: i32 = 50;

impl BatteryState {
    const fn flow(&self) -> Flow {
        match self.flow {
            Some(flow) => flow,
            None => Flow::of(self.current_ma),
        }
    }

    pub const fn is_charging(&self) -> bool {
        matches!(self.flow(), Flow::Charging)
    }

    /// The BMS lets current into the pack.
    pub const fn can_charge(&self) -> bool {
        self.charge_fet_on && !self.faults.stops_charge()
    }

    /// The BMS lets current out of the pack.
    pub const fn can_discharge(&self) -> bool {
        self.discharge_fet_on && !self.faults.stops_discharge()
    }

    pub const fn is_discharging(&self) -> bool {
        matches!(self.flow(), Flow::Discharging)
    }

    /// Pack power right now in milliwatts, positive while charging.
    pub const fn power_mw(&self) -> i64 {
        self.voltage_mv as i64 * self.current_ma as i64 / 1000
    }

    /// The current that says how long the pack lasts: the last minute's, or
    /// the reading's without an average. `None` unless it flows as `way`.
    fn steady_ma(&self, way: Flow) -> Option<u64> {
        let ma = self.averages.current_ma.unwrap_or(self.current_ma);
        (self.flow() == way && Flow::of(ma) == way).then(|| ma.unsigned_abs().into())
    }

    /// Estimated seconds until empty at the last minute's current.
    pub fn time_to_empty_s(&self) -> Option<u32> {
        let ma = self.steady_ma(Flow::Discharging)?;
        Some(sat_u32(self.remaining_mah as u64 * 3600 / ma))
    }

    /// Estimated seconds until full at the last minute's current.
    pub fn time_to_full_s(&self) -> Option<u32> {
        let ma = self.steady_ma(Flow::Charging)?;
        let missing = self.full_charge_mah.saturating_sub(self.remaining_mah) as u64;
        Some(sat_u32(missing * 3600 / ma))
    }

    /// Lowest temperature probe reading.
    pub fn min_temperature(&self) -> Option<DeciCelsius> {
        self.temperatures.iter().copied().min()
    }

    /// Highest temperature probe reading.
    pub fn max_temperature(&self) -> Option<DeciCelsius> {
        self.temperatures.iter().copied().max()
    }

    /// State of health in percent: the BMS's own figure, else full-charge
    /// capacity against design capacity, else 100.
    pub fn soh(&self) -> u8 {
        if let Some(soh) = self.soh_percent {
            return soh.min(100);
        }
        if self.design_mah == 0 {
            return 100;
        }
        (self.full_charge_mah as u64 * 100 / self.design_mah as u64).min(100) as u8
    }

    /// Lowest cell voltage in millivolts.
    pub fn min_cell_mv(&self) -> Option<u16> {
        self.cell_mv.iter().copied().min()
    }

    /// Highest cell voltage in millivolts.
    pub fn max_cell_mv(&self) -> Option<u16> {
        self.cell_mv.iter().copied().max()
    }

    /// Spread between the highest and lowest cell, in millivolts.
    pub fn cell_delta_mv(&self) -> Option<u16> {
        let min = self.cell_mv.iter().min()?;
        let max = self.cell_mv.iter().max()?;
        Some(max - min)
    }
}

/// A request to switch the pack's charge and discharge FETs, and its
/// balancer; `None` leaves one as it is. Each BMS crate turns it into its
/// own write command.
///
/// Switching discharge off cuts the pack's output: anything the pack
/// powers, the computer included, loses power.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct FetUpdate {
    pub charge: Option<bool>,
    pub discharge: Option<bool>,
    /// The balancer switch, for a BMS that reports
    /// [`BatteryState::balancer_enabled`]. Others ignore it.
    pub balancer: Option<bool>,
}

impl FetUpdate {
    pub const fn is_empty(&self) -> bool {
        self.charge.is_none() && self.discharge.is_none() && self.balancer.is_none()
    }

    /// Whether the update switches a FET, not only the balancer.
    pub const fn has_fets(&self) -> bool {
        self.charge.is_some() || self.discharge.is_some()
    }

    /// This update and a later one as one request.
    #[must_use]
    pub fn then(self, later: Self) -> Self {
        Self {
            charge: later.charge.or(self.charge),
            discharge: later.discharge.or(self.discharge),
            balancer: later.balancer.or(self.balancer),
        }
    }

    /// Both FETs after this update, from their states `(charge, discharge)`
    /// before it. For a BMS that sets both in one write.
    pub fn resolve(&self, before: (bool, bool)) -> (bool, bool) {
        (
            self.charge.unwrap_or(before.0),
            self.discharge.unwrap_or(before.1),
        )
    }
}

fn sat_u32(v: u64) -> u32 {
    u32::try_from(v).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack() -> BatteryState {
        BatteryState {
            voltage_mv: 52_000,
            remaining_mah: 50_000,
            full_charge_mah: 100_000,
            design_mah: 100_000,
            soc_percent: 50,
            ..Default::default()
        }
    }

    #[test]
    fn idle_has_no_time_estimates() {
        let s = pack();
        assert!(!s.is_charging() && !s.is_discharging());
        assert_eq!(s.time_to_empty_s(), None);
        assert_eq!(s.time_to_full_s(), None);
    }

    #[test]
    fn discharge_time() {
        let s = BatteryState {
            current_ma: -10_000,
            ..pack()
        };
        assert_eq!(s.time_to_empty_s(), Some(5 * 3600));
        assert_eq!(s.power_mw(), -520_000);
    }

    #[test]
    fn charge_time() {
        let s = BatteryState {
            current_ma: 25_000,
            ..pack()
        };
        assert_eq!(s.time_to_full_s(), Some(2 * 3600));
    }

    #[test]
    fn kelvin_roundtrip() {
        let t = DeciCelsius::from_deci_kelvin(2934);
        assert_eq!(t, DeciCelsius(203));
        assert_eq!(t.to_deci_kelvin(), 2934);
        assert_eq!(DeciCelsius(-3000).to_deci_kelvin(), 0);
    }

    #[test]
    fn absurd_kelvin_stays_hot() {
        // 0xFFFF tenths of a Kelvin wrapped to -273.2 degrees.
        assert_eq!(
            DeciCelsius::from_deci_kelvin(u16::MAX),
            DeciCelsius(i16::MAX)
        );
        assert_eq!(DeciCelsius::from_deci_kelvin(0), DeciCelsius(-2731));
    }

    #[test]
    fn cell_stats() {
        let mut s = pack();
        s.cell_mv.extend_from_slice(&[3300, 3312, 3295]).unwrap();
        assert_eq!(s.cell_delta_mv(), Some(17));
        assert_eq!(s.min_cell_mv(), Some(3295));
        assert_eq!(s.max_cell_mv(), Some(3312));
    }

    #[test]
    fn fet_update_keeps_what_it_leaves_out() {
        let u = FetUpdate {
            charge: None,
            discharge: Some(false),
            balancer: None,
        };
        assert!(!u.is_empty() && u.has_fets());
        assert_eq!(u.resolve((true, true)), (true, false));
        assert_eq!(u.resolve((false, true)), (false, false));
        assert!(FetUpdate::default().is_empty());
        assert_eq!(FetUpdate::default().resolve((false, true)), (false, true));
        let bal = FetUpdate {
            balancer: Some(false),
            ..FetUpdate::default()
        };
        assert!(!bal.is_empty() && !bal.has_fets());
        assert_eq!(bal.resolve((true, false)), (true, false));
    }

    #[test]
    fn fet_updates_add_up_and_the_later_one_wins() {
        let first = FetUpdate {
            charge: Some(false),
            discharge: Some(false),
            balancer: None,
        };
        let later = FetUpdate {
            discharge: Some(true),
            balancer: Some(true),
            ..FetUpdate::default()
        };
        assert_eq!(
            first.then(later),
            FetUpdate {
                charge: Some(false),
                discharge: Some(true),
                balancer: Some(true),
            }
        );
    }

    #[test]
    fn soh() {
        let mut s = pack();
        assert_eq!(s.soh(), 100);
        s.full_charge_mah = 90_000;
        assert_eq!(s.soh(), 90);
        s.soh_percent = Some(87);
        assert_eq!(s.soh(), 87);
        s.design_mah = 0;
        s.soh_percent = None;
        assert_eq!(s.soh(), 100);
    }
}
