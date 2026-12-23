//! Shapes and text on a [`Canvas`], in whole numbers throughout: the
//! ESP32-C3 has no floating point unit.
//!
//! Distances are in 64ths of a pixel (`SUB`). A shape's edge covers a pixel
//! by its distance to the pixel's middle, which makes it smooth.

use heapless::Vec;

use crate::canvas::{Canvas, MAX_WIDTH};
use crate::color::Rgb;
use crate::font::{self, Pen};
use crate::geom::Rect;

/// Parts of a pixel.
pub const SUB: i32 = 64;

/// Sines of 0 to 90 degrees, times 1024.
#[rustfmt::skip]
const SINES: [i32; 91] = [
    0, 18, 36, 54, 71, 89, 107, 125, 143, 160, 178, 195, 213, 230, 248, 265, 282, 299, 316, 333,
    350, 367, 384, 400, 416, 433, 449, 465, 481, 496, 512, 527, 543, 558, 573, 587, 602, 616, 630,
    644, 658, 672, 685, 698, 711, 724, 737, 749, 761, 773, 784, 796, 807, 818, 828, 839, 849, 859,
    868, 878, 887, 896, 904, 912, 920, 928, 935, 943, 949, 956, 962, 968, 974, 979, 984, 989, 994,
    998, 1002, 1005, 1008, 1011, 1014, 1016, 1018, 1020, 1022, 1023, 1023, 1024, 1024,
];

/// Sine of `deg` degrees, times 1024.
fn sin(deg: i32) -> i32 {
    let d = deg.rem_euclid(360);
    let at = |d: i32| SINES.get(d as usize).copied().unwrap_or(0);
    match d {
        0..=90 => at(d),
        91..=180 => at(180 - d),
        181..=270 => -at(d - 180),
        _ => -at(360 - d),
    }
}

fn cos(deg: i32) -> i32 {
    sin(deg + 90)
}

fn hypot(dx: i32, dy: i32) -> i32 {
    dx.unsigned_abs()
        .saturating_mul(dx.unsigned_abs())
        .saturating_add(dy.unsigned_abs().saturating_mul(dy.unsigned_abs()))
        .isqrt() as i32
}

/// Coverage of a pixel whose middle lies `d` inside an edge (negative:
/// outside).
fn edge(d: i32) -> u8 {
    ((d + SUB / 2) * 255 / SUB).clamp(0, 255) as u8
}

/// A piece of a pen stroke, in 64ths of a pixel.
#[derive(Debug, Clone, Copy)]
struct Seg {
    x0: i32,
    y0: i32,
    dx: i32,
    dy: i32,
    len: i32,
}

impl Seg {
    fn new((x0, y0): (i32, i32), (x1, y1): (i32, i32)) -> Self {
        let (dx, dy) = (x1 - x0, y1 - y0);
        Self {
            x0,
            y0,
            dx,
            dy,
            len: hypot(dx, dy),
        }
    }

    /// Distance from a point to the segment.
    fn distance(&self, x: i32, y: i32) -> i32 {
        let (px, py) = (x - self.x0, y - self.y0);
        let along = px * self.dx + py * self.dy;
        if self.len == 0 || along <= 0 {
            return hypot(px, py);
        }
        if along >= self.len * self.len {
            return hypot(px - self.dx, py - self.dy);
        }
        (px * self.dy - py * self.dx).abs() / self.len
    }
}

/// The widest glyph drawn, in pixels.
const MAX_GLYPH: usize = 256;
/// Tallest capitals drawn, in pixels; keeps the products above in range.
const MAX_CAP: i32 = 200;

/// Draws segments as one round-ended stroke of half width `r`, so overlaps
/// don't darken. The strokes' points are relative to pixel `(ox, oy)`.
fn stroke<C: Canvas>(c: &mut C, ox: i32, oy: i32, segs: &[Seg], r: i32, color: Rgb) {
    let reach = r + SUB / 2;
    let (mut x0, mut x1, mut y0, mut y1) = (i32::MAX, i32::MIN, i32::MAX, i32::MIN);
    for s in segs {
        x0 = x0.min(s.x0.min(s.x0 + s.dx));
        x1 = x1.max(s.x0.max(s.x0 + s.dx));
        y0 = y0.min(s.y0.min(s.y0 + s.dy));
        y1 = y1.max(s.y0.max(s.y0 + s.dy));
    }
    if x0 > x1 {
        return;
    }
    let left = (x0 - reach).div_euclid(SUB);
    let width = (((x1 + reach).div_euclid(SUB) + 1 - left).max(0) as usize).min(MAX_GLYPH);
    let clip = c.clip();
    let top = (y0 - reach).div_euclid(SUB).max(clip.y - oy);
    let bottom = ((y1 + reach).div_euclid(SUB) + 1).min(clip.bottom() - oy);
    if ox + left >= clip.right() || ox + left + width as i32 <= clip.x {
        return;
    }
    let mut cov = [0u8; MAX_GLYPH];
    let Some(cov) = cov.get_mut(..width) else {
        return;
    };
    for y in top..bottom {
        let py = y * SUB + SUB / 2;
        cov.fill(0);
        let mut any = false;
        for s in segs {
            let (sy0, sy1) = (s.y0.min(s.y0 + s.dy), s.y0.max(s.y0 + s.dy));
            if py < sy0 - reach || py > sy1 + reach {
                continue;
            }
            // The stretch of the segment near this row, so long diagonals
            // don't test every pixel of their bounding box.
            let (mut a, mut b) = (s.x0, s.x0 + s.dx);
            if s.dy.abs() > SUB {
                let at = |y: i32| s.x0 + (y - s.y0) * s.dx / s.dy;
                let (p, q) = (at((py - reach).max(sy0)), at((py + reach).min(sy1)));
                (a, b) = (p, q);
            }
            let from = (a.min(b) - reach).div_euclid(SUB) - left;
            let to = (a.max(b) + reach).div_euclid(SUB) + 1 - left;
            let from = from.max(0);
            for (i, v) in cov
                .iter_mut()
                .enumerate()
                .take(to.max(0) as usize)
                .skip(from as usize)
            {
                let px = (left + i as i32) * SUB + SUB / 2;
                *v = (*v).max(edge(r - s.distance(px, py)));
                any = true;
            }
        }
        if any {
            c.row(ox + left, oy + y, cov, color);
        }
    }
}

/// How thick the stroke font's pen is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weight {
    Regular,
    Bold,
}

/// A size and weight of the stroke font.
#[derive(Debug, Clone, Copy)]
pub struct Type {
    /// Height of the capitals in pixels, stroke included.
    cap: i32,
    /// Stroke width in 64ths of a pixel.
    pen: i32,
}

impl Type {
    pub fn new(cap: i32, weight: Weight) -> Self {
        let cap = cap.clamp(4, MAX_CAP);
        let share = match weight {
            Weight::Regular => 8,
            Weight::Bold => 6,
        };
        Self {
            cap,
            pen: (cap * SUB / share).max(SUB + SUB / 8),
        }
    }

    /// With a pen of whole pixels, for screens without shades.
    pub fn whole(self) -> Self {
        Self {
            pen: ((self.pen + SUB / 2) / SUB).max(1) * SUB,
            ..self
        }
    }

    pub const fn cap(&self) -> i32 {
        self.cap
    }

    /// Pixels a tail reaches below the baseline.
    pub const fn tail(&self) -> i32 {
        (self.cap * (font::TAIL - font::CAP) + font::CAP - 1) / font::CAP
    }

    /// Font units to 64ths of a pixel.
    fn scale(&self, units: i32) -> i32 {
        units * (self.cap * SUB - self.pen) / font::CAP
    }

    /// Space between letters.
    fn gap(&self) -> i32 {
        (self.cap * SUB / 9).max(SUB)
    }

    /// Width of `s` in 64ths of a pixel.
    fn width_sub(&self, s: &str) -> i32 {
        let sum: i32 = s
            .chars()
            .map(|c| self.scale(i32::from(font::glyph(c).width)) + self.pen + self.gap())
            .sum();
        (sum - self.gap()).max(0)
    }

    /// Width of `s` in pixels.
    pub fn width(&self, s: &str) -> i32 {
        (self.width_sub(s) + SUB - 1) / SUB
    }

    /// The largest size up to `cap` at which `s` fits `width` pixels.
    pub fn fit(s: &str, width: i32, cap: i32, weight: Weight) -> Self {
        let cap = cap.clamp(4, MAX_CAP);
        let at = Self::new(cap, weight);
        let w = at.width(s).max(1);
        if w <= width {
            return at;
        }
        // Width grows about in line with size; step down the rest.
        let mut cap = (cap * width / w + 1).clamp(4, cap);
        while cap > 4 && Self::new(cap, weight).width(s) > width {
            cap -= 1;
        }
        Self::new(cap, weight)
    }

    /// Draws `s` with its top left (of the capitals) at `x`, `y`; returns
    /// the pixel after its right edge.
    pub fn draw<C: Canvas>(&self, c: &mut C, s: &str, x: i32, y: i32, color: Rgb) -> i32 {
        let clip = c.clip();
        let mut at = 0;
        for ch in s.chars() {
            let glyph = font::glyph(ch);
            let advance = self.scale(i32::from(glyph.width)) + self.pen + self.gap();
            let (left, right) = (x + at / SUB, x + (at + advance) / SUB + 1);
            if right >= clip.x && left < clip.right() {
                let mut segs: Vec<Seg, 64> = Vec::new();
                self.trace(glyph.path, at % SUB, &mut segs);
                stroke(c, left, y, &segs, self.pen / 2, color);
            }
            at += advance;
        }
        x + (at - self.gap() + SUB - 1) / SUB
    }

    /// Turns a pen path into segments. `dx` shifts it by part of a pixel.
    fn trace(&self, path: &[Pen], dx: i32, out: &mut Vec<Seg, 64>) {
        let at = |x: i8, y: i8| {
            (
                self.scale(i32::from(x)) + self.pen / 2 + dx,
                self.scale(i32::from(y)) + self.pen / 2,
            )
        };
        // Degrees per piece of a curve: finer when large.
        let step = match self.cap {
            ..=12 => 45,
            13..=30 => 30,
            _ => 15,
        };
        let mut pen = (0, 0);
        for p in path {
            match *p {
                Pen::M(x, y) => pen = at(x, y),
                Pen::L(x, y) => {
                    let to = at(x, y);
                    let _ = out.push(Seg::new(pen, to));
                    pen = to;
                }
                Pen::H(x, y) | Pen::V(x, y) => {
                    let to = at(x, y);
                    let (w, h) = (to.0 - pen.0, to.1 - pen.1);
                    let flat = matches!(p, Pen::H(..));
                    let from = pen;
                    for a in (step..=90).step_by(step as usize) {
                        let (lead, lag) = (sin(a), 1024 - cos(a));
                        let (sx, sy) = if flat { (lead, lag) } else { (lag, lead) };
                        let next = (from.0 + w * sx / 1024, from.1 + h * sy / 1024);
                        let _ = out.push(Seg::new(pen, next));
                        pen = next;
                    }
                }
            }
        }
    }
}

/// Fills a rectangle with corners rounded by `radius` pixels.
pub fn round_rect<C: Canvas>(c: &mut C, r: Rect, radius: i32, color: Rgb) {
    if r.is_empty() {
        return;
    }
    let radius = radius.clamp(0, (r.w.min(r.h) / 2).min(64));
    let clip = c.clip();
    c.fill(
        Rect {
            y: r.y + radius,
            h: r.h - 2 * radius,
            ..r
        },
        color,
    );
    let mut cov = [0u8; 64];
    for i in 0..radius {
        let rows = [r.y + i, r.bottom() - 1 - i];
        if rows.iter().all(|y| *y < clip.y || *y >= clip.bottom()) {
            continue;
        }
        let dy = (radius - i) * SUB - SUB / 2;
        let Some(cov) = cov.get_mut(..radius as usize) else {
            return;
        };
        for (j, v) in cov.iter_mut().enumerate() {
            let dx = (radius - j as i32) * SUB - SUB / 2;
            *v = edge(radius * SUB - hypot(dx, dy));
        }
        for y in rows {
            c.row(r.x, y, cov, color);
        }
        cov.reverse();
        for y in rows {
            c.row(r.right() - radius, y, cov, color);
            c.fill(Rect::new(r.x + radius, y, r.w - 2 * radius, 1), color);
        }
    }
}

/// An arc around `(cx, cy)` (64ths of a pixel) with round ends. Angles are
/// in degrees, clockwise from three o'clock.
#[derive(Debug, Clone, Copy)]
pub struct Arc {
    pub cx: i32,
    pub cy: i32,
    /// Outer radius in pixels.
    pub radius: i32,
    pub thickness: i32,
    pub start: i32,
    /// 0..=360.
    pub sweep: i32,
}

pub fn arc<C: Canvas>(c: &mut C, a: Arc, color: Rgb) {
    let half = a.thickness * SUB / 2;
    let mid = a.radius * SUB - half;
    if mid <= 0 || a.sweep < 0 {
        return;
    }
    let full = a.sweep >= 360;
    let (sx, sy) = (cos(a.start), sin(a.start));
    let (ex, ey) = (cos(a.sweep), sin(a.sweep));
    // Middles of the round ends.
    let end = a.start + a.sweep;
    let caps = [
        (mid * sx / 1024, mid * sy / 1024),
        (mid * cos(end) / 1024, mid * sin(end) / 1024),
    ];
    let reach = a.radius * SUB + SUB;
    let clip = c.clip();
    let x0 = (a.cx - reach).div_euclid(SUB).max(clip.x);
    let x1 = ((a.cx + reach).div_euclid(SUB) + 1).min(clip.right());
    let y0 = (a.cy - reach).div_euclid(SUB).max(clip.y);
    let y1 = ((a.cy + reach).div_euclid(SUB) + 1).min(clip.bottom());
    let mut cov = [0u8; MAX_WIDTH];
    let Some(cov) = cov.get_mut(..(x1 - x0).max(0) as usize) else {
        return;
    };
    let (near, far) = ((mid - half - SUB).max(0), mid + half + SUB);
    for y in y0..y1 {
        let dy = y * SUB + SUB / 2 - a.cy;
        for (i, v) in cov.iter_mut().enumerate() {
            let dx = (x0 + i as i32) * SUB + SUB / 2 - a.cx;
            let d2 = dx * dx + dy * dy;
            *v = 0;
            if d2 < near * near || d2 > far * far {
                continue;
            }
            // Turned so the arc starts along the x axis.
            let (u, w) = ((dx * sx + dy * sy) >> 10, (dy * sx - dx * sy) >> 10);
            let past_end = (ex * w - ey * u) > 0;
            let inside = full
                || if a.sweep <= 180 {
                    w >= 0 && !past_end
                } else {
                    w >= 0 || !past_end
                };
            let d = if inside {
                (hypot(dx, dy) - mid).abs()
            } else {
                caps.iter()
                    .map(|(px, py)| hypot(dx - px, dy - py))
                    .min()
                    .unwrap_or(i32::MAX / 2)
            };
            *v = edge(half - d);
        }
        c.row(x0, y, cov, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Mono;

    /// The box around the lit pixels.
    fn extent(m: &Mono) -> Rect {
        let c = m.clip();
        let (mut x0, mut y0, mut x1, mut y1) = (c.w, c.h, 0, 0);
        for y in 0..c.h {
            for x in 0..c.w {
                if m.lit(x, y) {
                    (x0, y0) = (x0.min(x), y0.min(y));
                    (x1, y1) = (x1.max(x + 1), y1.max(y + 1));
                }
            }
        }
        Rect::new(x0, y0, x1 - x0, y1 - y0)
    }

    #[test]
    fn capitals_are_as_tall_as_asked() {
        for cap in [8, 11, 16, 25, 40, 90] {
            for s in ["0", "H", "8", "5", "E"] {
                let mut m = Mono::new(128, 128, 0);
                let t = Type::new(cap, Weight::Bold).whole();
                t.draw(&mut m, s, 2, 3, Rgb::WHITE);
                let e = extent(&m);
                assert!(
                    (e.y - 3).abs() <= 1 && (e.h - cap).abs() <= 1,
                    "{s} at {cap}: {e:?}"
                );
                assert!((e.w - t.width(s)).abs() <= 1, "{s} at {cap}: {e:?}");
            }
        }
    }

    #[test]
    fn digits_are_equally_wide() {
        let t = Type::new(30, Weight::Bold);
        for d in '0'..='9' {
            let mut s = heapless::String::<4>::new();
            s.push(d).unwrap();
            assert_eq!(t.width(&s), t.width("0"));
        }
    }

    #[test]
    fn fit_stays_inside() {
        for w in [10, 30, 64, 200, 480] {
            let t = Type::fit("-188.8", w, 60, Weight::Bold);
            assert!(t.width("-188.8") <= w || t.cap() == 4);
        }
        assert_eq!(Type::fit("8", 480, 60, Weight::Bold).cap(), 60);
    }

    #[test]
    fn sine_quadrants() {
        assert_eq!([0, 90, 180, 270, 360].map(sin), [0, 1024, 0, -1024, 0]);
        assert_eq!([0, 90, 180, 270, -90].map(cos), [1024, 0, -1024, 0, 0]);
    }

    #[test]
    fn arcs_cover_their_sweep() {
        let lit = |sweep| {
            let mut m = Mono::new(128, 128, 0);
            let a = Arc {
                cx: 64 * SUB,
                cy: 64 * SUB,
                radius: 50,
                thickness: 8,
                start: 0,
                sweep,
            };
            arc(&mut m, a, Rgb::WHITE);
            // Three, six, nine and twelve o'clock.
            [(110, 66), (66, 110), (18, 62), (62, 18)].map(|(x, y)| m.lit(x, y))
        };
        assert_eq!(lit(120), [true, true, false, false]);
        assert_eq!(lit(200), [true, true, true, false]);
        assert_eq!(lit(300), [true, true, true, true]);
        assert_eq!(lit(360), [true, true, true, true]);
    }

    #[test]
    fn drawing_far_outside_is_harmless() {
        let mut m = Mono::new(64, 32, 0);
        Type::new(9999, Weight::Bold).draw(&mut m, "WWWWWWWW", -500, -80, Rgb::WHITE);
        round_rect(&mut m, Rect::new(-50, -50, 400, 300), 500, Rgb::WHITE);
        round_rect(&mut m, Rect::new(5, 5, 0, 10), 3, Rgb::WHITE);
    }
}
