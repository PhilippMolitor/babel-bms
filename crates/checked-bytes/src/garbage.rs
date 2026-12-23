//! Hostile input for tests: what a parser has to survive without a panic.
//!
//! A test hands [`feed`] the frames it knows to be valid and runs its
//! parsers on everything that comes back. The inputs are the same on every
//! run, so one that panics panics again.

extern crate std;

use std::vec::Vec;

/// Repeatable pseudo-random numbers (xorshift64).
#[derive(Debug, Clone)]
pub struct Noise(u64);

impl Noise {
    pub const fn new(seed: u64) -> Self {
        // The generator stays at zero once it is there.
        Self(seed ^ 0x9E37_79B9_7F4A_7C15)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn byte(&mut self) -> u8 {
        (self.next() >> 32) as u8
    }

    /// A number below `n`; 0 when `n` is 0.
    pub fn below(&mut self, n: usize) -> usize {
        ((self.next() >> 32) as usize).checked_rem(n).unwrap_or(0)
    }

    pub fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.byte()).collect()
    }
}

/// Calls `parse` with damaged copies of every frame in `valid` and with
/// noise:
///
/// - the frame cut short at every length,
/// - every single bit flipped, and every byte as `0x00` and as `0xFF`
///   (lengths and counts at their extremes),
/// - a few bytes overwritten, and the tail replaced, with noise,
/// - noise alone, at every length up to twice the longest frame.
pub fn feed(valid: &[&[u8]], mut parse: impl FnMut(&[u8])) {
    let mut noise = Noise::new(valid.len() as u64);
    for &frame in valid {
        for len in 0..frame.len() {
            parse(frame.get(..len).unwrap_or_default());
        }
        let mut damaged = frame.to_vec();
        for i in 0..frame.len() {
            let original = frame.get(i).copied().unwrap_or(0);
            let flips = (0..8).map(|bit| original ^ (1 << bit));
            for value in flips.chain([0x00, 0xFF]) {
                if let Some(b) = damaged.get_mut(i) {
                    *b = value;
                }
                parse(&damaged);
            }
            if let Some(b) = damaged.get_mut(i) {
                *b = original;
            }
        }
        for round in 0..128 {
            let mut damaged = frame.to_vec();
            if round % 2 == 0 {
                for _ in 0..=noise.below(8) {
                    let at = noise.below(damaged.len());
                    if let Some(b) = damaged.get_mut(at) {
                        *b = noise.byte();
                    }
                }
            } else {
                let keep = noise.below(damaged.len());
                let tail = noise.below(2 * frame.len());
                damaged.truncate(keep);
                damaged.extend(noise.bytes(tail));
            }
            parse(&damaged);
        }
    }
    let longest = valid.iter().map(|f| f.len()).max().unwrap_or(0).max(32);
    for len in 0..=2 * longest {
        for _ in 0..4 {
            parse(&noise.bytes(len));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_repeats_and_varies() {
        let (mut a, mut b) = (Noise::new(1), Noise::new(1));
        let bytes = a.bytes(64);
        assert_eq!(bytes, b.bytes(64));
        assert_ne!(bytes, Noise::new(2).bytes(64));
        assert!(bytes.iter().any(|&x| x != bytes[0]));
        assert_eq!(Noise::new(0).below(0), 0);
        assert!((0..100).all(|_| a.below(7) < 7));
    }

    #[test]
    fn feeds_every_kind_of_damage() {
        let frame = [0x10, 0x20, 0x30];
        let mut seen = Vec::new();
        feed(&[&frame], |input| seen.push(input.to_vec()));
        // Cut short, a flipped bit, an extreme, and noise longer than the frame.
        assert!(seen.contains(&std::vec![]));
        assert!(seen.contains(&std::vec![0x10, 0x20]));
        assert!(seen.contains(&std::vec![0x10, 0x21, 0x30]));
        assert!(seen.contains(&std::vec![0x10, 0x20, 0xFF]));
        assert!(seen.iter().any(|i| i.len() == 64));
        // The frame itself is never among them at full length and undamaged
        // by construction of the first two kinds; nothing else is promised.
        assert!(seen.len() > 3 + 3 * 10 + 128);
    }
}
