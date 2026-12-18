//! Rules for a live BMS connection that every protocol shares: when to give
//! up on a BMS that stopped answering, and which PINs to try on a locked one.

use heapless::Vec;

use crate::Pin;

/// Unanswered polls in a row before a running link is dropped and rebuilt.
pub const MAX_MISSES: u8 = 5;
/// Unanswered polls in a row before a device under test (discovery or a
/// `PAIR` from the app) counts as not a working BMS. Lower than
/// [`MAX_MISSES`] so a wrong guess doesn't hold up the next candidate.
pub const VERIFY_MAX_MISSES: u8 = 2;

/// Counts polls in a row that got no valid answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Misses {
    count: u8,
    limit: u8,
}

impl Misses {
    /// A counter for a running link, or for a device under test when
    /// `verify_only` is set.
    pub const fn new(verify_only: bool) -> Self {
        Self {
            count: 0,
            limit: if verify_only {
                VERIFY_MAX_MISSES
            } else {
                MAX_MISSES
            },
        }
    }

    /// A valid answer arrived.
    pub fn answered(&mut self) {
        self.count = 0;
    }

    /// A poll went unanswered.
    pub fn missed(&mut self) {
        self.count = self.count.saturating_add(1);
    }

    /// Unanswered polls in a row so far.
    pub const fn count(&self) -> u8 {
        self.count
    }

    /// How many in a row end the link.
    pub const fn limit(&self) -> u8 {
        self.limit
    }

    /// True once the link should be given up.
    pub const fn exhausted(&self) -> bool {
        self.count >= self.limit
    }
}

/// The PINs to try on a locked BMS, in order: the saved one first, then
/// `defaults`, each once. Entries too long for a [`Pin`] are skipped, and
/// the list stops at `N`.
pub fn pin_order<const N: usize>(saved: Option<&Pin>, defaults: &[&str]) -> Vec<Pin, N> {
    let mut out: Vec<Pin, N> = Vec::new();
    let all = saved
        .map(|p| p.as_str())
        .into_iter()
        .chain(defaults.iter().copied());
    for p in all {
        if out.iter().all(|q| q.as_str() != p)
            && let Ok(pin) = Pin::try_from(p)
            && out.push(pin).is_err()
        {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;

    #[test]
    fn running_link_gives_up_after_max_misses() {
        let mut m = Misses::new(false);
        for _ in 1..MAX_MISSES {
            m.missed();
            assert!(!m.exhausted());
        }
        m.missed();
        assert!(m.exhausted());
        assert_eq!(m.count(), MAX_MISSES);
    }

    #[test]
    fn verification_gives_up_sooner() {
        let mut m = Misses::new(true);
        assert_eq!(m.limit(), VERIFY_MAX_MISSES);
        m.missed();
        assert!(!m.exhausted());
        m.missed();
        assert!(m.exhausted());
    }

    #[test]
    fn an_answer_resets_the_count() {
        let mut m = Misses::new(false);
        for _ in 0..MAX_MISSES - 1 {
            m.missed();
        }
        m.answered();
        m.missed();
        assert_eq!(m.count(), 1);
        assert!(!m.exhausted());
    }

    #[test]
    fn misses_saturate() {
        let mut m = Misses::new(false);
        for _ in 0..300 {
            m.missed();
        }
        assert_eq!(m.count(), u8::MAX);
        assert!(m.exhausted());
    }

    #[test]
    fn saved_pin_first_without_repeats() {
        let saved = Pin::try_from("123123").unwrap();
        let order = pin_order::<8>(Some(&saved), &["000000", "123123", "123456"]);
        let order: std::vec::Vec<&str> = order.iter().map(|p| p.as_str()).collect();
        assert_eq!(order, ["123123", "000000", "123456"]);
    }

    #[test]
    fn defaults_alone_and_capacity() {
        let order = pin_order::<2>(None, &["111111", "222222", "333333"]);
        assert_eq!(order.len(), 2);
        assert_eq!(order[0], "111111");
        let long = "x".repeat(crate::MAX_PIN_LEN + 1);
        assert!(pin_order::<4>(None, &[long.as_str()]).is_empty());
    }
}
