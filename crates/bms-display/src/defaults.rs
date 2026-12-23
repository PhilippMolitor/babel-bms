//! The layouts a display starts with.
//!
//! The common OLED sizes each have their own. LCDs, and OLEDs turned
//! upright, get one by shape, stretched to their grid.

use crate::color::Ink;
use crate::layout::{Align, Block, Kind, Layout, Stop, grid};
use crate::metric::Metric;

/// Red when nearly empty, amber when low.
const CHARGE: &[(i32, Ink)] = &[(0, Ink::Bad), (10_000, Ink::Warn), (25_000, Ink::Good)];
/// For OLEDs: inverted when nearly empty.
const CHARGE_MONO: &[(i32, Ink)] = &[(0, Ink::Bad), (10_000, Ink::Text)];
/// LiFePO4 and Li-ion both suffer above this.
const HEAT: &[(i32, Ink)] = &[(45_000, Ink::Warn), (60_000, Ink::Bad)];
const SPREAD: &[(i32, Ink)] = &[(30_000, Ink::Warn), (100_000, Ink::Bad)];

fn block(kind: Kind, metric: Metric, (x, y, w, h): (i32, i32, i32, i32)) -> Block {
    let cell = |v: i32| v.clamp(0, 255) as u8;
    let mut b = Block {
        kind,
        metric,
        x: cell(x),
        y: cell(y),
        w: cell(w),
        h: cell(h),
        ..Block::default()
    };
    match metric {
        // These jump about from reading to reading.
        Metric::Current | Metric::Power => b.smooth = 10,
        Metric::TimeLeft => {
            b.smooth = 100;
            b.every = 20;
        }
        _ => {}
    }
    b
}

fn value(metric: Metric, at: (i32, i32, i32, i32)) -> Block {
    let stops = match metric {
        Metric::TempMax => HEAT,
        Metric::CellSpread => SPREAD,
        _ => &[],
    };
    block(Kind::Value, metric, at).colored(stops)
}

impl Block {
    fn colored(mut self, stops: &[(i32, Ink)]) -> Self {
        self.stops = stops
            .iter()
            .map(|(from, ink)| Stop {
                from: *from,
                ink: *ink,
            })
            .collect();
        self
    }

    fn bare(mut self) -> Self {
        self.label = false;
        self
    }

    fn mute(mut self) -> Self {
        self.value = false;
        self
    }

    fn aligned(mut self, align: Align) -> Self {
        self.align = align;
        self
    }

    fn inked(mut self, ink: Ink) -> Self {
        self.ink = ink;
        self
    }

    fn carded(mut self) -> Self {
        self.card = true;
        self
    }
}

/// The layout a screen of this size (as drawn, after rotation) starts with.
pub fn layout(w: u16, h: u16, color: bool, round: bool) -> Layout {
    let mut l = Layout::default();
    let (cols, rows) = grid(w, h);
    let size = (i32::from(cols), i32::from(rows));
    let mut add = |b: Block| {
        let _ = l.blocks.push(b);
    };
    match (color, round) {
        (false, _) => oled(w, h, size, &mut add),
        (true, true) => dial(size, &mut add),
        (true, false) => lcd(size, &mut add),
    }
    l
}

fn soc_mono(at: (i32, i32, i32, i32)) -> Block {
    value(Metric::Soc, at).bare().colored(CHARGE_MONO)
}

fn oled(w: u16, h: u16, (c, r): (i32, i32), add: &mut impl FnMut(Block)) {
    use Align::{Center, Right};
    use Metric::{CellSpread, Power, Soc, TempMax, TimeLeft, Voltage};
    let plain = |m, at| block(Kind::Value, m, at).bare();
    match (w, h) {
        (128, 64) => {
            add(soc_mono((0, 0, 18, 9)));
            add(plain(Voltage, (19, 0, 13, 4)).aligned(Right));
            add(plain(Power, (19, 5, 13, 4)).aligned(Right));
            add(block(Kind::Bar, Soc, (0, 10, 32, 2)).bare().mute());
            add(plain(TimeLeft, (0, 13, 11, 3)));
            add(plain(TempMax, (12, 13, 8, 3)).aligned(Center));
            add(plain(CellSpread, (21, 13, 11, 3)).aligned(Right));
        }
        (128, 32) => {
            add(soc_mono((0, 0, 13, 8)));
            add(plain(Voltage, (14, 0, 9, 4)).aligned(Right));
            add(plain(Power, (23, 0, 9, 4)).aligned(Right));
            add(plain(TimeLeft, (14, 4, 9, 4)).aligned(Right));
            add(plain(TempMax, (23, 4, 9, 4)).aligned(Right));
        }
        (128, 128) => {
            add(soc_mono((0, 0, 18, 9)));
            add(plain(Voltage, (19, 0, 13, 4)).aligned(Right));
            add(plain(Power, (19, 5, 13, 4)).aligned(Right));
            add(block(Kind::Bar, Soc, (0, 10, 32, 2)).bare().mute());
            add(block(Kind::Graph, Power, (0, 13, 32, 10)).mute());
            add(block(Kind::Cells, Metric::CellMin, (0, 24, 20, 8)));
            add(plain(TimeLeft, (21, 24, 11, 4)).aligned(Right));
            add(plain(TempMax, (21, 28, 11, 4)).aligned(Right));
        }
        (96, 16) => {
            add(soc_mono((0, 0, 9, 4)));
            add(plain(Voltage, (10, 0, 14, 2)).aligned(Right));
            add(plain(Power, (10, 2, 14, 2)).aligned(Right));
        }
        // The small ones: 64 × 32, 64 × 48, 72 × 40.
        _ if c >= r => {
            let big = r * 5 / 8;
            add(soc_mono((0, 0, c, big)).aligned(Center));
            let rest = r - big;
            let half = c / 2;
            if rest >= 4 {
                add(block(Kind::Bar, Soc, (0, big, c, 1)).bare().mute());
            }
            let y = if rest >= 4 { big + 1 } else { big };
            add(plain(Voltage, (0, y, half, r - y)));
            add(plain(Power, (half, y, c - half, r - y)).aligned(Right));
        }
        // Upright.
        _ => {
            let row = (r / 6).max(3);
            let n = (r / row - 2).min(4);
            let battery = r - (n + 1) * row;
            add(soc_mono((0, 0, c, row)).aligned(Center));
            add(block(Kind::Battery, Soc, (0, row, c, battery)).mute());
            let values = [Voltage, Power, TimeLeft, TempMax];
            for (i, m) in (0..n).zip(values) {
                add(plain(m, (0, row + battery + i * row, c, row)).aligned(Center));
            }
        }
    }
}

/// Round LCDs: the charge around the rim, numbers inside.
fn dial((c, r): (i32, i32), add: &mut impl FnMut(Block)) {
    use Align::Center;
    add(block(Kind::Gauge, Metric::Soc, (1, 1, c - 2, r - 2))
        .bare()
        .mute()
        .colored(CHARGE)
        .aligned(Center));
    let at = |x: i32, y: i32, w: i32, h: i32| (x * c / 60, y * r / 60, w * c / 60, h * r / 60);
    add(value(Metric::Soc, at(12, 14, 36, 14))
        .bare()
        .aligned(Center));
    add(value(Metric::Voltage, at(10, 31, 19, 9)).aligned(Center));
    add(value(Metric::Power, at(31, 31, 19, 9)).aligned(Center));
    add(value(Metric::TimeLeft, at(20, 43, 20, 9)).aligned(Center));
}

fn lcd((c, r): (i32, i32), add: &mut impl FnMut(Block)) {
    use Metric::{Current, Power, Soc, TempMax, TimeLeft, Voltage};
    let battery = |at| block(Kind::Battery, Soc, at).bare().colored(CHARGE);
    let gauge = |at| {
        block(Kind::Gauge, Soc, at)
            .bare()
            .colored(CHARGE)
            .aligned(Align::Center)
    };
    let graph = |at| block(Kind::Graph, Power, at).inked(Ink::Accent);
    let cells = |at| block(Kind::Cells, Metric::CellMin, at).inked(Ink::Accent);

    if c * 10 >= r * 26 {
        // A strip, such as 284 × 76.
        let left = c * 5 / 16;
        let right = c / 4;
        let mid = c - left - right - 4;
        let split = r * 11 / 19;
        add(battery((0, 0, left, split)));
        let y = split + 1;
        add(value(TimeLeft, (0, y, left / 2, r - y)));
        add(value(
            TempMax,
            (left / 2 + 1, y, left - left / 2 - 1, r - y),
        ));
        add(graph((left + 2, 0, mid, r)));
        let x = c - right;
        let row = r / 3;
        for (i, m) in (0..).zip([Voltage, Current, Metric::Remaining]) {
            let h = if i == 2 { r - 2 * row } else { row };
            add(value(m, (x, i * row, right, h))
                .bare()
                .aligned(Align::Right));
        }
    } else if c * 10 >= r * 12 && r < 34 {
        // Small and wide: 160 × 80, 160 × 128, 240 × 135.
        let split = r / 2;
        let left = c / 2 - 1;
        add(battery((0, 0, left, split - 1)));
        let x = left + 2;
        let row = (split - 1) / 2;
        add(value(Voltage, (x, 0, c - x, row))
            .bare()
            .aligned(Align::Right));
        add(value(Current, (x, split - 1 - row, c - x, row))
            .bare()
            .aligned(Align::Right));
        if r >= 32 && c >= 56 {
            let wide = c * 3 / 5;
            add(graph((0, split, wide, r - split)));
            add(cells((wide + 1, split, c - wide - 1, r - split)));
        } else {
            add(graph((0, split, c, r - split)));
        }
    } else if c * 10 >= r * 12 {
        // Wide: 320 × 170, 320 × 240, 480 × 320.
        let split = r * 11 / 20;
        let round = split.min(c * 2 / 5);
        add(gauge((0, 0, round, split)));
        let x = round + 1;
        let (w, h) = ((c - x) / 2, split / 2);
        for (i, m) in (0..).zip([Voltage, Current, Power, TimeLeft]) {
            add(value(m, (x + i % 2 * w, i / 2 * h, w, h)).carded());
        }
        let wide = c * 3 / 5;
        add(graph((0, split, wide, r - split)).carded());
        add(cells((wide, split, c - wide, r - split)).carded());
    } else if c * 10 >= r * 9 {
        // Square: 240 × 240, 128 × 128.
        let split = r / 2;
        let half = c / 2;
        add(gauge((0, 0, half, split)));
        let h = split / 2;
        let card = |b: Block| if r >= 50 { b.carded() } else { b };
        add(card(value(Voltage, (half + 1, 0, c - half - 1, h))));
        add(card(value(Current, (half + 1, h, c - half - 1, h))));
        if r >= 50 {
            let low = split + (r - split) * 11 / 20;
            add(graph((0, split, c, low - split)).carded());
            add(cells((0, low, half, r - low)).carded());
            let rest = c - half;
            add(value(TimeLeft, (half, low, rest / 2, r - low)).carded());
            add(value(TempMax, (half + rest / 2, low, rest - rest / 2, r - low)).carded());
        } else {
            add(graph((0, split, c, r - split)));
        }
    } else if c * 10 >= r * 6 {
        // Upright: 240 × 320, 320 × 480, 128 × 160.
        let top = r * 2 / 5;
        add(gauge((0, 0, c, top)));
        let h = (r / 7).max(5);
        let half = c / 2;
        let card = |b: Block| if c >= 50 { b.carded() } else { b };
        for (i, m) in (0..).zip([Voltage, Current, Power, TimeLeft]) {
            add(card(value(m, (i % 2 * half, top + i / 2 * h, half, h))));
        }
        let y = top + 2 * h;
        if c >= 50 {
            let g = (r - y) / 2;
            add(graph((0, y, c, g)).carded());
            add(cells((0, y + g, c, r - y - g)).carded());
        } else {
            add(graph((0, y, c, r - y)));
        }
    } else {
        // Tall and narrow: 76 × 284, 80 × 160, 170 × 320, 135 × 240.
        let top = r / 5;
        add(battery((0, 0, c, top - 1)));
        let bottom = r / 4;
        let rows = r - top - bottom;
        let list = [Voltage, Current, Power, TimeLeft, TempMax];
        let n = (rows / 7).clamp(2, 5);
        let h = rows / n;
        for (i, m) in (0..n).zip(list) {
            add(value(m, (0, top + i * h, c, h - 1)));
        }
        add(graph((0, r - bottom, c, bottom)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Engine;
    use crate::panel::PANELS;

    /// Every panel, every way round: a usable layout that keeps clear of
    /// itself.
    #[test]
    fn every_panel_has_a_layout() {
        for p in PANELS {
            for rotation in 0..4 {
                let (w, h) = p.size(rotation);
                let l = layout(w, h, p.color, p.round);
                let name = p.id;
                assert!(l.blocks.len() >= 3, "{name}");
                let e = Engine::new(w, h, p.color, l.clone());
                assert_eq!(e.layout(), &l, "{name} {w}x{h}: a block doesn't fit");
                // The dial's numbers sit inside its ring on purpose.
                let flat = if p.round {
                    &l.blocks[1..]
                } else {
                    &l.blocks[..]
                };
                for (i, a) in flat.iter().enumerate() {
                    for b in &flat[i + 1..] {
                        let (ra, rb) = (a.rect(w, h), b.rect(w, h));
                        assert!(!ra.intersects(&rb), "{name} {w}x{h}: {a:?} {b:?}");
                    }
                }
            }
        }
    }
}
