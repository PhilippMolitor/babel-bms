//! What a board's status light shows, the same on every board.
//!
//! There is one table of patterns. Each has a rhythm of its own, so a
//! single-color LED tells them all apart; an RGB LED shows the same rhythms
//! and adds a color. Boards differ only in how their LED is driven ([`Kind`]).
//!
//! | Meaning | Rhythm | Color on an RGB LED |
//! |---|---|---|
//! | no BMS set up | one short flash every 3 s | white |
//! | searching or pairing | fast blink, 4 a second | blue |
//! | connecting to the BMS | slow blink, 1 a second | yellow |
//! | connected, data flowing | on | green |
//! | the BMS wants a PIN | three quick flashes, then a pause | red |
//! | a firmware update over WiFi is being written | flicker | purple |
//!
//! While the WiFi hotspot is on, a short cyan flash comes before each round
//! of the pattern, except during an update.
//!
//! `docs/wiring.md` has the same table for users.
#![no_std]
#![forbid(unsafe_code)]

/// How a board's light is driven.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A WS2812 or compatible: any color, sent over one wire.
    Rgb(ColorOrder),
    /// A plain LED of one color, on or off.
    Single {
        /// Lit while its pin is low.
        lit_low: bool,
    },
}

/// The order an RGB LED takes its three bytes in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorOrder {
    /// The usual one for a WS2812.
    Grb,
    Rgb,
}

impl ColorOrder {
    /// The bytes to send for a color; `None` is dark.
    pub fn bytes(self, color: Option<Color>) -> [u8; 3] {
        let (r, g, b) = color.map_or((0, 0, 0), Color::rgb);
        match self {
            Self::Grb => [g, r, b],
            Self::Rgb => [r, g, b],
        }
    }
}

/// The colors in use. A single-color LED is lit for any of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    White,
    Blue,
    Yellow,
    Green,
    Red,
    Cyan,
    Purple,
}

impl Color {
    /// Kept dim: the LED is bright and sits next to the USB port.
    fn rgb(self) -> (u8, u8, u8) {
        match self {
            Self::White => (12, 12, 12),
            Self::Blue => (0, 0, 24),
            Self::Yellow => (20, 12, 0),
            Self::Green => (0, 18, 0),
            Self::Red => (24, 0, 0),
            Self::Cyan => (0, 14, 14),
            Self::Purple => (16, 0, 20),
        }
    }
}

/// How the link to the BMS is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Status {
    /// No BMS set up.
    Idle,
    /// Searching or pairing, started from the setup app.
    Discovering,
    /// A BMS is set up, but no data comes from it yet.
    Connecting,
    /// Data is flowing.
    Connected,
    /// The BMS is password protected and no PIN worked.
    Locked,
}

/// One part of a pattern: a color, or dark, for so many milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    pub color: Option<Color>,
    pub ms: u64,
}

const fn lit(color: Color, ms: u64) -> Step {
    Step {
        color: Some(color),
        ms,
    }
}

const fn dark(ms: u64) -> Step {
    Step { color: None, ms }
}

const IDLE: &[Step] = &[lit(Color::White, 50), dark(2950)];
const DISCOVERING: &[Step] = &[lit(Color::Blue, 125), dark(125)];
const CONNECTING: &[Step] = &[lit(Color::Yellow, 500), dark(500)];
const CONNECTED: &[Step] = &[lit(Color::Green, 1000)];
const LOCKED: &[Step] = &[
    lit(Color::Red, 100),
    dark(100),
    lit(Color::Red, 100),
    dark(100),
    lit(Color::Red, 100),
    dark(1000),
];
const UPDATING: &[Step] = &[lit(Color::Purple, 40), dark(40)];
/// Comes before the pattern while the hotspot is on.
const HOTSPOT: &[Step] = &[lit(Color::Cyan, 80), dark(120)];

/// Everything the light tells about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    pub status: Status,
    /// The WiFi hotspot is on.
    pub hotspot: bool,
    /// A firmware update over WiFi is being written.
    pub updating: bool,
}

impl State {
    /// One round of the pattern, to be repeated.
    pub fn steps(self) -> impl Iterator<Item = Step> {
        let pattern = match self.status {
            _ if self.updating => UPDATING,
            Status::Idle => IDLE,
            Status::Discovering => DISCOVERING,
            Status::Connecting => CONNECTING,
            Status::Connected => CONNECTED,
            Status::Locked => LOCKED,
        };
        let before = if self.hotspot && !self.updating {
            HOTSPOT
        } else {
            &[]
        };
        before.iter().chain(pattern).copied()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;

    const ALL: [Status; 5] = [
        Status::Idle,
        Status::Discovering,
        Status::Connecting,
        Status::Connected,
        Status::Locked,
    ];

    /// Every state that looks different: each status without and with the
    /// hotspot, and an update.
    fn states() -> Vec<State> {
        let mut all: Vec<State> = [false, true]
            .into_iter()
            .flat_map(|hotspot| {
                ALL.map(|status| State {
                    status,
                    hotspot,
                    updating: false,
                })
            })
            .collect();
        all.push(State {
            status: Status::Idle,
            hotspot: true,
            updating: true,
        });
        all
    }

    /// What a single-color LED shows in one round: how long it is on and off
    /// in turn, neighbours that look the same taken together.
    fn rhythm(s: State) -> Vec<(bool, u64)> {
        let mut out: Vec<(bool, u64)> = Vec::new();
        for step in s.steps() {
            let on = step.color.is_some();
            match out.last_mut() {
                Some((last, ms)) if *last == on => *ms += step.ms,
                _ => out.push((on, step.ms)),
            }
        }
        out
    }

    #[test]
    fn one_color_is_enough_to_tell_the_patterns_apart() {
        let all: Vec<_> = states().into_iter().map(rhythm).collect();
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    #[test]
    fn each_status_has_its_own_color() {
        let colors: Vec<Vec<Color>> = states()
            .into_iter()
            .filter(|s| !s.hotspot || s.updating)
            .map(|s| s.steps().filter_map(|p| p.color).collect())
            .collect();
        for (i, a) in colors.iter().enumerate() {
            assert!(a.iter().all(|c| *c == a[0]), "one color per pattern");
            assert!(colors[i + 1..].iter().all(|b| b[0] != a[0]));
        }
    }

    #[test]
    fn an_update_hides_everything_else() {
        for status in ALL {
            for hotspot in [false, true] {
                let s = State {
                    status,
                    hotspot,
                    updating: true,
                };
                assert!(s.steps().eq(UPDATING.iter().copied()));
            }
        }
    }

    #[test]
    fn every_round_takes_time() {
        // The firmware repeats a round at once: one without a wait would
        // keep every other task from running.
        for s in states() {
            assert!(s.steps().all(|p| p.ms > 0));
            assert!(s.steps().next().is_some());
        }
    }

    #[test]
    fn bytes_follow_the_leds_order() {
        let red = Some(Color::Red);
        assert_eq!(ColorOrder::Grb.bytes(red), [0, 24, 0]);
        assert_eq!(ColorOrder::Rgb.bytes(red), [24, 0, 0]);
        assert_eq!(ColorOrder::Grb.bytes(Some(Color::Green)), [18, 0, 0]);
        assert_eq!(ColorOrder::Rgb.bytes(None), [0; 3]);
    }
}
