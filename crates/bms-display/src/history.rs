//! A graph's past values.

/// Points a graph keeps, whatever time it spans.
pub const POINTS: usize = 160;

/// Marks a stretch without BMS data; no metric reaches it.
const GAP: i32 = i32::MIN;

/// A ring of averages, one per 1/[`POINTS`] of the graph's window.
#[derive(Debug, Clone)]
pub struct History {
    points: [i32; POINTS],
    /// Where the next point goes; the oldest one once full.
    next: usize,
    len: usize,
    /// Time one point covers.
    step_ms: u32,
    /// The point being gathered.
    since_ms: Option<u64>,
    sum: i64,
    count: u32,
}

impl History {
    pub fn new(window_secs: u32) -> Self {
        Self {
            points: [GAP; POINTS],
            next: 0,
            len: 0,
            step_ms: (window_secs.saturating_mul(1000) / POINTS as u32).max(1),
            since_ms: None,
            sum: 0,
            count: 0,
        }
    }

    /// Takes the value at `now_ms`; returns whether the graph changed.
    pub fn push(&mut self, now_ms: u64, value: Option<i32>) -> bool {
        let since = *self.since_ms.get_or_insert(now_ms);
        let step = u64::from(self.step_ms);
        let steps = now_ms.saturating_sub(since) / step;
        if steps > 0 {
            let point = self.gathered().unwrap_or(GAP);
            // A step without a reading of its own (a window so short that
            // readings are further apart) repeats the last one.
            for _ in 0..steps.min(POINTS as u64) {
                self.add(point);
            }
            self.since_ms = Some(since + steps * step);
            (self.sum, self.count) = (0, 0);
        }
        if let Some(v) = value {
            self.sum += i64::from(v);
            self.count = self.count.saturating_add(1);
        }
        steps > 0
    }

    fn gathered(&self) -> Option<i32> {
        (self.count > 0).then(|| (self.sum / i64::from(self.count)) as i32)
    }

    fn add(&mut self, v: i32) {
        if let Some(p) = self.points.get_mut(self.next) {
            *p = v;
        }
        self.next = (self.next + 1) % POINTS;
        self.len = (self.len + 1).min(POINTS);
    }

    /// Every point, oldest first; `None` where there was no data. Always
    /// [`POINTS`] long.
    pub fn points(&self) -> impl Iterator<Item = Option<i32>> {
        (0..POINTS).map(|i| self.get(i))
    }

    /// Point `i`, 0 the oldest.
    pub fn get(&self, i: usize) -> Option<i32> {
        self.points
            .get((self.next + i) % POINTS)
            .copied()
            .filter(|v| *v != GAP)
    }

    /// Keeps the points but starts its clock over.
    pub fn rewind(&mut self) {
        self.since_ms = None;
        (self.sum, self.count) = (0, 0);
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.points().all(|p| p.is_none())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn averages_each_step() {
        let mut h = History::new(160); // a point a second
        assert!(!h.push(0, Some(10)));
        assert!(!h.push(500, Some(20)));
        assert!(h.push(1000, Some(99)));
        assert_eq!(h.get(POINTS - 1), Some(15));
        assert_eq!(h.get(POINTS - 2), None);
    }

    #[test]
    fn gaps_stay_gaps_and_old_points_leave() {
        let mut h = History::new(160);
        for s in 0..400u64 {
            h.push(s * 1000, (s < 390).then_some(s as i32));
        }
        assert_eq!(h.get(POINTS - 1), None);
        assert_eq!(h.get(0), Some(239));
        assert_eq!(h.points().flatten().max(), Some(389));
        // Hours without a tick empty it without looping for hours.
        h.push(u64::MAX, None);
        assert!(h.is_empty());
    }
}
