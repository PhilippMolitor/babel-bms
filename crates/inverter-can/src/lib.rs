//! Presents any BMS as a Pylontech low voltage battery to a solar inverter.
//!
//! Most hybrid and off-grid inverters for 48 V packs speak this protocol, and
//! so do Victron's GX devices. The wire format follows Pylontech's "Low
//! Voltage Battery System CANBUS Protocol" V1.3
//! (<https://akkudoktor.net/uploads/short-url/dwFYBPwjnfia9tSuhUopj9uGX2u.pdf>):
//! 11-bit IDs, little-endian numbers, 500 kbit/s, every frame once a second.
//! The inverter answers each second with `0x305`.
//!
//! Current is positive while charging, as in [`BatteryState`]. The document
//! doesn't say so; Battery-Emulator's `PYLON-LV-CAN.cpp`, which runs on real
//! inverters, sends it that way.
//!
//! The inverter charges up to the [`Limits`] it is told, so they come from
//! the user and never from a guess. While the BMS blocks charging or
//! discharging, that current limit goes to zero and its enable flag clears.
//! When the BMS data goes stale, stop sending: the inverter then sees its
//! battery gone.
#![no_std]

use bms_core::BatteryState;
use can_bus::{Frame, Id, Limits};
use heapless::Vec;

/// How often the frames go out.
pub const PERIOD_MS: u32 = 1000;
/// Frames in one round.
pub const MAX_FRAMES: usize = 6;

const ALARMS: u16 = 0x359;
const LIMITS: u16 = 0x351;
const CHARGE: u16 = 0x355;
const MEASURED: u16 = 0x356;
const REQUESTS: u16 = 0x35C;
const MANUFACTURER: u16 = 0x35E;
/// What the inverter sends, every second.
const INVERTER: u16 = 0x305;

/// One round for `state`, in the order Pylontech lists the frames.
///
/// Empty until the BMS has reported a temperature: the inverter reads the
/// frame as a whole, and it has no value for "unknown".
pub fn frames(state: &BatteryState, limits: &Limits) -> Vec<Frame, MAX_FRAMES> {
    let mut out = Vec::new();
    let Some(temperature) = mean_temperature(state) else {
        return out;
    };
    let mut push = |id, data: &[u8]| {
        let _ = out.push(Frame::standard(id, data));
    };
    let (charge, discharge) = (state.can_charge(), state.can_discharge());

    let [protection, protection2] = protections(state);
    // No warnings (bytes 2 and 3): a BMS here reports only what has tripped.
    push(ALARMS, &[protection, protection2, 0, 0, 1, b'P', b'N']);

    let [cv0, cv1] = limits.charge_dv.to_le_bytes();
    let [ca0, ca1] = if charge { limits.charge_da } else { 0 }.to_le_bytes();
    let [da0, da1] = if discharge { limits.discharge_da } else { 0 }.to_le_bytes();
    let [dv0, dv1] = limits.discharge_dv.to_le_bytes();
    push(LIMITS, &[cv0, cv1, ca0, ca1, da0, da1, dv0, dv1]);

    push(CHARGE, &[state.soc_percent.min(100), 0, state.soh(), 0]);

    // 0.01 V, 0.1 A, 0.1 °C.
    let [v0, v1] = sat_i16(i64::from(state.voltage_mv / 10)).to_le_bytes();
    let [i0, i1] = sat_i16(i64::from(state.current_ma / 100)).to_le_bytes();
    let [t0, t1] = temperature.to_le_bytes();
    push(MEASURED, &[v0, v1, i0, i1, t0, t1]);

    // Bits 5 to 3 ask the inverter to charge from the grid: not ours to ask.
    push(REQUESTS, &[(charge as u8) << 7 | (discharge as u8) << 6, 0]);

    // Some inverters take nothing but this name.
    push(MANUFACTURER, b"PYLON   ");
    out
}

/// True if an inverter sent this frame.
pub fn is_inverter(frame: &Frame) -> bool {
    frame.id == Id::Standard(INVERTER)
}

/// Bytes 0 and 1 of the alarm frame.
fn protections(state: &BatteryState) -> [u8; 2] {
    let f = &state.faults;
    let over_voltage = f.cell_overvoltage || f.pack_overvoltage;
    let under_voltage = f.cell_undervoltage || f.pack_undervoltage;
    let hot = f.charge_overtemp || f.discharge_overtemp;
    let cold = f.charge_undertemp || f.discharge_undertemp;
    let discharge_current = f.discharge_overcurrent || f.short_circuit;
    [
        (over_voltage as u8) << 1
            | (under_voltage as u8) << 2
            | (hot as u8) << 3
            | (cold as u8) << 4
            | (discharge_current as u8) << 7,
        f.charge_overcurrent as u8 | (f.frontend_error as u8) << 3,
    ]
}

/// The mean of the pack's probes, in tenths of a degree.
fn mean_temperature(state: &BatteryState) -> Option<i16> {
    let n = i32::try_from(state.temperatures.len()).ok()?;
    let sum: i32 = state.temperatures.iter().map(|t| i32::from(t.0)).sum();
    i16::try_from(sum.checked_div(n)?).ok()
}

fn sat_i16(v: i64) -> i16 {
    v.clamp(i16::MIN.into(), i16::MAX.into()) as i16
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use bms_core::{DeciCelsius, Faults};

    const LIMITS_48V: Limits = Limits {
        charge_dv: 560,
        discharge_dv: 480,
        charge_da: 500,
        discharge_da: 1000,
    };

    fn pack() -> BatteryState {
        BatteryState {
            voltage_mv: 52_340,
            current_ma: -12_300,
            soc_percent: 76,
            soh_percent: Some(98),
            charge_fet_on: true,
            discharge_fet_on: true,
            temperatures: [DeciCelsius(215), DeciCelsius(225)].into_iter().collect(),
            ..Default::default()
        }
    }

    fn data(state: &BatteryState, id: u16) -> std::vec::Vec<u8> {
        let frames = frames(state, &LIMITS_48V);
        let f = frames.iter().find(|f| f.id == Id::Standard(id)).unwrap();
        f.data().to_vec()
    }

    #[test]
    fn a_healthy_pack() {
        let s = pack();
        assert_eq!(frames(&s, &LIMITS_48V).len(), MAX_FRAMES);
        assert_eq!(data(&s, 0x359), [0, 0, 0, 0, 1, b'P', b'N']);
        // 56.0 V, 50.0 A, 100.0 A, 48.0 V.
        assert_eq!(
            data(&s, 0x351),
            [0x30, 0x02, 0xF4, 0x01, 0xE8, 0x03, 0xE0, 0x01]
        );
        assert_eq!(data(&s, 0x355), [76, 0, 98, 0]);
        // 52.34 V, -12.3 A, 22.0 °C.
        assert_eq!(data(&s, 0x356), [0x72, 0x14, 0x85, 0xFF, 0xDC, 0x00]);
        assert_eq!(data(&s, 0x35C), [0xC0, 0]);
        assert_eq!(data(&s, 0x35E), b"PYLON   ");
    }

    #[test]
    fn charging_current_is_positive() {
        let s = BatteryState {
            current_ma: 12_300,
            ..pack()
        };
        assert_eq!(data(&s, 0x356)[2..4], [0x7B, 0x00]);
    }

    /// Charge and discharge current limits, and the enable flags.
    fn allowed(s: &BatteryState) -> (u16, u16, u8) {
        let l = data(s, 0x351);
        (
            u16::from_le_bytes([l[2], l[3]]),
            u16::from_le_bytes([l[4], l[5]]),
            data(s, 0x35C)[0],
        )
    }

    #[test]
    fn nothing_flows_where_the_bms_blocks_it() {
        assert_eq!(allowed(&pack()), (500, 1000, 0xC0));
        let no_charge = BatteryState {
            charge_fet_on: false,
            ..pack()
        };
        assert_eq!(allowed(&no_charge), (0, 1000, 0x40));
        let no_discharge = BatteryState {
            discharge_fet_on: false,
            ..pack()
        };
        assert_eq!(allowed(&no_discharge), (500, 0, 0x80));

        let with = |faults| BatteryState { faults, ..pack() };
        let full = with(Faults {
            cell_overvoltage: true,
            ..Default::default()
        });
        assert_eq!(allowed(&full), (0, 1000, 0x40));
        assert_eq!(data(&full, 0x359)[..2], [0x02, 0]);
        // An empty pack must still charge.
        let empty = with(Faults {
            pack_undervoltage: true,
            ..Default::default()
        });
        assert_eq!(allowed(&empty), (500, 0, 0x80));
        assert_eq!(data(&empty, 0x359)[..2], [0x04, 0]);
        let broken = with(Faults {
            frontend_error: true,
            ..Default::default()
        });
        assert_eq!(allowed(&broken), (0, 0, 0));
        assert_eq!(data(&broken, 0x359)[..2], [0, 0x08]);
    }

    #[test]
    fn says_nothing_without_a_temperature() {
        let s = BatteryState {
            temperatures: Default::default(),
            ..pack()
        };
        assert!(frames(&s, &LIMITS_48V).is_empty());
    }

    #[test]
    fn hears_the_inverter() {
        assert!(is_inverter(&Frame::standard(0x305, &[0; 8])));
        assert!(!is_inverter(&Frame::extended(0x305, &[0; 8])));
        assert!(!is_inverter(&Frame::standard(0x351, &[0; 8])));
    }

    #[test]
    fn any_state_makes_its_frames() {
        for state in bms_core::garbage::states() {
            let n = frames(&state, &LIMITS_48V).len();
            assert_eq!(
                n,
                if state.temperatures.is_empty() {
                    0
                } else {
                    MAX_FRAMES
                }
            );
        }
    }
}
