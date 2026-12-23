//! What the components get to draw a block from, the same for color and
//! monochrome screens.

use bms_core::BatteryState;

use crate::canvas::Canvas;
use crate::color::{Ink, Palette, Rgb, Theme};
use crate::geom::Rect;
use crate::history::History;
use crate::layout::{Align, Block, Kind};
use crate::metric::{Format, Metric, Text};

/// One block, ready to draw.
#[derive(Debug, Clone, Copy)]
pub struct View<'a> {
    pub block: &'a Block,
    /// Where it goes, in pixels.
    pub rect: Rect,
    /// The value to show, smoothed; `None` without (fresh) BMS data.
    pub value: Option<i32>,
    /// The pack, for blocks that show more than one number.
    pub state: Option<&'a BatteryState>,
    /// A graph's past values.
    pub history: Option<&'a History>,
    pub theme: &'a Theme,
    pub palette: &'a Palette,
}

impl View<'_> {
    fn format(&self) -> Format {
        Format {
            decimals: self.block.decimals,
            absolute: self.block.absolute,
            fahrenheit: self.theme.fahrenheit,
        }
    }

    /// The metric behind the block's number.
    pub fn metric(&self) -> Metric {
        match self.block.kind {
            Kind::Battery => Metric::Soc,
            Kind::Cells => Metric::CellSpread,
            _ => self.block.metric,
        }
    }

    pub fn number(&self) -> Text {
        self.metric().format(self.value, self.format())
    }

    pub fn number_of(&self, value: i32) -> Text {
        self.metric().format(Some(value), self.format())
    }

    /// The widest number to keep room for.
    pub fn template(&self) -> Text {
        self.metric().template(self.value, self.format())
    }

    pub fn unit(&self) -> &'static str {
        if self.block.unit {
            self.metric().unit(self.theme.fahrenheit)
        } else {
            ""
        }
    }

    /// The label, or nothing if it is off.
    pub fn title(&self) -> &str {
        if self.block.label {
            self.block.title()
        } else {
            ""
        }
    }

    /// Lowest and highest value of the scale.
    pub fn range(&self) -> (i32, i32) {
        self.block.range.unwrap_or_else(|| {
            let (lo, hi) = self.block.metric.range();
            if self.block.absolute {
                (0, hi)
            } else {
                (lo, hi)
            }
        })
    }

    /// The value the scale shows (its size when the sign is dropped).
    pub fn level(&self) -> Option<i32> {
        self.value.map(|v| {
            if self.block.absolute {
                v.saturating_abs()
            } else {
                v
            }
        })
    }

    /// Where a bar runs from and to, `len` pixels long: from the scale's
    /// zero if it has one inside, else from its low end.
    pub fn span(&self, len: i32) -> Option<(i32, i32)> {
        let (lo, hi) = self.range();
        let at = |v: i32| position(v, (lo, hi), len);
        let zero = at(0.clamp(lo, hi));
        let v = at(self.level()?);
        Some((zero.min(v), zero.max(v)))
    }

    /// The block's color for its present value.
    pub fn color(&self) -> Rgb {
        match self.value {
            // Its stops are cell voltages, its number is their spread.
            Some(_) if self.block.kind == Kind::Cells => self.palette.ink(self.block.ink),
            Some(v) => self.color_of(v),
            None => self.palette.dim,
        }
    }

    /// The block's color role for its present value, unblended.
    pub fn ink(&self) -> Ink {
        let b = self.block;
        let Some(v) = self.level() else {
            return Ink::Dim;
        };
        if b.kind == Kind::Cells {
            return b.ink;
        }
        let passed = b.stops.iter().take_while(|s| s.from <= v);
        passed.last().map_or(b.ink, |s| s.ink)
    }

    /// The block's color for a value.
    pub fn color_of(&self, value: i32) -> Rgb {
        let b = self.block;
        let value = if b.absolute {
            value.saturating_abs()
        } else {
            value
        };
        let ink = |i: Ink| self.palette.ink(i);
        let next = b.stops.iter().position(|s| s.from > value);
        let passed = next.unwrap_or(b.stops.len());
        let Some(last) = passed.checked_sub(1).and_then(|i| b.stops.get(i)) else {
            return ink(b.ink);
        };
        match b.stops.get(passed) {
            Some(up) if b.blend => {
                let t = position(value, (last.from, up.from), 255);
                ink(last.ink).blend(ink(up.ink), t as u8)
            }
            _ => ink(last.ink),
        }
    }

    /// The color behind the block's content.
    pub fn ground(&self) -> Rgb {
        if self.block.card {
            self.palette.card
        } else {
            self.palette.ground
        }
    }

    pub fn charging(&self) -> bool {
        self.state.is_some_and(BatteryState::is_charging)
    }

    /// Scale of a [`Kind::Cells`] block: around the cells, unless set.
    pub fn cell_range(&self) -> (i32, i32) {
        if let Some(r) = self.block.range {
            return r;
        }
        let cells = self.state.map(|s| (s.min_cell_mv(), s.max_cell_mv()));
        let Some((Some(lo), Some(hi))) = cells else {
            return Metric::CellMin.range();
        };
        let (lo, hi) = (i32::from(lo), i32::from(hi));
        let margin = (hi - lo).max(20);
        (lo - margin, hi + margin / 4)
    }

    /// Whether a [`Kind::Cells`] block shows distances from the average.
    pub fn is_delta(&self) -> bool {
        self.block.kind == Kind::Cells && self.block.style == 1
    }

    /// How far a cell is from the average, in thousandths of a millivolt.
    pub fn cell_offset(&self, mv: u16) -> i32 {
        let cells = self.state.map_or(&[][..], |s| &s.cell_mv);
        let sum: i64 = cells.iter().map(|c| i64::from(*c) * 1000).sum();
        let mean = sum / (cells.len() as i64).max(1);
        (i64::from(mv) * 1000 - mean) as i32
    }

    /// The offset that fills half the block: as set, or the largest there
    /// is, but at least 5 mV, so that a balanced pack looks like one.
    fn cell_reach(&self) -> i32 {
        if let Some((lo, hi)) = self.block.range {
            return lo.saturating_abs().max(hi.saturating_abs());
        }
        let cells = self.state.map_or(&[][..], |s| &s.cell_mv);
        let offsets = cells.iter().map(|c| self.cell_offset(*c).saturating_abs());
        offsets.max().unwrap_or(0).max(5_000)
    }

    /// The part of `slot` a cell's bar fills.
    pub fn cell_bar(&self, mv: u16, slot: Rect) -> Rect {
        if !self.is_delta() {
            let h = position(i32::from(mv), self.cell_range(), slot.h).max(1);
            return Rect::new(slot.x, slot.bottom() - h, slot.w, h);
        }
        let (above, below) = slot.split_top(slot.h / 2);
        let (offset, reach) = (self.cell_offset(mv), (0, self.cell_reach()));
        let up = position(offset, reach, above.h);
        let down = position(offset.saturating_neg(), reach, below.h);
        Rect::new(slot.x, below.y - up, slot.w, up + down)
    }

    /// Lowest and highest value of a graph's scale: as set, or around its
    /// values.
    pub fn graph_range(&self) -> (i32, i32) {
        if let Some(r) = self.block.range {
            return r;
        }
        let seen = self.history.and_then(|h| {
            h.points().filter_map(|p| p.map(|v| self.absolute(v))).fold(
                None,
                |a: Option<(i32, i32)>, v| {
                    Some(a.map_or((v, v), |(lo, hi)| (lo.min(v), hi.max(v))))
                },
            )
        });
        let Some((lo, hi)) = seen else {
            return self.range();
        };
        let span = self.metric().min_span();
        let missing = (span - hi.saturating_sub(lo)).max(0);
        // Grow around the values, but not below zero for what can't go there.
        let mut low = lo.saturating_sub(missing / 2);
        if lo >= 0 {
            low = low.max(0);
        }
        (low, low.saturating_add(hi.saturating_sub(lo).max(span)))
    }

    /// A value as the block shows it: without its sign if that is off.
    pub fn absolute(&self, v: i32) -> i32 {
        if self.block.absolute {
            v.saturating_abs()
        } else {
            v
        }
    }

    /// Left edge of something `w` pixels wide, by the block's alignment.
    pub fn align(&self, r: &Rect, w: i32) -> i32 {
        r.x + match self.block.align {
            Align::Left => 0,
            Align::Center => (r.w - w) / 2,
            Align::Right => r.w - w,
        }
    }
}

/// `v` between `lo` and `hi` as 0..=`len`.
pub fn position(v: i32, (lo, hi): (i32, i32), len: i32) -> i32 {
    let span = (i64::from(hi) - i64::from(lo)).max(1);
    let v = i64::from(v.clamp(lo, hi.max(lo))) - i64::from(lo);
    ((v * i64::from(len) + span / 2) / span) as i32
}

/// How far back a graph reaches, for its header: `90s`, `10m`, `12h`.
pub fn window_label(secs: u32) -> Text {
    let mut out = Text::new();
    let _ = match secs {
        0..=119 => core::fmt::write(&mut out, format_args!("{secs}s")),
        120..=7199 => core::fmt::write(&mut out, format_args!("{}m", secs / 60)),
        _ => core::fmt::write(&mut out, format_args!("{}h", secs / 3600)),
    };
    out
}

/// A canvas narrowed to part of another.
#[derive(Debug)]
pub struct Clip<'a, C> {
    pub canvas: &'a mut C,
    pub to: Rect,
}

impl<C: Canvas> Canvas for Clip<'_, C> {
    fn clip(&self) -> Rect {
        self.canvas.clip().intersect(&self.to)
    }

    fn row(&mut self, x: i32, y: i32, coverage: &[u8], color: Rgb) {
        if let Some((x, cov)) = crate::canvas::clip_row(&self.clip(), x, y, coverage) {
            self.canvas.row(x, y, cov, color);
        }
    }

    fn fill(&mut self, r: Rect, color: Rgb) {
        let r = r.intersect(&self.to);
        self.canvas.fill(r, color);
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::layout::Stop;

    fn colors(blend: bool, values: [i32; 4]) -> [Rgb; 4] {
        let block = Block {
            ink: Ink::Bad,
            stops: [(20_000, Ink::Warn), (50_000, Ink::Good)]
                .map(|(from, ink)| Stop { from, ink })
                .into_iter()
                .collect(),
            blend,
            ..Block::default()
        };
        let theme = Theme::default();
        let palette = theme.palette();
        values.map(|v| {
            View {
                block: &block,
                rect: Rect::default(),
                value: Some(v),
                state: None,
                history: None,
                theme: &theme,
                palette: &palette,
            }
            .color()
        })
    }

    #[test]
    fn colors_follow_the_value() {
        let p = Theme::default().palette();
        assert_eq!(
            colors(false, [0, 20_000, 49_999, 90_000]),
            [p.bad, p.warn, p.warn, p.good]
        );
        let c = colors(true, [0, 20_000, 35_000, 90_000]);
        assert_eq!([c[0], c[1], c[3]], [p.bad, p.warn, p.good]);
        assert!(c[2] != p.warn && c[2] != p.good);
    }

    /// A cell block's stops are cell voltages: its spread must not be
    /// measured by them.
    #[test]
    fn cell_stops_dont_color_the_spread() {
        let block = Block {
            kind: Kind::Cells,
            stops: [Stop {
                from: 3_500,
                ink: Ink::Bad,
            }]
            .into_iter()
            .collect(),
            ..Block::default()
        };
        let theme = Theme::default();
        let palette = theme.palette();
        let v = View {
            block: &block,
            rect: Rect::default(),
            value: Some(8_000),
            state: None,
            history: None,
            theme: &theme,
            palette: &palette,
        };
        assert_eq!(v.ink(), Ink::Text);
        assert_eq!(v.color(), palette.text);
        assert_eq!(v.color_of(3_600), palette.bad);
    }

    #[test]
    fn delta_bars_start_in_the_middle() {
        let state = BatteryState {
            cell_mv: [3290, 3300, 3305, 3305].into_iter().collect(),
            ..Default::default()
        };
        let theme = Theme::default();
        let palette = theme.palette();
        let bars = |range: Option<(i32, i32)>, state: &BatteryState| {
            let block = Block {
                kind: Kind::Cells,
                style: 1,
                range,
                ..Block::default()
            };
            let v = View {
                block: &block,
                rect: Rect::default(),
                value: None,
                state: Some(state),
                history: None,
                theme: &theme,
                palette: &palette,
            };
            let slot = Rect::new(0, 10, 4, 40);
            let bars = state.cell_mv.iter().map(|mv| v.cell_bar(*mv, slot));
            bars.map(|b| (b.y, b.bottom()))
                .collect::<std::vec::Vec<_>>()
        };
        // 10 mV below the average fills the lower half.
        assert_eq!(bars(None, &state), [(30, 50), (30, 30), (20, 30), (20, 30)]);
        // A fixed scale of 5 mV cuts it off there.
        assert_eq!(
            bars(Some((0, 5_000)), &state),
            [(30, 50), (30, 30), (10, 30), (10, 30)]
        );
        // The smallest differences don't fill the block.
        let even = BatteryState {
            cell_mv: [3300, 3302].into_iter().collect(),
            ..Default::default()
        };
        assert_eq!(bars(None, &even), [(30, 34), (26, 30)]);
        // Nonsense from a BMS stays inside.
        let wild = BatteryState {
            cell_mv: [0, u16::MAX].into_iter().collect(),
            ..Default::default()
        };
        assert_eq!(bars(None, &wild), [(30, 50), (10, 30)]);
    }

    #[test]
    fn positions_clamp_and_survive_extremes() {
        assert_eq!(position(5, (0, 10), 100), 50);
        assert_eq!(position(-5, (0, 10), 100), 0);
        assert_eq!(position(50, (0, 10), 100), 100);
        assert_eq!(position(0, (i32::MIN, i32::MAX), 100), 50);
        assert_eq!(position(3, (3, 3), 100), 0);
    }
}
