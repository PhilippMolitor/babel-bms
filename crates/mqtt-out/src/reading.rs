//! A reading as JSON.

use core::fmt::{self, Display, Write};

use bms_core::BatteryState;
use heapless::String;

/// Longest [`Reading`]: 32 cells and 8 temperatures.
pub const MAX_READING: usize = 768;

/// A reading as one JSON object, through `Display`. Volts, amps, watts, amp
/// hours, degrees Celsius and seconds; `current` and `power` are the BMS's
/// latest, `power_average` covers the time since the last message, and all
/// three are positive while charging. What the BMS doesn't say is `null`, which Home Assistant
/// shows as unknown. Yes and no are `"ON"` and `"OFF"`, as Home Assistant
/// has them.
#[derive(Debug, Clone, Copy)]
pub struct Reading<'a> {
    pub state: &'a BatteryState,
    /// Average power in milliwatts since the last reading that was sent.
    pub average_mw: Option<i64>,
}

impl Reading<'_> {
    /// The JSON text. It fits: a test holds [`MAX_READING`] to that.
    pub fn to_json(self) -> String<MAX_READING> {
        let mut s = String::new();
        let _ = write!(s, "{self}");
        s
    }
}

impl Display for Reading<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = self.state;
        write!(f, "{{\"soc\":{}", s.soc_percent.min(100))?;
        write!(f, ",\"voltage\":{}", milli(s.voltage_mv.into()))?;
        write!(f, ",\"current\":{}", milli(s.current_ma.into()))?;
        write!(f, ",\"power\":{}", s.power_mw() / 1000)?;
        let average = self.average_mw.map(|mw| mw / 1000);
        write!(f, ",\"power_average\":{}", OrNull(average))?;
        write!(f, ",\"remaining\":{}", milli(s.remaining_mah.into()))?;
        write!(f, ",\"capacity\":{}", milli(s.full_charge_mah.into()))?;
        write!(f, ",\"cycles\":{}", s.cycle_count)?;
        write!(
            f,
            ",\"health\":{}",
            OrNull(s.soh_percent.map(|v| v.min(100)))
        )?;
        write!(f, ",\"time_to_empty\":{}", OrNull(s.time_to_empty_s()))?;
        write!(f, ",\"time_to_full\":{}", OrNull(s.time_to_full_s()))?;
        let deci = |t: bms_core::DeciCelsius| Fixed(t.0.into(), 1);
        write!(
            f,
            ",\"temperature\":{}",
            OrNull(s.max_temperature().map(deci))
        )?;
        let cell = |mv: u16| milli(mv.into());
        write!(f, ",\"cell_min\":{}", OrNull(s.min_cell_mv().map(cell)))?;
        write!(f, ",\"cell_max\":{}", OrNull(s.max_cell_mv().map(cell)))?;
        write!(f, ",\"cell_delta\":{}", OrNull(s.cell_delta_mv().map(cell)))?;
        write!(f, ",\"charging\":{}", on_off(s.is_charging()))?;
        write!(f, ",\"charge_on\":{}", on_off(s.charge_fet_on))?;
        write!(f, ",\"discharge_on\":{}", on_off(s.discharge_fet_on))?;
        write!(f, ",\"balancing\":{}", on_off(s.balancing))?;
        write!(f, ",\"problem\":{}", on_off(s.faults.any()))?;
        list(f, "cells", s.cell_mv.iter().map(|&mv| cell(mv)))?;
        list(f, "temperatures", s.temperatures.iter().map(|&t| deci(t)))?;
        f.write_char('}')
    }
}

fn list(
    f: &mut fmt::Formatter<'_>,
    name: &str,
    values: impl Iterator<Item = Fixed>,
) -> fmt::Result {
    write!(f, ",\"{name}\":[")?;
    for (i, v) in values.enumerate() {
        if i > 0 {
            f.write_char(',')?;
        }
        write!(f, "{v}")?;
    }
    f.write_char(']')
}

fn on_off(on: bool) -> &'static str {
    if on { "\"ON\"" } else { "\"OFF\"" }
}

struct OrNull<T>(Option<T>);

impl<T: Display> Display for OrNull<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Some(v) => v.fmt(f),
            None => f.write_str("null"),
        }
    }
}

/// A number with that many of its digits behind the point.
#[derive(Clone, Copy)]
struct Fixed(i64, u32);

fn milli(v: i64) -> Fixed {
    Fixed(v, 3)
}

impl Display for Fixed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(value, digits) = *self;
        let one = 10u64.pow(digits);
        let v = value.unsigned_abs();
        let sign = if value < 0 { "-" } else { "" };
        let (whole, rest) = (v / one, v % one);
        write!(f, "{sign}{whole}.{rest:0width$}", width = digits as usize)
    }
}

#[cfg(test)]
mod tests {
    use bms_core::DeciCelsius;

    use super::*;

    #[test]
    fn says_what_the_bms_said() {
        let mut s = BatteryState {
            voltage_mv: 52_345,
            current_ma: -10_250,
            remaining_mah: 50_000,
            full_charge_mah: 100_000,
            design_mah: 100_000,
            soc_percent: 50,
            cycle_count: 12,
            discharge_fet_on: true,
            ..Default::default()
        };
        s.temperatures
            .extend_from_slice(&[DeciCelsius(-5), DeciCelsius(215)])
            .unwrap();
        s.cell_mv.extend_from_slice(&[3300, 3312, 3295]).unwrap();
        assert_eq!(
            Reading {
                state: &s,
                average_mw: Some(-498_700),
            }
            .to_json(),
            concat!(
                r#"{"soc":50,"voltage":52.345,"current":-10.250,"power":-536,"power_average":-498,"#,
                r#""remaining":50.000,"capacity":100.000,"cycles":12,"health":null,"#,
                r#""time_to_empty":17560,"time_to_full":null,"temperature":21.5,"#,
                r#""cell_min":3.295,"cell_max":3.312,"cell_delta":0.017,"#,
                r#""charging":"OFF","charge_on":"OFF","discharge_on":"ON","#,
                r#""balancing":"OFF","problem":"OFF","#,
                r#""cells":[3.300,3.312,3.295],"temperatures":[-0.5,21.5]}"#
            )
        );
    }

    #[test]
    fn makes_nothing_up() {
        let json = Reading {
            state: &BatteryState::default(),
            average_mw: None,
        }
        .to_json();
        for name in [
            "power_average",
            "health",
            "temperature",
            "cell_min",
            "time_to_empty",
        ] {
            let mut unknown: String<32> = String::new();
            write!(unknown, "\"{name}\":null").unwrap();
            assert!(json.contains(unknown.as_str()), "{name} in {json}");
        }
    }

    #[test]
    fn whatever_the_bms_says_fits() {
        for s in bms_core::garbage::states() {
            let json = Reading {
                state: &s,
                average_mw: Some(i64::MIN),
            }
            .to_json();
            assert!(json.starts_with('{') && json.ends_with("]}"), "{json}");
        }
    }
}
