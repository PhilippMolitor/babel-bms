//! The devices seen during a discovery scan, ranked.

use heapless::Vec;

use crate::{Addr, AdvSummary, BmsKind};

/// One device seen during discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Candidate {
    pub addr: Addr,
    /// Strongest RSSI seen, in dBm.
    pub rssi: i8,
    pub summary: AdvSummary,
}

/// Devices seen during a discovery scan.
///
/// Only connectable devices are tracked. When the table is full, devices that
/// don't look like a BMS make room for new ones.
#[derive(Debug, Default)]
pub struct Candidates<const N: usize> {
    seen: Vec<Candidate, N>,
}

impl<const N: usize> Candidates<N> {
    pub const fn new() -> Self {
        Self { seen: Vec::new() }
    }

    pub fn clear(&mut self) {
        self.seen.clear();
    }

    /// Records one advertising report.
    pub fn observe(&mut self, addr: Addr, rssi: i8, data: &[u8]) {
        if let Some(c) = self.seen.iter_mut().find(|c| c.addr == addr) {
            c.rssi = c.rssi.max(rssi);
            c.summary.merge(data);
            return;
        }
        let mut summary = AdvSummary::default();
        summary.merge(data);
        let candidate = Candidate {
            addr,
            rssi,
            summary,
        };
        if self.seen.is_full() {
            // Evict a device that isn't (yet) recognised as a BMS. Its scan
            // response may still arrive, but a full table means a busy
            // environment and we favour devices we already recognise.
            match self
                .seen
                .iter()
                .position(|c| c.summary.classify().is_none())
            {
                Some(i) => {
                    self.seen.swap_remove(i);
                }
                None => return,
            }
        }
        let _ = self.seen.push(candidate);
    }

    /// Recognised BMSes, strongest signal first (the BMS in the same pack is
    /// usually the closest one).
    pub fn ranked(&self) -> Vec<(Addr, BmsKind, i8), N> {
        self.ranked_by(|_, _| true)
    }

    /// Like [`ranked`](Self::ranked), keeping only devices `keep` accepts.
    pub fn ranked_by(
        &self,
        mut keep: impl FnMut(&Candidate, BmsKind) -> bool,
    ) -> Vec<(Addr, BmsKind, i8), N> {
        let mut out: Vec<(Addr, BmsKind, i8), N> = self
            .seen
            .iter()
            .filter_map(|c| {
                let kind = c.summary.classify()?;
                keep(c, kind).then_some((c.addr, kind, c.rssi))
            })
            .collect();
        out.sort_unstable_by_key(|c| core::cmp::Reverse(c.2));
        out
    }

    pub fn get(&self, addr: Addr) -> Option<&Candidate> {
        self.seen.iter().find(|c| c.addr == addr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adv::{AD_MANUFACTURER, AD_UUID16_COMPLETE};
    use crate::testing::{ADDR_A, ADDR_B, ad};

    #[test]
    fn ranks_by_rssi_and_skips_unknown_devices() {
        let mut c = Candidates::<4>::new();
        let jbd = ad(&[(AD_UUID16_COMPLETE, &[0x00, 0xFF])]);
        let jk = ad(&[
            (AD_UUID16_COMPLETE, &[0xE0, 0xFF]),
            (AD_MANUFACTURER, &[0x65, 0x0B]),
        ]);
        c.observe(ADDR_A, -80, &jbd);
        c.observe(ADDR_B, -60, &jk);
        c.observe(
            Addr {
                bytes: [9; 6],
                random: true,
            },
            -30,
            &[],
        );
        // Stronger reading of A later on.
        c.observe(ADDR_A, -50, &[]);
        let r = c.ranked();
        assert_eq!(r.len(), 2);
        assert_eq!(r[0], (ADDR_A, BmsKind::Jbd, -50));
        assert_eq!(r[1], (ADDR_B, BmsKind::Jk, -60));
    }

    #[test]
    fn full_table_evicts_unrecognised_devices() {
        let mut c = Candidates::<2>::new();
        let jbd = ad(&[(AD_UUID16_COMPLETE, &[0x00, 0xFF])]);
        c.observe(ADDR_A, -70, &jbd);
        c.observe(ADDR_B, -70, &[]);
        let third = Addr {
            bytes: [7; 6],
            random: false,
        };
        c.observe(third, -90, &jbd);
        assert_eq!(c.ranked().len(), 2);
        assert!(c.get(ADDR_B).is_none());
    }
}
