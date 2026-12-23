//! The components for monochrome OLEDs.
//!
//! Pixels are few and either on or off: text comes from bitmap fonts drawn
//! for small sizes (large numbers from the stroke font), shapes are outlines
//! and solid fills. A block whose color turns [`Ink::Bad`] is shown inverted.

use embedded_graphics::geometry::Point;
use embedded_graphics::image::GetPixel;
use embedded_graphics::mono_font::{MonoFont, iso_8859_1 as fonts};
use embedded_graphics::pixelcolor::BinaryColor;

use crate::canvas::Canvas;
use crate::color::{Ink, Rgb};
use crate::draw::{Arc, SUB, Type, Weight, arc};
use crate::geom::Rect;
use crate::history::POINTS;
use crate::layout::Kind;
use crate::view::{Clip, View, position, window_label};

/// A bitmap font: where its capitals start in the cell, and their height.
#[derive(Debug, Clone, Copy)]
struct Bitmap {
    font: &'static MonoFont<'static>,
    top: i32,
    cap: i32,
}

/// Largest first.
const BITMAPS: [Bitmap; 8] = [
    Bitmap {
        font: &fonts::FONT_10X20,
        top: 3,
        cap: 13,
    },
    Bitmap {
        font: &fonts::FONT_9X18_BOLD,
        top: 4,
        cap: 10,
    },
    Bitmap {
        font: &fonts::FONT_8X13_BOLD,
        top: 1,
        cap: 10,
    },
    Bitmap {
        font: &fonts::FONT_7X13_BOLD,
        top: 2,
        cap: 9,
    },
    Bitmap {
        font: &fonts::FONT_6X10,
        top: 1,
        cap: 7,
    },
    Bitmap {
        font: &fonts::FONT_5X8,
        top: 1,
        cap: 6,
    },
    Bitmap {
        font: &fonts::FONT_5X7,
        top: 0,
        cap: 6,
    },
    Bitmap {
        font: &fonts::FONT_4X6,
        top: 0,
        cap: 5,
    },
];
/// The label font, and the one for tight spots.
const LABEL: Bitmap = BITMAPS[6];
const TINY: Bitmap = BITMAPS[7];

impl Bitmap {
    fn advance(&self) -> i32 {
        self.font.character_size.width as i32
    }

    fn width(&self, s: &str) -> i32 {
        s.chars().count() as i32 * self.advance()
    }

    fn draw<C: Canvas>(&self, c: &mut C, s: &str, x: i32, y: i32, ink: Rgb) -> i32 {
        let (w, h) = (self.advance(), self.font.character_size.height as i32);
        let per_row = self.font.image.size_in_cells(w);
        let mut x = x;
        for ch in s.chars() {
            let i = self.font.glyph_mapping.index(ch) as i32;
            let (gx, gy) = (i % per_row * w, i / per_row * h);
            for row in self.top..h {
                let mut cov = [0u8; 10];
                for (col, a) in (0..w).zip(cov.iter_mut()) {
                    let at = Point::new(gx + col, gy + row);
                    if self.font.image.pixel(at) == Some(BinaryColor::On) {
                        *a = 255;
                    }
                }
                c.row(x, y + row - self.top, &cov, ink);
            }
            x += w;
        }
        x
    }
}

trait Cells {
    fn size_in_cells(&self, w: i32) -> i32;
}

impl<T: embedded_graphics::geometry::OriginDimensions> Cells for T {
    fn size_in_cells(&self, w: i32) -> i32 {
        (self.size().width as i32 / w.max(1)).max(1)
    }
}

/// Text at some size, from whichever font suits it.
#[derive(Debug, Clone, Copy)]
enum Face {
    Bitmap(Bitmap),
    Stroke(Type),
}

impl Face {
    /// The largest face whose `s` fits `w` × `h` (the capitals; tails hang
    /// below). `None` if even the smallest is too wide.
    fn fit(s: &str, w: i32, h: i32, weight: Weight) -> Option<Self> {
        // The stroke font takes over where the bitmaps end.
        if h > 13 {
            let mut t = Type::fit(s, w, h, weight).whole();
            // Whole pixels may have made the pen thicker.
            while t.width(s) > w && t.cap() > 13 {
                t = Type::new(t.cap() - 1, weight).whole();
            }
            if t.cap() > 13 && t.width(s) <= w {
                return Some(Self::Stroke(t));
            }
        }
        BITMAPS
            .into_iter()
            .find(|b| b.cap <= h && b.width(s) <= w)
            .map(Self::Bitmap)
    }

    fn cap(&self) -> i32 {
        match self {
            Self::Bitmap(b) => b.cap,
            Self::Stroke(t) => t.cap(),
        }
    }

    fn width(&self, s: &str) -> i32 {
        match self {
            Self::Bitmap(b) => b.width(s),
            Self::Stroke(t) => t.width(s),
        }
    }

    fn draw<C: Canvas>(&self, c: &mut C, s: &str, x: i32, y: i32, ink: Rgb) -> i32 {
        match self {
            Self::Bitmap(b) => b.draw(c, s, x, y, ink),
            Self::Stroke(t) => t.draw(c, s, x, y, ink),
        }
    }
}

/// Lit and dark, swapped for a light theme and for alarms.
#[derive(Debug, Clone, Copy)]
struct Pens {
    ink: Rgb,
    ground: Rgb,
}

/// Lit or dark ground behind everything.
pub fn ground(light: bool) -> Rgb {
    if light { Rgb::WHITE } else { Rgb::BLACK }
}

/// Draws one block; the ground is already filled.
pub fn draw<C: Canvas>(c: &mut C, v: &View<'_>) {
    let alarm = v.ink() == Ink::Bad && !matches!(v.block.kind, Kind::Status | Kind::Text);
    let p = Pens {
        ink: ground(!(v.theme.light ^ alarm)),
        ground: ground(v.theme.light ^ alarm),
    };
    let mut r = v.rect;
    if alarm {
        c.fill(r, p.ground);
    }
    if v.block.card {
        frame(c, r, p.ink);
        r = r.inset(if r.h > 14 { 3 } else { 2 });
    } else if alarm {
        r = r.inset(1);
    }
    if r.is_empty() {
        return;
    }
    match v.block.kind {
        Kind::Value => value(c, v, r, p),
        Kind::Bar => bar(c, v, r, p),
        Kind::Battery => battery(c, v, r, p),
        Kind::Gauge => gauge(c, v, r, p),
        Kind::Graph => graph(c, v, r, p),
        Kind::Cells => cells(c, v, r, p),
        Kind::Status => status(c, v, r, p),
        Kind::Text => text(c, v, r, p),
    }
}

/// A one-pixel outline without its corner pixels.
fn frame<C: Canvas>(c: &mut C, r: Rect, ink: Rgb) {
    c.fill(Rect::new(r.x + 1, r.y, r.w - 2, 1), ink);
    c.fill(Rect::new(r.x + 1, r.bottom() - 1, r.w - 2, 1), ink);
    c.fill(Rect::new(r.x, r.y + 1, 1, r.h - 2), ink);
    c.fill(Rect::new(r.right() - 1, r.y + 1, 1, r.h - 2), ink);
}

fn weight(v: &View<'_>) -> Weight {
    if v.block.bold {
        Weight::Bold
    } else {
        Weight::Regular
    }
}

/// A number's face, its unit's, and the unit's width with the space before
/// it; without the unit if both don't fit.
fn number(v: &View<'_>, w: i32, h: i32) -> (Face, Bitmap, i32) {
    let h = match v.block.size {
        0 => h,
        s => i32::from(s).min(h),
    };
    let template = v.template();
    let unit = v.unit();
    let small = if h >= 20 {
        BITMAPS[4]
    } else if h >= 9 {
        LABEL
    } else {
        TINY
    };
    let unit_w = if unit.is_empty() {
        0
    } else {
        small.width(unit) + 1
    };
    let fit = |w| Face::fit(&template, w, h, weight(v));
    let smallest = Face::Bitmap(TINY);
    match (fit(w - unit_w), fit(w)) {
        // The unit may cost a size, not half the number.
        (Some(with), Some(alone)) if with.cap() * 2 > alone.cap() => (with, small, unit_w),
        (_, alone) => (alone.unwrap_or(smallest), small, 0),
    }
}

fn draw_number<C: Canvas>(c: &mut C, v: &View<'_>, r: Rect, right: bool, p: Pens) -> i32 {
    let (face, small, unit_w) = number(v, r.w, r.h);
    let s = v.number();
    let w = face.width(&s) + unit_w;
    let x = if right { r.right() - w } else { v.align(&r, w) };
    let y = r.y + (r.h - face.cap()) / 2;
    let end = face.draw(c, &s, x, y, p.ink);
    if unit_w > 0 {
        small.draw(c, v.unit(), end + 1, y + face.cap() - small.cap, p.ink);
    }
    w
}

fn label_face(s: &str, w: i32) -> Option<Bitmap> {
    [LABEL, TINY].into_iter().find(|b| b.width(s) <= w)
}

fn value<C: Canvas>(c: &mut C, v: &View<'_>, r: Rect, p: Pens) {
    let mut r = r;
    let title = v.title();
    if !title.is_empty()
        && let Some(f) = label_face(title, r.w)
    {
        if r.h >= f.cap + 8 {
            f.draw(c, title, v.align(&r, f.width(title)), r.y, p.ink);
            r = r.split_top(f.cap + 2).1;
        } else if r.w - f.width(title) >= 28 {
            f.draw(c, title, r.x, r.y + (r.h - f.cap) / 2, p.ink);
            r = r.split_left(f.width(title) + 4).1;
        }
    }
    draw_number(c, v, r, false, p);
}

/// Label left, number right, above something; what is left below.
fn header<C: Canvas>(c: &mut C, v: &View<'_>, r: Rect, title: &str, p: Pens) -> Rect {
    let number = v.block.value;
    if (title.is_empty() && !number) || r.h < 14 {
        return r;
    }
    let cap = if r.h >= 32 { LABEL.cap + 1 } else { LABEL.cap };
    let (top, rest) = r.split_top(cap);
    let mut left = r.w;
    if number {
        left -= draw_number(c, v, top, true, p) + 3;
    }
    if !title.is_empty()
        && let Some(f) = label_face(title, left)
    {
        f.draw(c, title, top.x, top.y + cap - f.cap, p.ink);
    }
    rest.split_top(2).1
}

fn bar<C: Canvas>(c: &mut C, v: &View<'_>, r: Rect, p: Pens) {
    let upright = r.h > r.w * 3 / 2;
    let mut r = r;
    if !upright {
        let full = r;
        r = header(c, v, r, v.title(), p);
        if r == full && v.block.value && r.w >= 40 && r.h >= TINY.cap {
            let room = Rect::new(r.x + r.w * 2 / 3, r.y, r.w / 3, r.h);
            let w = draw_number(c, v, room, true, p);
            let template = v.template();
            let most = number(v, room.w, room.h);
            let keep = w.max(most.0.width(&template) + most.2);
            r.w -= keep + 3;
        }
    }
    if r.w < 4 || r.h < 3 {
        return;
    }
    frame(c, r, p.ink);
    let inner = r.inset(if r.w.min(r.h) >= 7 { 2 } else { 1 });
    let len = if upright { inner.h } else { inner.w };
    let Some((from, to)) = v.span(len) else {
        return;
    };
    let part = |a: i32, b: i32| {
        if upright {
            Rect::new(inner.x, inner.bottom() - b, inner.w, b - a)
        } else {
            Rect::new(inner.x + a, inner.y, b - a, inner.h)
        }
    };
    if v.block.style == 1 {
        for a in (0..len).step_by(4) {
            if a + 1 >= from && a + 1 < to {
                c.fill(part(a, (a + 3).min(len)), p.ink);
            }
        }
    } else {
        c.fill(part(from, to), p.ink);
    }
    // The zero of a scale that goes both ways.
    let (lo, hi) = v.range();
    if lo < 0 && hi > 0 {
        let zero = position(0, (lo, hi), len);
        let mark = if upright {
            Rect::new(r.x, inner.bottom() - zero, r.w, 1)
        } else {
            Rect::new(inner.x + zero, r.y, 1, r.h)
        };
        c.fill(mark, p.ink);
    }
}

/// A 5 × 8 bolt, a byte a row.
const BOLT: [u8; 8] = [
    0b00010, 0b00100, 0b01100, 0b11111, 0b00110, 0b00100, 0b01000, 0b10000,
];

fn bolt<C: Canvas>(c: &mut C, x: i32, y: i32, ink: Rgb) {
    for (dy, bits) in (0..).zip(BOLT) {
        let mut cov = [0u8; 5];
        for (i, a) in cov.iter_mut().enumerate() {
            *a = if bits & (0x10 >> i) != 0 { 255 } else { 0 };
        }
        c.row(x, y + dy, &cov, ink);
    }
}

fn battery<C: Canvas>(c: &mut C, v: &View<'_>, r: Rect, p: Pens) {
    let mut r = r;
    let title = v.title();
    if !title.is_empty()
        && r.h >= 20
        && let Some(f) = label_face(title, r.w)
    {
        f.draw(c, title, v.align(&r, f.width(title)), r.y, p.ink);
        r = r.split_top(f.cap + 2).1;
    }
    let upright = r.h > r.w;
    let (body, tip) = if upright {
        let nub = (r.h / 12).clamp(1, 3);
        (
            r.split_top(nub).1,
            Rect::new(r.x + r.w / 3, r.y, r.w - 2 * (r.w / 3), nub),
        )
    } else {
        let nub = (r.w / 16).clamp(1, 3);
        (
            r.split_left(r.w - nub).0,
            Rect::new(r.right() - nub, r.y + r.h / 3, nub, r.h - 2 * (r.h / 3)),
        )
    };
    c.fill(tip, p.ink);
    frame(c, body, p.ink);
    let inner = body.inset(if body.h.min(body.w) >= 9 { 2 } else { 1 });
    let soc = v.value.map_or(0, |s| (s / 1000).clamp(0, 100));
    let (level, empty) = if upright {
        let (empty, level) = inner.split_top(inner.h - soc * inner.h / 100);
        (level, empty)
    } else {
        inner.split_left(soc * inner.w / 100)
    };
    c.fill(level, p.ink);
    let show_bolt = v.charging() && inner.h >= 8 && inner.w >= 5;
    let s = v.number();
    let face = if v.block.value {
        let most = if v.block.size == 0 {
            inner.h - 2
        } else {
            i32::from(v.block.size).min(inner.h)
        };
        let room = inner.w - if show_bolt && !upright { 14 } else { 2 };
        Face::fit("100", room, most.min(inner.h * 4 / 5).max(5), weight(v))
    } else {
        None
    };
    for (to, ink) in [(level, p.ground), (empty, p.ink)] {
        let mut half = Clip { canvas: c, to };
        let w = face.map_or(0, |f| f.width(&s));
        let bolt_w = if show_bolt { 5 } else { 0 };
        let gap = if show_bolt && face.is_some() { 3 } else { 0 };
        let x = inner.x + (inner.w - w - if upright { 0 } else { bolt_w + gap }) / 2;
        if let Some(f) = face {
            f.draw(&mut half, &s, x, inner.y + (inner.h - f.cap()) / 2, ink);
        }
        if show_bolt {
            let (bx, by) = if upright {
                (inner.x + (inner.w - 5) / 2, inner.y + 2)
            } else {
                (x + w + gap, inner.y + (inner.h - 8) / 2)
            };
            bolt(&mut half, bx, by, ink);
        }
    }
}

fn gauge<C: Canvas>(c: &mut C, v: &View<'_>, r: Rect, p: Pens) {
    let half = v.block.style == 1;
    let radius = if half {
        (r.w / 2).min(r.h - 1)
    } else {
        (r.w / 2).min(r.h * 100 / 171)
    };
    let thickness = (radius / 5).clamp(3, 8);
    let cx = v.align(&r, 2 * radius) + radius;
    let height = if half { radius } else { radius * 171 / 100 };
    let cy = r.y + (r.h - height).max(0) / 2 + radius;
    let (start, sweep) = if half { (180, 180) } else { (135, 270) };
    let ring = Arc {
        cx: cx * SUB,
        cy: cy * SUB,
        radius,
        thickness: 1,
        start,
        sweep,
    };
    arc(c, ring, p.ink);
    if let Some((from, to)) = v.span(sweep)
        && to > from
    {
        let level = Arc {
            thickness,
            start: start + from,
            sweep: to - from,
            ..ring
        };
        arc(c, level, p.ink);
    }
    let inner = radius - thickness - 1;
    let middle = if half {
        Rect::new(cx - inner, cy - inner * 2 / 3, 2 * inner, inner * 2 / 3)
    } else {
        Rect::new(cx - inner * 5 / 6, cy - inner / 2, inner * 5 / 3, inner)
    };
    if v.block.value {
        let (face, _, _) = number(v, middle.w, middle.h);
        let s = v.number();
        let x = cx - face.width(&s) / 2;
        face.draw(c, &s, x, middle.y + (middle.h - face.cap()) / 2, p.ink);
    }
    let below = if v.title().is_empty() {
        v.unit()
    } else {
        v.title()
    };
    if !half
        && !below.is_empty()
        && let Some(f) = label_face(below, radius * 5 / 4)
    {
        let y = (cy + radius * 71 / 100 - f.cap).max(middle.bottom() + 1);
        f.draw(c, below, cx - f.width(below) / 2, y, p.ink);
    }
}

fn graph<C: Canvas>(c: &mut C, v: &View<'_>, r: Rect, p: Pens) {
    let mut title = heapless::String::<24>::new();
    let _ = title.push_str(v.title());
    if v.block.label && r.w >= 90 {
        let _ = title.push(' ');
        let _ = title.push_str(&window_label(v.block.window));
    }
    let plot = header(c, v, r, &title, p);
    if plot.w < 2 || plot.h < 2 {
        return;
    }
    let range = v.graph_range();
    let level = |value: i32| plot.bottom() - 1 - position(v.absolute(value), range, plot.h - 1);
    let zero = level(0.clamp(range.0, range.1));
    if v.block.scale {
        // A dotted zero line (or base) and ticks at the left.
        for x in (0..plot.w).step_by(4) {
            c.fill(Rect::new(plot.x + x, zero, 1, 1), p.ink);
        }
        for y in [plot.y, plot.y + plot.h / 2, plot.bottom() - 1] {
            c.fill(Rect::new(plot.x, y, 2, 1), p.ink);
        }
    }
    let Some(h) = v.history else { return };
    let mut last = None;
    for x in 0..plot.w {
        // Newest at the right edge, whole points only.
        let i = (x as usize * (POINTS - 1)) / (plot.w as usize - 1);
        let y = h.get(i).map(level);
        if let Some(y) = y {
            let px = plot.x + x;
            match v.block.style {
                1 => {}
                // Every other pixel reads as gray.
                0 => {
                    for fy in y.min(zero)..=y.max(zero) {
                        if (px + fy) % 2 == 0 {
                            c.fill(Rect::new(px, fy, 1, 1), p.ink);
                        }
                    }
                }
                _ if x % 3 != 2 => {
                    let (a, b) = (y.min(zero), y.max(zero));
                    c.fill(Rect::new(px, a, 1, b - a + 1), p.ink);
                }
                _ => {}
            }
            if v.block.style != 2 {
                let before = last.unwrap_or(y);
                let (a, b) = (y.min(before), y.max(before));
                c.fill(Rect::new(px, a, 1, b - a + 1), p.ink);
            }
        }
        last = y;
    }
}

fn cells<C: Canvas>(c: &mut C, v: &View<'_>, r: Rect, p: Pens) {
    let r = header(c, v, r, v.title(), p);
    let Some(s) = v.state.filter(|s| !s.cell_mv.is_empty()) else {
        return frame(c, r, p.ink);
    };
    let n = s.cell_mv.len() as i32;
    for (i, mv) in (0..).zip(&s.cell_mv) {
        let (a, b) = (i * r.w / n, (i + 1) * r.w / n);
        let w = (b - a - if r.w / n >= 3 { 1 } else { 0 }).max(1);
        let level = v.cell_bar(*mv, Rect::new(r.x + a, r.y, w, r.h));
        if s.balancing_cells & (1u64 << i.min(63)) != 0 && w > 2 {
            // Hollow while it is being balanced.
            frame(c, level, p.ink);
        } else {
            c.fill(level, p.ink);
        }
    }
    if v.is_delta() {
        c.fill(Rect::new(r.x, r.y + r.h / 2, r.w, 1), p.ink);
    }
}

fn status<C: Canvas>(c: &mut C, v: &View<'_>, r: Rect, p: Pens) {
    let Some(s) = v.state else {
        return tag(c, r, "NO BMS", true, p);
    };
    if s.faults.any() {
        return tag(c, r, "FAULT", true, p);
    }
    let states = [
        ("CHG", s.charge_fet_on),
        ("DSG", s.discharge_fet_on),
        ("BAL", s.balancing),
    ];
    let upright = r.h > r.w;
    let n = states.len() as i32;
    for (i, (name, on)) in (0..).zip(states) {
        let slot = if upright {
            let (a, b) = (i * (r.h + 1) / n, (i + 1) * (r.h + 1) / n - 1);
            Rect::new(r.x, r.y + a, r.w, b - a)
        } else {
            let (a, b) = (i * (r.w + 1) / n, (i + 1) * (r.w + 1) / n - 1);
            Rect::new(r.x + a, r.y, b - a, r.h)
        };
        tag(c, slot, name, on, p);
    }
}

/// A word in a box: solid when on, else just the word. Its first letter
/// if the word doesn't fit.
fn tag<C: Canvas>(c: &mut C, r: Rect, s: &str, on: bool, p: Pens) {
    let ink = if on {
        c.fill(r, p.ink);
        p.ground
    } else {
        p.ink
    };
    let fit = |s: &str| Face::fit(s, r.w - 1, (r.h - 2).max(5), Weight::Regular);
    for s in [s, s.get(..1).unwrap_or_default()] {
        if let Some(f) = fit(s) {
            let (x, y) = (r.x + (r.w - f.width(s)) / 2, r.y + (r.h - f.cap()) / 2);
            f.draw(c, s, x, y, ink);
            return;
        }
    }
}

fn text<C: Canvas>(c: &mut C, v: &View<'_>, r: Rect, p: Pens) {
    let s = v.block.title();
    let h = match v.block.size {
        0 => r.h,
        s => i32::from(s).min(r.h),
    };
    if let Some(f) = Face::fit(s, r.w, h, weight(v)) {
        f.draw(
            c,
            s,
            v.align(&r, f.width(s)),
            r.y + (r.h - f.cap()) / 2,
            p.ink,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Mono;

    #[test]
    fn bitmap_table_matches_the_fonts() {
        let measured = BITMAPS.map(|b| {
            let whole = Bitmap { top: 0, ..b };
            let mut m = Mono::new(128, 64, 0);
            whole.draw(&mut m, "H", 0, 0, Rgb::WHITE);
            let rows = (0..64).filter(|y| (0..20).any(|x| m.lit(x, *y)));
            let (first, count) = (rows.clone().min().unwrap(), rows.count() as i32);
            (first, count)
        });
        assert_eq!(BITMAPS.map(|b| (b.top, b.cap)), measured);
    }
}
