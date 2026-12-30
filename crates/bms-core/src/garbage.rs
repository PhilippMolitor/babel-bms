//! Battery states no healthy BMS reports, for the tests of whatever reads a
//! state: every number is zero, at one end of its range, or noise.

use checked_bytes::garbage::Noise;

use crate::{Averages, BatteryState, DeciCelsius, Faults, Flow, MAX_CELLS, MAX_TEMPS};

/// A little-endian number: zero, one, the ends of its unsigned and signed
/// ranges, or noise.
fn number<const N: usize>(noise: &mut Noise) -> [u8; N] {
    let top = N.saturating_sub(1);
    match noise.below(7) {
        0 => [0; N],
        1 => core::array::from_fn(|i| (i == 0) as u8),
        2 => [0xFF; N],
        3 => core::array::from_fn(|i| if i == top { 0x80 } else { 0 }),
        4 => core::array::from_fn(|i| if i == top { 0x7F } else { 0xFF }),
        _ => core::array::from_fn(|_| noise.byte()),
    }
}

/// Two thousand such states, the same on every run.
pub fn states() -> impl Iterator<Item = BatteryState> {
    let mut noise = Noise::new(0);
    (0..2000).map(move |_| {
        let n = &mut noise;
        let flag = |n: &mut Noise| n.below(2) == 0;
        let mut state = BatteryState {
            voltage_mv: u32::from_le_bytes(number(n)),
            current_ma: i32::from_le_bytes(number(n)),
            remaining_mah: u32::from_le_bytes(number(n)),
            full_charge_mah: u32::from_le_bytes(number(n)),
            design_mah: u32::from_le_bytes(number(n)),
            soc_percent: u8::from_le_bytes(number(n)),
            cycle_count: u16::from_le_bytes(number(n)),
            charge_fet_on: flag(n),
            discharge_fet_on: flag(n),
            faults: Faults {
                cell_overvoltage: flag(n),
                cell_undervoltage: flag(n),
                pack_overvoltage: flag(n),
                pack_undervoltage: flag(n),
                charge_overtemp: flag(n),
                charge_undertemp: flag(n),
                discharge_overtemp: flag(n),
                discharge_undertemp: flag(n),
                charge_overcurrent: flag(n),
                discharge_overcurrent: flag(n),
                short_circuit: flag(n),
                frontend_error: flag(n),
                fet_locked: flag(n),
            },
            cell_mv: Default::default(),
            temperatures: Default::default(),
            balancing: flag(n),
            balancing_cells: u64::from_le_bytes(number(n)),
            balancer_enabled: flag(n).then(|| flag(n)),
            soh_percent: flag(n).then(|| u8::from_le_bytes(number(n))),
            flow: flag(n).then(|| Flow::of(i32::from_le_bytes(number(n)))),
            averages: Averages {
                current_ma: flag(n).then(|| i32::from_le_bytes(number(n))),
                voltage_mv: flag(n).then(|| u32::from_le_bytes(number(n))),
                power_10s_mw: flag(n).then(|| i64::from_le_bytes(number(n))),
            },
        };
        for _ in 0..n.below(MAX_CELLS + 1) {
            let _ = state.cell_mv.push(u16::from_le_bytes(number(n)));
        }
        for _ in 0..n.below(MAX_TEMPS + 1) {
            let t = DeciCelsius(i16::from_le_bytes(number(n)));
            let _ = state.temperatures.push(t);
        }
        state
    })
}
