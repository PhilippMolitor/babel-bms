//! Labels, colours, icons and number formats shared by the panels.

use bms_ble::BmsKind;
use bms_console::{Group, Groups, Level, LinkState, PairError};
use bms_core::BatteryState;
use leptos::prelude::*;

pub(crate) fn kind_label(k: BmsKind) -> &'static str {
    match k {
        BmsKind::Jbd => "JBD",
        BmsKind::Jk => "JK",
        BmsKind::Daly => "Daly",
        BmsKind::Ant => "ANT",
    }
}

pub(crate) fn pair_error(e: PairError) -> &'static str {
    match e {
        PairError::Connect => {
            "Couldn't connect. Is the BMS in range, and is the phone app closed? A BMS takes one connection at a time."
        }
        PairError::NotABms => "That device doesn't have the BMS's Bluetooth service.",
        PairError::NoData => "Connected, but the BMS sent no valid data.",
        PairError::WrongPin => {
            "The BMS is password protected and the PIN didn't work (the factory PINs were tried too)."
        }
        PairError::Failed => "Bluetooth error or timeout. Try again.",
        PairError::NotSaved => "The BMS answered, but the board couldn't save it. Try again.",
    }
}

/// A group of settings as part of a sentence.
fn group_label(g: Group) -> &'static str {
    match g {
        Group::Pairing => "the paired BMS",
        Group::Can => "the CAN bus",
        Group::Hotspot => "the hotspot",
        Group::Link => "the BMS connection",
        Group::Hid => "the USB battery",
        Group::Relay => "the phone app connection",
        Group::Pins => "the pins",
        Group::Display => "the display",
        Group::Layout => "the display layout",
        Group::Mqtt => "MQTT",
        Group::Nut => "the network UPS",
        Group::Wifi => "the home WiFi",
        Group::Bthome => "Home Assistant",
        Group::Alarms => "the alarms",
    }
}

/// What the page says while the board lists settings it lost.
pub(crate) fn lost_text(lost: Groups) -> Option<String> {
    let mut names = lost.iter().map(group_label).collect::<Vec<_>>();
    let last = names.pop()?;
    let list = match names.is_empty() {
        true => last.to_string(),
        false => format!("{} and {last}", names.join(", ")),
    };
    let open = if lost.contains(Group::Hotspot) {
        " The hotspot has no password now."
    } else {
        ""
    };
    Some(format!(
        "The board lost its settings for {list} and uses the defaults. Please set this up again.{open}"
    ))
}

pub(crate) fn state_label(s: LinkState) -> &'static str {
    match s {
        LinkState::Idle => "Not paired",
        LinkState::Scanning => "Scanning",
        LinkState::Pairing => "Pairing",
        LinkState::Connecting => "Connecting to the BMS",
        LinkState::Connected => "Connected",
        LinkState::Locked => "Password protected",
    }
}

/// How a state reads at a glance: the colour of its dot or badge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Good,
    Busy,
    Warn,
    Bad,
    Muted,
}

impl Tone {
    pub(crate) fn class(self) -> &'static str {
        match self {
            Tone::Good => "good",
            Tone::Busy => "busy",
            Tone::Warn => "warn",
            Tone::Bad => "bad",
            Tone::Muted => "muted",
        }
    }
}

pub(crate) fn state_tone(s: LinkState) -> Tone {
    match s {
        LinkState::Connected => Tone::Good,
        LinkState::Scanning | LinkState::Pairing | LinkState::Connecting => Tone::Busy,
        LinkState::Locked => Tone::Warn,
        LinkState::Idle => Tone::Muted,
    }
}

/// Line icons (24 × 24, stroked), drawn inline so the page needs no assets.
pub(crate) fn icon(name: &'static str) -> impl IntoView {
    let d = match name {
        "laptop" => "M4 5h16a1 1 0 0 1 1 1v10H3V6a1 1 0 0 1 1-1zM1 20h22",
        "plug" => "M12 22v-5M9 8V2M15 8V2M18 8v5a6 6 0 0 1-12 0V8z",
        "bluetooth" => "m7 7 10 10-5 5V2l5 5L7 17",
        "battery" => {
            "M4 6h14a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2zM23 10.5v3M6.5 10v4M10.5 10v4"
        }
        "bolt" => "M13 2 4 14h8l-1 8 9-12h-8z",
        "chip" => {
            "M7 4h10a3 3 0 0 1 3 3v10a3 3 0 0 1-3 3H7a3 3 0 0 1-3-3V7a3 3 0 0 1 3-3zM10 10h4v4h-4zM9 1v3M15 1v3M9 20v3M15 20v3M20 9h3M20 15h3M1 9h3M1 15h3"
        }
        "bus" => "M2 9h20M2 15h20M7 9V4M17 9V4M12 15v5M5 4h4M15 4h4M10 20h4",
        "thermo" => "M14 14.76V4a2 2 0 0 0-4 0v10.76a4 4 0 1 0 4 0z",
        "download" => "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4M7 10l5 5 5-5M12 15V3",
        "check" => "M20 6 9 17l-5-5",
        "alert" => {
            "M12 9v4M12 17h.01M10.3 3.9 1.8 18a2 2 0 0 0 1.7 3h17a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0z"
        }
        "search" => "m21 21-4.3-4.3M11 19a8 8 0 1 0 0-16 8 8 0 0 0 0 16z",
        "terminal" => "m4 17 6-6-6-6M12 19h8",
        "external" => {
            "M15 3h6v6M10 14 21 3M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"
        }
        "lock" => {
            "M6 11h12a1 1 0 0 1 1 1v8a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1v-8a1 1 0 0 1 1-1zM8 11V7a4 4 0 0 1 8 0v4"
        }
        "unlink" => {
            "M18.8 13.4 21 11.2a5 5 0 0 0-7.1-7.1l-2.2 2.2M5.2 10.6 3 12.8a5 5 0 0 0 7.1 7.1l2.2-2.2M8 2v3M2 8h3M16 22v-3M22 16h-3"
        }
        "link" => {
            "M10 13a5 5 0 0 0 7.5.5l3-3a5 5 0 0 0-7-7l-1.7 1.7M14 11a5 5 0 0 0-7.5-.5l-3 3a5 5 0 0 0 7 7l1.7-1.7"
        }
        "broadcast" => {
            "M12 11a1 1 0 1 0 0 2 1 1 0 0 0 0-2zM8.5 15.5a5 5 0 0 1 0-7M15.5 8.5a5 5 0 0 1 0 7M5.6 18.4a9 9 0 0 1 0-12.8M18.4 5.6a9 9 0 0 1 0 12.8"
        }
        "server" => "M4 4h16v6H4zM4 14h16v6H4zM8 7h.01M8 17h.01",
        "wifi" => {
            "M12 20h.01M2 8.8a15 15 0 0 1 20 0M5 12.9a10 10 0 0 1 14 0M8.5 16.4a5 5 0 0 1 7 0"
        }
        "display" => {
            "M4 4h16a1 1 0 0 1 1 1v14a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1zM7 9h6M7 13h10"
        }
        "home" => "M3 11.5 12 4l9 7.5M5.5 10v10h13V10M10 20v-5h4v5",
        "phone" => "M8 2h8a2 2 0 0 1 2 2v16a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2zM11 18h2",
        "light" => "M9 18h6M10 22h4M12 2a7 7 0 0 0-4 12.7V16h8v-1.3A7 7 0 0 0 12 2z",
        "switch" => "M8 6h8a6 6 0 0 1 0 12H8A6 6 0 0 1 8 6zM16 10a2 2 0 1 0 0 4 2 2 0 0 0 0-4z",
        "bell" => "M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9M10.3 21a2 2 0 0 0 3.4 0",
        "sound" => "M11 5 6 9H2v6h4l5 4zM15.5 8.5a5 5 0 0 1 0 7M18.7 5.3a9 9 0 0 1 0 13.4",
        "plus" => "M12 5v14M5 12h14",
        "minus" => "M5 12h14",
        "trash" => "M3 6h18M8 6V3h8v3M6 6l1 15h10l1-15M10 11v5M14 11v5",
        "copy" => "M9 9h11v11H9zM5 15H4V4h11v1",
        "file" => "M14 2H6v20h12V6zM14 2v4h4M9 12h6M9 16h6",
        "undo" => "M9 14 4 9l5-5M4 9h10a6 6 0 0 1 0 12h-3",
        "redo" => "m15 14 5-5-5-5M20 9H10a6 6 0 0 0 0 12h3",
        "left" => "M19 12H5M11 6l-6 6 6 6",
        "right" => "M5 12h14M13 6l6 6-6 6",
        "up" => "M12 19V5M6 11l6-6 6 6",
        "down" => "M12 5v14M6 13l6 6 6-6",
        "number" => "M4 9h16M4 15h16M10 3 8 21M16 3l-2 18",
        "bar" => "M3 9h18v6H3zM13 9v6",
        "gauge" => "M5 19a9 9 0 1 1 14 0M12 14l4-5",
        "graph" => "M3 3v18h18M7 14l4-4 3 3 5-6",
        "cells" => "M4 20v-8M9 20V6M14 20V10M19 20V8",
        "text" => "M5 7V4h14v3M12 4v16M9 20h6",
        "x" => "M18 6 6 18M6 6l12 12",
        "chevron" => "m9 6 6 6-6 6",
        "info" => "M12 22a10 10 0 1 0 0-20 10 10 0 0 0 0 20zM12 16v-4M12 8h.01",
        _ => "",
    };
    view! {
        <svg class="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"
            stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
            <path d=d />
        </svg>
    }
}

/// The BabelBMS mark: a battery cell, drawn in the current text colour.
pub(crate) fn logo() -> impl IntoView {
    view! {
        <svg class="logo" viewBox="0 0 24 24" aria-hidden="true">
            <rect x="3" y="6" width="16" height="12" rx="2.5" fill="none" stroke="currentColor" stroke-width="2" />
            <path d="M21.5 10.5v3" stroke="currentColor" stroke-width="2" stroke-linecap="round" />
            <rect x="6" y="9" width="4" height="6" rx="1" fill="currentColor" />
            <rect x="11.5" y="9" width="4" height="6" rx="1" fill="currentColor" opacity="0.45" />
        </svg>
    }
}

/// The GitHub mark (Octicons `mark-github`, MIT), filled, for the link to the source.
pub(crate) fn github_mark() -> impl IntoView {
    view! {
        <svg class="icon" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
            <path d="M8 0c4.42 0 8 3.58 8 8a8.013 8.013 0 0 1-5.45 7.59c-.4.08-.55-.17-.55-.38 0-.27.01-1.13.01-2.2 0-.75-.25-1.23-.54-1.48 1.78-.2 3.65-.88 3.65-3.95 0-.88-.31-1.59-.82-2.15.08-.2.36-1.02-.08-2.12 0 0-.67-.22-2.2.82-.64-.18-1.32-.27-2-.27-.68 0-1.36.09-2 .27-1.53-1.03-2.2-.82-2.2-.82-.44 1.1-.16 1.92-.08 2.12-.51.56-.82 1.28-.82 2.15 0 3.06 1.86 3.75 3.64 3.95-.23.2-.44.55-.51 1.07-.46.21-1.61.55-2.33-.66-.15-.24-.6-.83-1.23-.82-.67.01-.27.38.01.53.34.19.73.9.82 1.13.16.45.68 1.31 2.69.94 0 .67.01 1.3.01 1.49 0 .21-.15.45-.55.38A7.995 7.995 0 0 1 0 8c0-4.42 3.58-8 8-8Z" />
        </svg>
    }
}

/// Signal strength as 1 to 4 bars.
pub(crate) fn signal_bars(rssi: i8) -> usize {
    match rssi {
        r if r >= -60 => 4,
        r if r >= -70 => 3,
        r if r >= -80 => 2,
        _ => 1,
    }
}

/// How a signal reads aloud.
pub(crate) fn signal_label(bars: usize) -> &'static str {
    match bars {
        0 | 1 => "weak signal",
        2 => "fair signal",
        3 => "good signal",
        _ => "strong signal",
    }
}

/// A signal as bars.
pub(crate) fn signal(rssi: i8) -> impl IntoView {
    let bars = signal_bars(rssi);
    view! {
        <span class="bars" role="img" aria-label=signal_label(bars) title=format!("{rssi} dBm")>
            {(1..=4).map(|i| view! { <i class:on=move || i <= bars></i> }).collect_view()}
        </span>
    }
}

/// Time to empty while discharging, or to full while charging, from the
/// BMS's own capacity and current. `None` while idle or beyond 99 h.
pub(crate) fn time_left(s: &BatteryState) -> Option<(bool, u32)> {
    let ma = s.current_ma.unsigned_abs();
    if ma == 0 {
        return None;
    }
    let (to_full, mah) = if s.is_charging() {
        (true, s.full_charge_mah.saturating_sub(s.remaining_mah))
    } else if s.is_discharging() {
        (false, s.remaining_mah)
    } else {
        return None;
    };
    let minutes = u64::from(mah) * 60 / u64::from(ma);
    (minutes <= 99 * 60).then_some((to_full, minutes as u32))
}

pub(crate) fn fmt_minutes(m: u32) -> String {
    match (m / 60, m % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m:02} min"),
    }
}

pub(crate) fn soc_tone(soc: u8) -> Tone {
    match soc {
        0..=15 => Tone::Bad,
        16..=30 => Tone::Warn,
        _ => Tone::Good,
    }
}

/// Cell spread, in mV, that still counts as balanced or acceptable.
pub(crate) fn spread_tone(delta_mv: u16) -> Tone {
    match delta_mv {
        0..=20 => Tone::Good,
        21..=60 => Tone::Warn,
        _ => Tone::Bad,
    }
}

/// The cell chart plots each cell's deviation from the pack's mean cell
/// voltage. Returns the mean in mV and the half-height of the axis in mV:
/// the smallest round step that holds the largest deviation, at least 10 mV
/// so a balanced pack reads as level instead of magnifying noise.
pub(crate) fn cell_axis(cells: &[u16]) -> Option<(f64, u16)> {
    if cells.is_empty() {
        return None;
    }
    let mean = cells.iter().map(|&c| f64::from(c)).sum::<f64>() / cells.len() as f64;
    let worst = cells
        .iter()
        .map(|&c| (f64::from(c) - mean).abs())
        .fold(0.0, f64::max);
    let half = [10, 20, 50, 100, 200, 500, 1000, 2000, 5000]
        .into_iter()
        .find(|&s| f64::from(s) >= worst)
        .unwrap_or(5000);
    Some((mean, half))
}

/// Time since the board started, as `1:02:03.456` (`2:03.456` under an hour).
pub(crate) fn fmt_uptime(ms: u32) -> String {
    let (s, ms) = (ms / 1000, ms % 1000);
    let (m, s) = (s / 60, s % 60);
    let (h, m) = (m / 60, m % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}.{ms:03}")
    } else {
        format!("{m}:{s:02}.{ms:03}")
    }
}

/// The colour of a log line; plain info lines have none.
pub(crate) fn level_tone(l: Level) -> Option<Tone> {
    match l {
        Level::Info => None,
        Level::Warn => Some(Tone::Warn),
        Level::Error => Some(Tone::Bad),
    }
}

pub(crate) fn fmt_milli(v: i64, unit: &str) -> String {
    format!("{:.2} {unit}", v as f64 / 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_lost_settings() {
        assert_eq!(lost_text(Groups::NONE), None);
        let some = Groups::NONE.with(Group::Can);
        assert!(
            lost_text(some)
                .unwrap()
                .contains("for the CAN bus and uses")
        );
        let some = some.with(Group::Hotspot).with(Group::Alarms);
        let text = lost_text(some).unwrap();
        assert!(text.contains("for the CAN bus, the hotspot and the alarms and uses"));
        assert!(text.contains("no password"));
    }

    fn state(ma: i32, rem: u32, full: u32) -> BatteryState {
        BatteryState {
            current_ma: ma,
            remaining_mah: rem,
            full_charge_mah: full,
            ..BatteryState::default()
        }
    }

    #[test]
    fn formats_uptime() {
        assert_eq!(fmt_uptime(0), "0:00.000");
        assert_eq!(fmt_uptime(61_005), "1:01.005");
        assert_eq!(fmt_uptime(3_723_456), "1:02:03.456");
        assert_eq!(fmt_uptime(u32::MAX), "1193:02:47.295");
    }

    #[test]
    fn estimates_time_to_empty_and_full() {
        // 50 Ah left at 10 A out: 5 h.
        assert_eq!(
            time_left(&state(-10_000, 50_000, 100_000)),
            Some((false, 300))
        );
        // 25 Ah to go at 20 A in: 75 min.
        assert_eq!(time_left(&state(20_000, 75_000, 100_000)), Some((true, 75)));
        // Idle, sensor noise and absurdly long estimates show nothing.
        assert_eq!(time_left(&state(0, 50_000, 100_000)), None);
        assert_eq!(time_left(&state(-40, 50_000, 100_000)), None);
        assert_eq!(time_left(&state(-100, 100_000, 100_000)), None);
        // Remaining above full (a BMS glitch) doesn't underflow.
        assert_eq!(time_left(&state(5_000, 120_000, 100_000)), Some((true, 0)));
        assert_eq!(fmt_minutes(75), "1 h 15 min");
        assert_eq!(fmt_minutes(120), "2 h");
        assert_eq!(fmt_minutes(9), "9 min");
    }

    #[test]
    fn scales_the_cell_chart_to_a_round_step() {
        assert_eq!(cell_axis(&[]), None);
        // Balanced: 3 mV around the mean still gets the 10 mV floor.
        assert_eq!(cell_axis(&[3300, 3306]), Some((3303.0, 10)));
        // 28 mV spread around 3312 mV: worst deviation 14 mV, so 20 mV.
        let (mean, half) = cell_axis(&[3298, 3326, 3312]).unwrap();
        assert!((mean - 3312.0).abs() < 1e-9);
        assert_eq!(half, 20);
        // A dead cell far off the rest.
        assert_eq!(cell_axis(&[3300, 3300, 3300, 2500]).unwrap().1, 1000);
    }
}
