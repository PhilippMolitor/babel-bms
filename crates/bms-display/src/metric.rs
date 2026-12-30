//! What a block can show: one number out of the battery's state.
//!
//! Values are whole numbers in thousandths of the unit shown (mV, mA, mW,
//! thousandths of a percent), times in seconds.

use core::fmt::{self, Write};

use bms_core::BatteryState;
use heapless::String;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Metric {
    #[default]
    Soc,
    Voltage,
    Current,
    Power,
    /// Charge left, in Ah.
    Remaining,
    /// Energy left at the present voltage, in Wh.
    Energy,
    /// Capacity when full, in Ah.
    Capacity,
    /// Until empty while discharging, until full while charging.
    TimeLeft,
    CellMin,
    CellMax,
    CellAvg,
    /// Highest minus lowest cell.
    CellSpread,
    TempMax,
    TempMin,
    Health,
    Cycles,
}

impl Metric {
    pub const ALL: [Self; 16] = [
        Self::Soc,
        Self::Voltage,
        Self::Current,
        Self::Power,
        Self::Remaining,
        Self::Energy,
        Self::Capacity,
        Self::TimeLeft,
        Self::CellMin,
        Self::CellMax,
        Self::CellAvg,
        Self::CellSpread,
        Self::TempMax,
        Self::TempMin,
        Self::Health,
        Self::Cycles,
    ];

    /// Its name in the setup protocol.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Soc => "soc",
            Self::Voltage => "voltage",
            Self::Current => "current",
            Self::Power => "power",
            Self::Remaining => "remaining",
            Self::Energy => "energy",
            Self::Capacity => "capacity",
            Self::TimeLeft => "time",
            Self::CellMin => "cell-min",
            Self::CellMax => "cell-max",
            Self::CellAvg => "cell-avg",
            Self::CellSpread => "cell-spread",
            Self::TempMax => "temp-max",
            Self::TempMin => "temp-min",
            Self::Health => "health",
            Self::Cycles => "cycles",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.as_str() == s)
    }

    /// The label a block shows unless it has its own.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Soc => "Charge",
            Self::Voltage => "Voltage",
            Self::Current => "Current",
            Self::Power => "Power",
            Self::Remaining => "Left",
            Self::Energy => "Energy",
            Self::Capacity => "Capacity",
            Self::TimeLeft => "Time",
            Self::CellMin => "Cell min",
            Self::CellMax => "Cell max",
            Self::CellAvg => "Cell avg",
            Self::CellSpread => "Spread",
            Self::TempMax => "Temp",
            Self::TempMin => "Temp min",
            Self::Health => "Health",
            Self::Cycles => "Cycles",
        }
    }

    /// The unit after the number. Temperatures depend on the theme.
    pub const fn unit(self, fahrenheit: bool) -> &'static str {
        match self {
            Self::Soc | Self::Health => "%",
            Self::Voltage | Self::CellMin | Self::CellMax | Self::CellAvg => "V",
            Self::Current => "A",
            Self::Power => "W",
            Self::Remaining | Self::Capacity => "Ah",
            Self::Energy => "Wh",
            Self::TimeLeft => "h",
            Self::CellSpread => "mV",
            Self::TempMax | Self::TempMin if fahrenheit => "°F",
            Self::TempMax | Self::TempMin => "°C",
            Self::Cycles => "",
        }
    }

    /// Digits after the point unless a block says otherwise.
    pub const fn decimals(self) -> u8 {
        match self {
            Self::Voltage | Self::Current | Self::Remaining | Self::Capacity => 1,
            Self::CellMin | Self::CellMax | Self::CellAvg => 3,
            _ => 0,
        }
    }

    /// Whether the value can drop below zero.
    pub const fn signed(self) -> bool {
        matches!(
            self,
            Self::Current | Self::Power | Self::TempMax | Self::TempMin
        )
    }

    pub const fn is_temperature(self) -> bool {
        matches!(self, Self::TempMax | Self::TempMin)
    }

    /// Digits before the point to keep room for, so a changing number keeps
    /// its size.
    const fn digits(self) -> usize {
        match self {
            Self::Soc | Self::Health => 3,
            Self::Power | Self::Energy | Self::Cycles => 4,
            Self::CellMin | Self::CellMax | Self::CellAvg => 1,
            Self::Remaining | Self::Capacity | Self::CellSpread => 3,
            _ => 2,
        }
    }

    /// Lowest and highest value of a bar, gauge or graph without a range of
    /// its own.
    pub const fn range(self) -> (i32, i32) {
        match self {
            Self::Soc | Self::Health => (0, 100_000),
            Self::Voltage => (40_000, 60_000),
            Self::Current => (-100_000, 100_000),
            Self::Power => (-3_000_000, 3_000_000),
            Self::Remaining | Self::Capacity => (0, 100_000),
            Self::Energy => (0, 5_000_000),
            Self::TimeLeft => (0, 10 * 3600),
            Self::CellMin | Self::CellMax | Self::CellAvg => (2_800, 4_200),
            Self::CellSpread => (0, 100_000),
            Self::TempMax | Self::TempMin => (0, 80_000),
            Self::Cycles => (0, 1_000_000),
        }
    }

    /// The least a graph's own scale spans, so noise doesn't fill it.
    pub(crate) const fn min_span(self) -> i32 {
        match self {
            Self::Soc | Self::Health => 4_000,
            Self::Voltage => 500,
            Self::Current | Self::Remaining | Self::Capacity => 1_000,
            Self::Power | Self::Energy => 20_000,
            Self::TimeLeft => 1800,
            Self::CellMin | Self::CellMax | Self::CellAvg => 20,
            Self::CellSpread | Self::Cycles => 10_000,
            Self::TempMax | Self::TempMin => 4_000,
        }
    }

    /// Reads the value; `None` when the BMS doesn't report it.
    pub fn read(self, s: &BatteryState) -> Option<i32> {
        let milli = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
        let percent = |v: u8| i32::from(v) * 1000;
        Some(match self {
            Self::Soc => percent(s.soc_percent),
            Self::Voltage => milli(s.voltage_mv),
            Self::Current => s.current_ma,
            Self::Power => clamp(s.power_mw()),
            Self::Remaining => milli(s.remaining_mah),
            // The last minute's voltage: it sags under load, the energy
            // doesn't. In u64: the product of two `u32` doesn't fit an `i64`.
            Self::Energy => {
                let mwh = u64::from(s.remaining_mah)
                    * u64::from(s.averages.voltage_mv.unwrap_or(s.voltage_mv))
                    / 1000;
                i32::try_from(mwh).unwrap_or(i32::MAX)
            }
            Self::Capacity => milli(s.full_charge_mah),
            Self::TimeLeft => milli(s.time_to_empty_s().or_else(|| s.time_to_full_s())?),
            Self::CellMin => i32::from(s.min_cell_mv()?),
            Self::CellMax => i32::from(s.max_cell_mv()?),
            Self::CellAvg => {
                let n = i32::try_from(s.cell_mv.len()).ok().filter(|n| *n > 0)?;
                s.cell_mv.iter().map(|c| i32::from(*c)).sum::<i32>() / n
            }
            Self::CellSpread => i32::from(s.cell_delta_mv()?) * 1000,
            Self::TempMax => i32::from(s.max_temperature()?.0) * 100,
            Self::TempMin => i32::from(s.min_temperature()?.0) * 100,
            Self::Health => percent(s.soh()),
            Self::Cycles => i32::from(s.cycle_count) * 1000,
        })
    }

    /// Writes a value the way a block shows it, without its unit.
    pub fn format(self, value: Option<i32>, f: Format) -> Text {
        let mut out = Text::new();
        let Some(mut v) = value else {
            let _ = out.push_str(if self == Self::TimeLeft { "-:--" } else { "--" });
            return out;
        };
        if f.absolute {
            v = v.saturating_abs();
        }
        if self == Self::TimeLeft {
            let min = v.max(0) / 60;
            // Beyond any trip or charge; a trickle would read as weeks.
            let _ = if min >= 100 * 60 {
                out.push_str(">99:59")
            } else {
                write!(out, "{}:{:02}", min / 60, min % 60).map_err(|_| Default::default())
            };
            return out;
        }
        if self.is_temperature() && f.fahrenheit {
            v = v.saturating_mul(9) / 5 + 32_000;
        }
        let _ = write_milli(&mut out, v, f.decimals.unwrap_or(self.decimals()));
        out
    }

    /// The widest text to make room for: as many digits as the metric
    /// usually has, or more if the value has them.
    pub(crate) fn template(self, value: Option<i32>, f: Format) -> Text {
        if self == Self::TimeLeft {
            return Text::try_from("00:00").unwrap_or_default();
        }
        let shown = self.format(value.or(Some(0)), f);
        let digits = shown
            .bytes()
            .take_while(|b| *b != b'.')
            .filter(u8::is_ascii_digit);
        let mut out = Text::new();
        if self.signed() && !f.absolute {
            let _ = out.push('-');
        }
        for _ in 0..digits.count().max(self.digits()) {
            let _ = out.push('0');
        }
        let decimals = f.decimals.unwrap_or(self.decimals()).min(3);
        if decimals > 0 {
            let _ = out.push('.');
        }
        for _ in 0..decimals {
            let _ = out.push('0');
        }
        out
    }
}

/// How to write a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Format {
    /// Digits after the point; `None` for the metric's own.
    pub decimals: Option<u8>,
    /// Without its sign.
    pub absolute: bool,
    pub fahrenheit: bool,
}

pub type Text = String<16>;

fn clamp(v: i64) -> i32 {
    v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// Writes thousandths with up to three decimals, rounded half away from
/// zero, and never as "-0".
fn write_milli(out: &mut Text, v: i32, decimals: u8) -> fmt::Result {
    let decimals = decimals.min(3);
    let step = 10u32.pow(3 - u32::from(decimals));
    let scaled = (v.unsigned_abs() + step / 2) / step;
    if v < 0 && scaled > 0 {
        out.write_char('-')?;
    }
    let one = 10u32.pow(u32::from(decimals));
    write!(out, "{}", scaled / one)?;
    if decimals > 0 {
        write!(out, ".{:0w$}", scaled % one, w = usize::from(decimals))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bms_core::DeciCelsius;

    fn text(m: Metric, v: i32, decimals: u8) -> Text {
        let f = Format {
            decimals: Some(decimals),
            ..Format::default()
        };
        m.format(Some(v), f)
    }

    #[test]
    fn rounds_and_signs() {
        assert_eq!(text(Metric::Voltage, 52_349, 1), "52.3");
        assert_eq!(text(Metric::Voltage, 52_350, 1), "52.4");
        assert_eq!(text(Metric::Voltage, 52_999, 0), "53");
        assert_eq!(text(Metric::Current, -2_150, 2), "-2.15");
        assert_eq!(text(Metric::Current, -40, 1), "0.0");
        assert_eq!(text(Metric::Current, i32::MIN, 9), "-2147483.648");
        assert_eq!(text(Metric::CellMin, 3_301, 3), "3.301");
    }

    #[test]
    fn formats_times_temperatures_and_gaps() {
        let f = Format::default();
        assert_eq!(Metric::TimeLeft.format(Some(3_725), f), "1:02");
        assert_eq!(Metric::TimeLeft.format(Some(i32::MAX), f), ">99:59");
        assert_eq!(Metric::TimeLeft.format(None, f), "-:--");
        assert_eq!(Metric::Soc.format(None, f), "--");
        let fahrenheit = Format {
            fahrenheit: true,
            ..f
        };
        assert_eq!(Metric::TempMax.format(Some(25_000), fahrenheit), "77");
        assert_eq!(Metric::Soc.format(Some(25_000), fahrenheit), "25");
        let absolute = Format {
            absolute: true,
            ..f
        };
        assert_eq!(Metric::Power.format(Some(-1_500_000), absolute), "1500");
    }

    #[test]
    fn template_holds_the_usual_digits() {
        let f = Format::default();
        assert_eq!(Metric::Current.template(Some(-1_000), f), "-00.0");
        assert_eq!(Metric::Current.template(Some(-250_000), f), "-000.0");
        assert_eq!(Metric::Soc.template(None, f), "000");
    }

    #[test]
    fn reads_every_metric() {
        let s = BatteryState {
            voltage_mv: 52_000,
            current_ma: -10_000,
            remaining_mah: 50_000,
            full_charge_mah: 100_000,
            design_mah: 100_000,
            soc_percent: 50,
            cycle_count: 12,
            cell_mv: [3300, 3310, 3290].into_iter().collect(),
            temperatures: [DeciCelsius(215), DeciCelsius(-45)].into_iter().collect(),
            ..Default::default()
        };
        let read = Metric::ALL.map(|m| m.read(&s).unwrap());
        assert_eq!(
            read,
            [
                50_000, 52_000, -10_000, -520_000, 50_000, 2_600_000, 100_000, 18_000, 3290, 3310,
                3300, 20_000, 21_500, -4_500, 100_000, 12_000
            ]
        );
        // 50 Ah at the last minute's voltage, not at the sagging one.
        let mut sagging = s;
        sagging.averages.voltage_mv = Some(54_000);
        assert_eq!(Metric::Energy.read(&sagging), Some(2_700_000));
        assert_eq!(Metric::Voltage.read(&sagging), Some(52_000));
        let bare = BatteryState::default();
        assert_eq!(Metric::CellAvg.read(&bare), None);
        assert_eq!(Metric::TempMax.read(&bare), None);
        assert_eq!(Metric::TimeLeft.read(&bare), None);
        for m in Metric::ALL {
            assert_eq!(Metric::parse(m.as_str()), Some(m));
            assert!(m.range().0 < m.range().1);
        }
    }
}
