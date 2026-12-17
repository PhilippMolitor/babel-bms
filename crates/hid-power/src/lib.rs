//! USB HID Power Device class support for presenting a BMS as a battery.
//!
//! The descriptor follows the "UPS" shape from the *USB HID Usage Tables for
//! Power Devices* (pages `0x84` Power Device and `0x85` Battery System), which
//! is what Windows (`hidbatt`), macOS (IOKit UPS support) and Linux (UPower via
//! `hid-input`, using `AbsoluteStateOfCharge`) recognise as a battery.
//!
//! Every report is available both as an Input report (pushed on the interrupt
//! endpoint) and as a Feature report (polled with `GET_REPORT`), with the same
//! layout. All encoded reports include the leading report ID byte.
//!
//! OS-specific behaviour still needs validation on real hosts; see
//! `docs/PLAN.md`.
#![no_std]

pub mod descriptor;

use bms_core::BatteryState;
use descriptor::{
    Builder, COLLECTION_APPLICATION, COLLECTION_LOGICAL, COLLECTION_PHYSICAL, DATA_VAR_ABS,
    DATA_VAR_ABS_VOLATILE, unit,
};

/// Usage pages and usages used in the descriptor.
pub mod usage {
    pub const PAGE_POWER_DEVICE: u16 = 0x84;
    pub const PAGE_BATTERY_SYSTEM: u16 = 0x85;

    // Power Device page (0x84)
    pub const UPS: u16 = 0x04;
    pub const PRESENT_STATUS: u16 = 0x02;
    pub const BATTERY_SYSTEM: u16 = 0x10;
    pub const VOLTAGE: u16 = 0x30;
    pub const CURRENT: u16 = 0x31;
    pub const TEMPERATURE: u16 = 0x36;
    pub const SHUTDOWN_IMMINENT: u16 = 0x69;

    // Battery System page (0x85)
    pub const REMAINING_CAPACITY_LIMIT: u16 = 0x29;
    pub const CAPACITY_MODE: u16 = 0x2C;
    pub const CHARGING: u16 = 0x44;
    pub const DISCHARGING: u16 = 0x45;
    pub const FULLY_CHARGED: u16 = 0x46;
    pub const FULLY_DISCHARGED: u16 = 0x47;
    pub const NEED_REPLACEMENT: u16 = 0x4B;
    pub const ABSOLUTE_STATE_OF_CHARGE: u16 = 0x65;
    pub const REMAINING_CAPACITY: u16 = 0x66;
    pub const FULL_CHARGE_CAPACITY: u16 = 0x67;
    pub const RUN_TIME_TO_EMPTY: u16 = 0x68;
    pub const AVERAGE_TIME_TO_FULL: u16 = 0x6A;
    pub const CYCLE_COUNT: u16 = 0x6B;
    pub const DESIGN_CAPACITY: u16 = 0x83;
    pub const RECHARGEABLE: u16 = 0x8B;
    pub const WARNING_CAPACITY_LIMIT: u16 = 0x8C;
    pub const CAPACITY_GRANULARITY_1: u16 = 0x8D;
    pub const CAPACITY_GRANULARITY_2: u16 = 0x8E;
    pub const AC_PRESENT: u16 = 0xD0;
    pub const BATTERY_PRESENT: u16 = 0xD1;
}

use usage::*;

pub const REPORT_ID_STATUS: u8 = 1;
pub const REPORT_ID_ELECTRICAL: u8 = 2;
pub const REPORT_ID_CAPACITY: u8 = 3;

/// Capacity mode 2: capacities are expressed in percent.
const CAPACITY_MODE_PERCENT: u8 = 2;

const fn present_status(b: Builder) -> Builder {
    b.usage_page(PAGE_POWER_DEVICE)
        .usage(PRESENT_STATUS)
        .collection(COLLECTION_LOGICAL)
        .usage_page(PAGE_BATTERY_SYSTEM)
        .usage(CHARGING)
        .usage(DISCHARGING)
        .usage(AC_PRESENT)
        .usage(BATTERY_PRESENT)
        .usage(FULLY_CHARGED)
        .usage(FULLY_DISCHARGED)
        .usage(NEED_REPLACEMENT)
        .usage_ext(PAGE_POWER_DEVICE, SHUTDOWN_IMMINENT)
        .logical(0, 1)
        .report_size(1)
        .report_count(8)
}

/// Report 1 body: status bits and charge level, followed by `main`.
const fn status_fields(b: Builder, main: u8, input: bool) -> Builder {
    let b = present_status(b);
    let b = if input {
        b.input(main)
    } else {
        b.feature(main)
    };
    let b = b
        .end_collection()
        .usage_page(PAGE_BATTERY_SYSTEM)
        .usage(REMAINING_CAPACITY)
        .usage(ABSOLUTE_STATE_OF_CHARGE)
        .logical(0, 100)
        .unit(unit::NONE, 0)
        .report_size(8)
        .report_count(2);
    let b = if input {
        b.input(main)
    } else {
        b.feature(main)
    };
    let b = b
        .usage(RUN_TIME_TO_EMPTY)
        .usage(AVERAGE_TIME_TO_FULL)
        .logical(0, 0xFFFF)
        .unit(unit::SECOND, 0)
        .report_size(16)
        .report_count(2);
    if input {
        b.input(main)
    } else {
        b.feature(main)
    }
}

/// Report 2 body: voltage (10 mV), current (10 mA, signed), temperature (0.1 K).
const fn electrical_fields(b: Builder, main: u8, input: bool) -> Builder {
    let b = b
        .usage_page(PAGE_POWER_DEVICE)
        .report_size(16)
        .report_count(1)
        .usage(VOLTAGE)
        .logical(0, 0xFFFF)
        .unit(unit::VOLT, 5);
    let b = if input {
        b.input(main)
    } else {
        b.feature(main)
    };
    let b = b
        .usage(CURRENT)
        .logical(i16::MIN as i32, i16::MAX as i32)
        .unit(unit::AMPERE, -2);
    let b = if input {
        b.input(main)
    } else {
        b.feature(main)
    };
    let b = b
        .usage(TEMPERATURE)
        .logical(0, 0xFFFF)
        .unit(unit::KELVIN, -1);
    let b = if input {
        b.input(main)
    } else {
        b.feature(main)
    };
    b.unit(unit::NONE, 0)
}

const fn build() -> Builder {
    let b = Builder::new()
        .usage_page(PAGE_POWER_DEVICE)
        .usage(UPS)
        .collection(COLLECTION_APPLICATION)
        .usage(BATTERY_SYSTEM)
        .collection(COLLECTION_PHYSICAL);

    let b = b.report_id(REPORT_ID_STATUS);
    let b = status_fields(b, DATA_VAR_ABS, true);
    let b = status_fields(b, DATA_VAR_ABS_VOLATILE, false);

    let b = b.report_id(REPORT_ID_ELECTRICAL);
    let b = electrical_fields(b, DATA_VAR_ABS, true);
    let b = electrical_fields(b, DATA_VAR_ABS_VOLATILE, false);

    // Report 3 (feature only): static capacity information, in percent.
    b.report_id(REPORT_ID_CAPACITY)
        .usage_page(PAGE_BATTERY_SYSTEM)
        .usage(CAPACITY_MODE)
        .usage(DESIGN_CAPACITY)
        .usage(FULL_CHARGE_CAPACITY)
        .usage(WARNING_CAPACITY_LIMIT)
        .usage(REMAINING_CAPACITY_LIMIT)
        .usage(CAPACITY_GRANULARITY_1)
        .usage(CAPACITY_GRANULARITY_2)
        .usage(RECHARGEABLE)
        .logical(0, 0xFF)
        .unit(unit::NONE, 0)
        .report_size(8)
        .report_count(8)
        .feature(DATA_VAR_ABS_VOLATILE)
        .usage(CYCLE_COUNT)
        .logical(0, 0xFFFF)
        .report_size(16)
        .report_count(1)
        .feature(DATA_VAR_ABS_VOLATILE)
        .end_collection()
        .end_collection()
}

const BUILT: Builder = build();

/// The HID report descriptor to hand to the USB stack.
pub static REPORT_DESCRIPTOR: [u8; BUILT.len()] = BUILT.finish();

/// Thresholds the host uses for low-battery warnings and shutdown, in percent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Limits {
    pub warning_percent: u8,
    pub low_percent: u8,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            warning_percent: 20,
            low_percent: 5,
        }
    }
}

/// Report 1: present status, charge level and time estimates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct StatusReport {
    pub charging: bool,
    pub discharging: bool,
    pub ac_present: bool,
    pub battery_present: bool,
    pub fully_charged: bool,
    pub fully_discharged: bool,
    pub need_replacement: bool,
    pub shutdown_imminent: bool,
    pub remaining_percent: u8,
    pub run_time_to_empty_s: u16,
    pub time_to_full_s: u16,
}

impl StatusReport {
    /// Encoded length including the report ID.
    pub const LEN: usize = 8;

    pub fn from_state(s: &BatteryState, limits: &Limits) -> Self {
        let pct = s.soc_percent.min(100);
        Self {
            charging: s.is_charging(),
            discharging: s.is_discharging(),
            // Treat "not discharging" as being on external power: with a BMS we
            // cannot see the charger, only the current flowing into the pack.
            ac_present: !s.is_discharging(),
            battery_present: true,
            fully_charged: pct >= 100 && !s.is_discharging(),
            fully_discharged: pct == 0,
            need_replacement: s.faults.any(),
            shutdown_imminent: s.is_discharging() && pct <= limits.low_percent,
            remaining_percent: pct,
            run_time_to_empty_s: s.time_to_empty_s().map_or(0xFFFF, sat_u16),
            time_to_full_s: s.time_to_full_s().map_or(0xFFFF, sat_u16),
        }
    }

    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let bits = [
            self.charging,
            self.discharging,
            self.ac_present,
            self.battery_present,
            self.fully_charged,
            self.fully_discharged,
            self.need_replacement,
            self.shutdown_imminent,
        ]
        .iter()
        .enumerate()
        .fold(0u8, |acc, (i, &b)| acc | (b as u8) << i);
        let [e0, e1] = self.run_time_to_empty_s.to_le_bytes();
        let [f0, f1] = self.time_to_full_s.to_le_bytes();
        [
            REPORT_ID_STATUS,
            bits,
            self.remaining_percent,
            self.remaining_percent,
            e0,
            e1,
            f0,
            f1,
        ]
    }
}

/// Report 2: pack voltage, current and temperature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct ElectricalReport {
    pub voltage_10mv: u16,
    /// Positive while charging.
    pub current_10ma: i16,
    pub temperature_deci_kelvin: u16,
}

impl ElectricalReport {
    /// Encoded length including the report ID.
    pub const LEN: usize = 7;

    pub fn from_state(s: &BatteryState) -> Self {
        Self {
            voltage_10mv: sat_u16(s.voltage_mv / 10),
            current_10ma: (s.current_ma / 10).clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            temperature_deci_kelvin: s.max_temperature().map_or(0, |t| t.to_deci_kelvin()),
        }
    }

    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let [v0, v1] = self.voltage_10mv.to_le_bytes();
        let [c0, c1] = self.current_10ma.to_le_bytes();
        let [t0, t1] = self.temperature_deci_kelvin.to_le_bytes();
        [REPORT_ID_ELECTRICAL, v0, v1, c0, c1, t0, t1]
    }
}

/// Report 3 (feature only): capacity configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct CapacityReport {
    pub limits: Limits,
    pub cycle_count: u16,
}

impl CapacityReport {
    /// Encoded length including the report ID.
    pub const LEN: usize = 11;

    pub fn from_state(s: &BatteryState, limits: &Limits) -> Self {
        Self {
            limits: *limits,
            cycle_count: s.cycle_count,
        }
    }

    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let [c0, c1] = self.cycle_count.to_le_bytes();
        [
            REPORT_ID_CAPACITY,
            CAPACITY_MODE_PERCENT,
            100, // design capacity
            100, // full charge capacity
            self.limits.warning_percent,
            self.limits.low_percent,
            1, // granularity 1
            1, // granularity 2
            1, // rechargeable
            c0,
            c1,
        ]
    }
}

/// Encodes the report with `id` into `buf`, for answering `GET_REPORT`.
///
/// Returns the number of bytes written, or `None` for an unknown ID or a
/// buffer that is too small.
pub fn encode_report(id: u8, s: &BatteryState, limits: &Limits, buf: &mut [u8]) -> Option<usize> {
    fn put<const N: usize>(bytes: [u8; N], buf: &mut [u8]) -> Option<usize> {
        buf.get_mut(..N)?.copy_from_slice(&bytes);
        Some(N)
    }
    match id {
        REPORT_ID_STATUS => put(StatusReport::from_state(s, limits).to_bytes(), buf),
        REPORT_ID_ELECTRICAL => put(ElectricalReport::from_state(s).to_bytes(), buf),
        REPORT_ID_CAPACITY => put(CapacityReport::from_state(s, limits).to_bytes(), buf),
        _ => None,
    }
}

fn sat_u16(v: u32) -> u16 {
    u16::try_from(v).unwrap_or(u16::MAX)
}
