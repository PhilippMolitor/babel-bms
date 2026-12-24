//! When the next reading goes out.

use crate::CHECK_SECS;

/// Times are milliseconds since the start of the board.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    every_ms: u64,
    next: u64,
}

impl Pace {
    /// The first reading goes out at once.
    pub fn new(every_secs: u16) -> Self {
        Self {
            every_ms: u64::from(every_secs.max(1)) * 1000,
            next: 0,
        }
    }

    /// Whether a reading goes out now. `back`: there was none for a while,
    /// so this one doesn't wait for its turn.
    pub fn is_due(&mut self, now: u64, back: bool) -> bool {
        if !back && now < self.next {
            return false;
        }
        let planned = self.next.saturating_add(self.every_ms);
        // On time, the pace stays even. Late, it starts anew.
        self.next = if planned > now && !back {
            planned
        } else {
            now.saturating_add(self.every_ms)
        };
        true
    }

    /// How long to wait before looking again.
    pub fn wait_ms(&self, now: u64) -> u64 {
        self.next.saturating_sub(now).min(CHECK_SECS * 1000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_pace_when_a_round_is_a_little_late() {
        let mut p = Pace::new(1);
        assert!(p.is_due(50_000, false));
        assert_eq!(p.wait_ms(50_100), 900);
        assert!(p.is_due(51_020, false));
        assert_eq!(p.wait_ms(51_020), 980);
        // Far behind, it doesn't catch up with a burst.
        assert!(p.is_due(60_000, false));
        assert!(!p.is_due(60_500, false));
    }

    #[test]
    fn looks_every_ten_seconds_at_least() {
        let mut p = Pace::new(3600);
        assert!(p.is_due(0, false));
        assert_eq!(p.wait_ms(0), 10_000);
        assert!(!p.is_due(10_000, false));
        // The BMS is back: its reading goes out now.
        assert!(p.is_due(20_000, true));
        assert!(!p.is_due(3_610_000, false));
        assert!(p.is_due(3_620_000, false));
    }
}
