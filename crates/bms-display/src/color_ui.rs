//! The components for color LCDs.
//!
//! Each fits itself to its block: it drops the label, then the unit, before
//! the number gets too small to read.

use crate::canvas::{Canvas, MAX_WIDTH};
use crate::color::Rgb;
use crate::draw::{Arc, SUB, Type, Weight, arc, round_rect};
use crate::geom::Rect;
use crate::history::POINTS;
use crate::layout::Kind;
use crate::view::{Clip, View, position, window_label};

/// Smallest capitals that stay readable.
const SMALL: i32 = 7;
/// Label size in blocks with room.
const LABEL_MAX: i32 = 13;

/// Draws one block; the ground is already filled.
pub fn draw<C: Canvas>(c: &mut C, v: &View<'_>) {
    let mut r = v.rect;
    if v.block.card {
        let gap = 1;
        r = r.inset(gap);
        round_rect(c, r, (r.h.min(r.w) / 6).clamp(2, 10), v.palette.card);
        r = r.inset_xy((r.h / 7).clamp(3, 10), (r.h / 9).clamp(2, 8));
    }
    if r.is_empty() {
        return;
    }
    match v.block.kind {
        Kind::Value => value(c, v, r),
        Kind::Bar => bar(c, v, r),
        Kind::Battery => battery(c, v, r),
        Kind::Gauge => gauge(c, v, r),
        Kind::Graph => graph(c, v, r),
        Kind::Cells => cells(c, v, r),
        Kind::Status => status(c, v, r),
        Kind::Text => text(c, v, r),
    }
}

fn weight(v: &View<'_>) -> Weight {
    if v.block.bold {
        Weight::Bold
    } else {
        Weight::Regular
    }
}

fn label_cap(h: i32) -> i32 {
    (h / 5).clamp(SMALL, LABEL_MAX)
}

/// A number with its unit, as large as fits.
struct Number {
    number: Type,
    unit: Type,
    unit_w: i32,
}

impl Number {
    fn fit(v: &View<'_>, w: i32, h: i32) -> Self {
        let cap = match v.block.size {
            0 => h,
            s => i32::from(s).min(h),
        };
        let template = v.template();
        let unit = v.unit();
        let unit_type = |n: &Type| Type::new((n.cap() * 9 / 20).clamp(SMALL, 40), Weight::Regular);
        let mut number = Type::fit(&template, w, cap, weight(v));
        loop {
            let u = unit_type(&number);
            let unit_w = if unit.is_empty() {
                0
            } else {
                u.width(unit) + u.cap() / 3
            };
            let over = number.width(&template) + unit_w > w;
            if !over || number.cap() <= SMALL {
                // Without its unit before it overflows.
                let unit_w = if over { 0 } else { unit_w };
                return Self {
                    number,
                    unit: u,
                    unit_w,
                };
            }
            number = Type::new(number.cap() - 1, weight(v));
        }
    }

    fn width(&self, s: &str) -> i32 {
        self.number.width(s) + self.unit_w
    }

    /// Draws with the number's top left at `x`, `y`.
    fn draw<C: Canvas>(&self, c: &mut C, v: &View<'_>, s: &str, x: i32, y: i32) {
        let end = self.number.draw(c, s, x, y, v.color());
        if self.unit_w > 0 {
            let (u, y) = (&self.unit, y + self.number.cap() - self.unit.cap());
            u.draw(c, v.unit(), end + u.cap() / 3, y, v.palette.dim);
        }
    }
}

fn value<C: Canvas>(c: &mut C, v: &View<'_>, r: Rect) {
    let mut r = r;
    let title = v.title();
    if !title.is_empty() {
        if r.h >= 24 {
            let cap = label_cap(r.h);
            let (top, rest) = r.split_top(cap);
            let t = Type::fit(title, r.w, cap, Weight::Regular);
            t.draw(
                c,
                title,
                v.align(&top, t.width(title)),
                top.y,
                v.palette.dim,
            );
            r = rest.split_top((r.h / 10).clamp(3, 8)).1;
        } else if r.w >= 5 * r.h {
            // A flat block: the label goes in front.
            let t = Type::fit(title, r.w * 2 / 5, r.h.min(LABEL_MAX), Weight::Regular);
            t.draw(c, title, r.x, r.y + (r.h - t.cap()) / 2, v.palette.dim);
            let used = t.width(title) + t.cap();
            r = r.split_left(used).1;
        }
    }
    // Air above and below, so stacked numbers don't touch.
    let n = Number::fit(v, r.w, r.h - (r.h / 8).clamp(0, 6));
    let s = v.number();
    let x = v.align(&r, n.width(&s));
    n.draw(c, v, &s, x, r.y + (r.h - n.number.cap()) / 2);
}

/// Label on the left, number on the right, above something. Returns what is
/// left below.
fn header<C: Canvas>(c: &mut C, v: &View<'_>, r: Rect, title: &str) -> Rect {
    let number = v.block.value;
    if (title.is_empty() && !number) || r.h < 22 {
        return r;
    }
    let cap = match v.block.size {
        0 => (r.h / 5).clamp(8, 18),
        s => i32::from(s).min(r.h / 2),
    };
    let (top, rest) = r.split_top(cap);
    let mut left = r.w;
    if number {
        let n = Number::fit(v, r.w, cap);
        let s = v.number();
        let w = n.width(&s);
        n.draw(c, v, &s, top.right() - w, top.y + cap - n.number.cap());
        left -= w + cap / 2;
    }
    let small = cap.min(LABEL_MAX);
    if !title.is_empty() && left > small {
        let t = Type::fit(title, left, small, Weight::Regular);
        if t.cap() >= SMALL - 1 {
            t.draw(c, title, top.x, top.y + cap - t.cap(), v.palette.dim);
        }
    }
    rest.split_top((r.h / 12).clamp(3, 8)).1
}

fn bar<C: Canvas>(c: &mut C, v: &View<'_>, r: Rect) {
    let upright = r.h > r.w * 3 / 2;
    let mut r = r;
    if !upright {
        let full = r;
        r = header(c, v, r, v.title());
        if r == full && v.block.value && r.w > 4 * r.h {
            // Too flat for a header: the number goes behind the bar.
            let n = Number::fit(v, r.w / 3, r.h);
            let s = v.number();
            let room = n.width(&v.template()).max(n.width(&s));
            n.draw(
                c,
                v,
                &s,
                r.right() - n.width(&s),
                r.y + (r.h - n.number.cap()) / 2,
            );
            r.w -= room + r.h / 2;
        }
    } else if v.block.value {
        let cap = (r.w / 3).clamp(SMALL, 16);
        let n = Number::fit(v, r.w, cap);
        let s = v.number();
        let y = r.bottom() - n.number.cap();
        n.draw(c, v, &s, r.x + (r.w - n.width(&s)) / 2, y);
        r.h -= cap + 4;
    }
    if r.is_empty() {
        return;
    }
    let (len, thick) = if upright { (r.h, r.w) } else { (r.w, r.h) };
    let part = |from: i32, to: i32| {
        if upright {
            Rect::new(r.x, r.bottom() - to, r.w, to - from)
        } else {
            Rect::new(r.x + from, r.y, to - from, r.h)
        }
    };
    let radius = (thick / 2).min(6);
    let span = v.span(len);
    if v.block.style == 1 {
        let n = (len / (thick * 2 / 3).clamp(4, 14)).clamp(2, 40);
        for i in 0..n {
            let (a, b) = (i * len / n, (i + 1) * len / n - 2);
            let mid = (a + b) / 2;
            let on = span.is_some_and(|(from, to)| mid >= from && mid < to);
            let color = if on { v.color() } else { v.palette.track };
            round_rect(c, part(a, b), radius.min(2), color);
        }
        return;
    }
    round_rect(c, r, radius, v.palette.track);
    if let Some((from, to)) = span
        && to > from
    {
        // Cut from a full-size bar, so a short fill keeps the bar's shape.
        let mut inside = Clip {
            canvas: c,
            to: part(from, to),
        };
        round_rect(&mut inside, r, radius, v.color());
    }
}

/// The lightning bolt, in 1/16 of its size.
const BOLT: [(i32, i32); 6] = [(10, 0), (2, 9), (7, 9), (6, 16), (14, 6), (9, 6)];

/// Fills the bolt into a square of side `s`.
fn bolt<C: Canvas>(c: &mut C, x: i32, y: i32, s: i32, color: Rgb) {
    let mut cov = [0u8; 64];
    let s = s.min(64);
    let Some(cov) = cov.get_mut(..s.max(0) as usize) else {
        return;
    };
    for row in 0..s {
        for (col, a) in cov.iter_mut().enumerate() {
            // Four by four samples a pixel.
            let hits = (0..16)
                .filter(|k| {
                    let px = (col as i32 * 8 + 1 + 2 * (k % 4)) * 2;
                    let py = (row * 8 + 1 + 2 * (k / 4)) * 2;
                    in_bolt(px, py, s)
                })
                .count();
            *a = (hits * 255 / 16) as u8;
        }
        c.row(x, y + row, cov, color);
    }
}

/// Whether a point (16ths of a pixel) is inside a bolt of side `s`.
fn in_bolt(px: i32, py: i32, s: i32) -> bool {
    let mut inside = false;
    let ends = BOLT.iter().cycle().skip(1);
    for (a, b) in BOLT.iter().zip(ends) {
        let ((ax, ay), (bx, by)) = ((a.0 * s, a.1 * s), (b.0 * s, b.1 * s));
        if (ay > py) != (by > py) && px < (bx - ax) * (py - ay) / (by - ay) + ax {
            inside = !inside;
        }
    }
    inside
}

/// Black or white, whichever reads on `ground`.
fn on(ground: Rgb) -> Rgb {
    if ground.luma() > 120 {
        Rgb::hex(0x0B_100D)
    } else {
        Rgb::WHITE
    }
}

fn battery<C: Canvas>(c: &mut C, v: &View<'_>, r: Rect) {
    let mut r = r;
    let title = v.title();
    if !title.is_empty() && r.h >= 32 {
        let cap = label_cap(r.h);
        let t = Type::fit(title, r.w, cap, Weight::Regular);
        t.draw(c, title, v.align(&r, t.width(title)), r.y, v.palette.dim);
        r = r.split_top(cap + 4).1;
    }
    let upright = r.h > r.w;
    // Body and terminal.
    let short = r.w.min(r.h);
    let nub = (short / 10).clamp(2, 8);
    let radius = (short / 7).clamp(2, 10);
    let (body, tip) = if upright {
        let (_, body) = r.split_top(nub + 1);
        (
            body,
            Rect::new(r.x + r.w / 3, r.y, r.w - 2 * (r.w / 3), nub),
        )
    } else {
        let (body, _) = r.split_left(r.w - nub - 1);
        let h = r.h - 2 * (r.h / 3);
        (body, Rect::new(r.right() - nub, r.y + r.h / 3, nub, h))
    };
    round_rect(c, tip, nub / 2, v.palette.track);
    round_rect(c, body, radius, v.palette.track);
    let soc = v.value.map(|s| (s / 1000).clamp(0, 100));
    let level = if upright {
        let h = soc.unwrap_or(0) * body.h / 100;
        Rect::new(body.x, body.bottom() - h, body.w, h)
    } else {
        body.split_left(soc.unwrap_or(0) * body.w / 100).0
    };
    let color = v.color();
    round_rect(
        &mut Clip {
            canvas: c,
            to: level,
        },
        body,
        radius,
        color,
    );

    let inner = body.inset_xy(body.w / 12, body.h / 6);
    let bolt_side = if !v.charging() {
        0
    } else if upright {
        (inner.w * 2 / 3).min(inner.h / 3)
    } else {
        inner.h * 4 / 5
    };
    let empty = if upright {
        Rect::new(body.x, body.y, body.w, body.h - level.h)
    } else {
        body.split_left(level.w).1
    };
    // Twice, in the color that reads on the filled and on the empty part.
    for (to, ink) in [(level, on(color)), (empty, on(v.palette.track))] {
        let mut half = Clip { canvas: c, to };
        let mut room = inner;
        let mut bolt_at = (inner.x + (inner.w - bolt_side) / 2, inner.y);
        if v.block.value {
            let s = v.number();
            let max = match v.block.size {
                0 => inner.h * 3 / 4,
                s => i32::from(s).min(inner.h),
            };
            if upright {
                room = room.split_top(bolt_side).1;
            } else {
                room.w -= bolt_side;
            }
            let t = Type::fit("100", room.w, max, weight(v));
            let w = t.width(&s);
            let x = room.x + (room.w - w) / 2;
            t.draw(&mut half, &s, x, room.y + (room.h - t.cap()) / 2, ink);
            if !upright {
                bolt_at = (x + w + bolt_side / 8, inner.y + (inner.h - bolt_side) / 2);
            }
        } else {
            bolt_at.1 = inner.y + (inner.h - bolt_side) / 2;
        }
        if bolt_side > 0 {
            bolt(&mut half, bolt_at.0, bolt_at.1, bolt_side, ink);
        }
    }
}

fn gauge<C: Canvas>(c: &mut C, v: &View<'_>, r: Rect) {
    let half = v.block.style == 1;
    // The wide gauge ends 45° below the middle: 1.71 radii tall.
    let radius = if half {
        (r.w / 2).min(r.h * 5 / 6)
    } else {
        (r.w / 2).min(r.h * 100 / 171)
    };
    let thickness = (radius / 6).clamp(3, 18);
    let height = if half {
        radius + thickness / 2
    } else {
        radius * 171 / 100
    };
    let cx = v.align(&r, 2 * radius) + radius;
    let cy = r.y + (r.h - height).max(0) / 2 + radius;
    let (start, sweep) = if half { (180, 180) } else { (135, 270) };
    let ring = Arc {
        cx: cx * SUB,
        cy: cy * SUB,
        radius,
        thickness,
        start,
        sweep,
    };
    arc(c, ring, v.palette.track);
    if let Some((from, to)) = v.span(sweep)
        && to > from
    {
        let level = Arc {
            start: start + from,
            sweep: to - from,
            ..ring
        };
        arc(c, level, v.color());
    }
    let inner = radius - thickness;
    let title = v.title();
    let label = (radius / 5).clamp(SMALL, LABEL_MAX);
    let bottom = if half { cy } else { cy + inner * 2 / 3 };
    if v.block.value {
        let mut number = Number::fit(v, inner * 17 / 10, inner * 4 / 5);
        let s = v.number();
        // The unit goes below the number when there is no label to go there.
        let below = title.is_empty() && !half;
        if below {
            number.unit_w = 0;
            number.number = Type::fit(&v.template(), inner * 16 / 10, inner * 4 / 5, weight(v));
        }
        let cap = number.number.cap();
        let y = if half { cy - cap } else { cy - cap / 2 };
        number.draw(c, v, &s, cx - number.width(&s) / 2, y);
        if below {
            let t = Type::new(label + 1, Weight::Regular);
            let y = (y + cap + label / 2).min(bottom);
            t.draw(c, v.unit(), cx - t.width(v.unit()) / 2, y, v.palette.dim);
        }
    }
    if !title.is_empty() {
        let t = Type::fit(title, inner * 3 / 2, label, Weight::Regular);
        let y = if half {
            // Above the number, under the arc.
            cy - inner + thickness / 2 + label / 2
        } else {
            bottom
        };
        if !half || inner > 3 * label + inner * 4 / 5 {
            t.draw(c, title, cx - t.width(title) / 2, y, v.palette.dim);
        }
    }
}

fn graph<C: Canvas>(c: &mut C, v: &View<'_>, r: Rect) {
    let mut title = heapless::String::<24>::new();
    let _ = title.push_str(v.title());
    if v.block.label && r.w >= 100 {
        let _ = title.push(' ');
        let _ = title.push_str(&window_label(v.block.window));
    }
    let plot = header(c, v, r, &title);
    let (lo, hi) = v.graph_range();
    // Rows from the plot's bottom, in 64ths of a pixel.
    let line = 2 * SUB;
    let height = (plot.h * SUB - line).max(0);
    let level =
        |value: i32| plot.bottom() * SUB - line / 2 - position(v.absolute(value), (lo, hi), height);
    let zero = level(0.clamp(lo, hi));
    if v.block.scale {
        for i in 0..3 {
            let y = plot.y + i * (plot.h - 1) / 2;
            c.fill(Rect::new(plot.x, y, plot.w, 1), v.palette.track);
        }
        if lo < 0 && hi > 0 {
            c.fill(Rect::new(plot.x, zero / SUB, plot.w, 1), v.palette.dim);
        }
    }
    let width = (plot.w.max(0) as usize).min(MAX_WIDTH);
    if let Some(h) = v.history
        && width > 1
        && !plot.intersect(&c.clip()).is_empty()
    {
        // The value's height at each pixel column.
        let mut ys = [None::<i32>; MAX_WIDTH];
        let Some(ys) = ys.get_mut(..width) else {
            return;
        };
        for (x, y) in ys.iter_mut().enumerate() {
            // Between which two points, and how far, in 256ths.
            let at = x * (POINTS - 1) * 256 / (width - 1);
            let (i, f) = (at / 256, (at % 256) as i32);
            *y = match (h.get(i), h.get(i + 1)) {
                (Some(a), Some(b)) if f > 0 && i + 1 < POINTS => {
                    let (a, b) = (level(a), level(b));
                    Some(a + (b - a) * f / 256)
                }
                (Some(a), _) => Some(level(a)),
                _ => None,
            };
        }
        match v.block.style {
            2 => bars(c, v, plot, level, zero),
            style => {
                if style == 0 {
                    area(c, v, plot, ys, zero);
                }
                curve(c, v, plot, ys, line / 2);
            }
        }
    }
    if v.block.scale && plot.h >= 3 * SMALL {
        let t = Type::new(SMALL, Weight::Regular);
        let ends = [(hi, plot.y + 3), (lo, plot.bottom() - SMALL - 3)];
        for (value, y) in ends {
            let s = v.number_of(value);
            let w = t.width(&s);
            // On a patch of ground, so the curve doesn't run through it.
            c.fill(Rect::new(plot.x, y - 1, w + 3, SMALL + 2), v.ground());
            t.draw(c, &s, plot.x + 1, y, v.palette.dim);
        }
    }
}

/// The graph's line: every column is covered from its lower to its higher
/// neighbor, so steep stretches stay closed.
fn curve<C: Canvas>(c: &mut C, v: &View<'_>, plot: Rect, ys: &[Option<i32>], half: i32) {
    let color = v.color();
    for y in rows(c, plot) {
        let (top, bottom) = (y * SUB, (y + 1) * SUB);
        let mut cov = [0u8; MAX_WIDTH];
        let mut any = false;
        for (x, a) in cov.iter_mut().enumerate().take(ys.len()) {
            let at = |i: usize| ys.get(i).copied().flatten();
            let Some(mid) = at(x) else { continue };
            let (mut lo, mut hi) = (mid, mid);
            for near in [x.checked_sub(1).and_then(at), at(x + 1)]
                .into_iter()
                .flatten()
            {
                let between = (mid + near) / 2;
                lo = lo.min(between);
                hi = hi.max(between);
            }
            let covered = (hi + half).min(bottom) - (lo - half).max(top);
            if covered > 0 {
                *a = (covered * 255 / SUB).min(255) as u8;
                any = true;
            }
        }
        if any && let Some(cov) = cov.get(..ys.len()) {
            c.row(plot.x, y, cov, color);
        }
    }
}

/// The tint between the line and zero (or the bottom).
fn area<C: Canvas>(c: &mut C, v: &View<'_>, plot: Rect, ys: &[Option<i32>], zero: i32) {
    let color = v.color();
    for y in rows(c, plot) {
        let mid = y * SUB + SUB / 2;
        let mut cov = [0u8; MAX_WIDTH];
        for (a, at) in cov.iter_mut().zip(ys) {
            if let Some(at) = *at
                && (at.min(zero)..=at.max(zero)).contains(&mid)
            {
                // Fades away from the line.
                let depth = (mid - at).abs() / SUB;
                *a = (88 - depth * 60 / plot.h.max(1)).max(24) as u8;
            }
        }
        if let Some(cov) = cov.get(..ys.len()) {
            c.row(plot.x, y, cov, color);
        }
    }
}

/// The graph as columns, each in the color of its own value.
fn bars<C: Canvas>(c: &mut C, v: &View<'_>, plot: Rect, level: impl Fn(i32) -> i32, zero: i32) {
    let Some(h) = v.history else { return };
    let n = (plot.w / 4).clamp(1, POINTS as i32);
    for i in 0..n {
        let (from, to) = (i * POINTS as i32 / n, (i + 1) * POINTS as i32 / n);
        let (mut sum, mut count) = (0i64, 0i64);
        for p in (from..to).filter_map(|p| h.get(p as usize)) {
            sum += i64::from(p);
            count += 1;
        }
        if count == 0 {
            continue;
        }
        let mean = (sum / count) as i32;
        let (y0, y1) = (level(mean).min(zero) / SUB, level(mean).max(zero) / SUB);
        let (x0, x1) = (i * plot.w / n, (i + 1) * plot.w / n);
        let r = Rect::new(plot.x + x0, y0, x1 - x0 - 1, (y1 - y0).max(1));
        c.fill(r, v.color_of(mean));
    }
}

/// The rows of `r` that are being drawn.
fn rows<C: Canvas>(c: &C, r: Rect) -> core::ops::Range<i32> {
    let r = r.intersect(&c.clip());
    r.y..r.bottom()
}

fn cells<C: Canvas>(c: &mut C, v: &View<'_>, r: Rect) {
    let r = header(c, v, r, v.title());
    let Some(s) = v.state.filter(|s| !s.cell_mv.is_empty()) else {
        round_rect(c, r, 3, v.palette.track);
        return;
    };
    let n = s.cell_mv.len() as i32;
    // Without colors by value, the lowest and highest cell stand out.
    let marked = v.block.stops.is_empty() && s.min_cell_mv() != s.max_cell_mv();
    let gap = if r.w / n >= 6 { 2 } else { 1 };
    for (i, mv) in s.cell_mv.iter().enumerate() {
        let (a, b) = (i as i32 * r.w / n, (i as i32 + 1) * r.w / n - gap);
        let slot = Rect::new(r.x + a, r.y, (b - a).max(1), r.h);
        let level = v.cell_bar(*mv, slot);
        let balancing = s.balancing_cells & (1u64 << i.min(63)) != 0;
        let color = if balancing {
            v.palette.accent
        } else if marked && Some(*mv) == s.min_cell_mv() {
            v.palette.warn
        } else if marked && Some(*mv) == s.max_cell_mv() {
            v.palette.good
        } else if v.is_delta() {
            v.color_of(v.cell_offset(*mv).saturating_abs())
        } else {
            v.color_of(i32::from(*mv))
        };
        let radius = (slot.w / 3).min(3);
        round_rect(c, slot, radius, v.palette.track);
        round_rect(
            &mut Clip {
                canvas: c,
                to: level,
            },
            slot,
            radius,
            color,
        );
    }
    if v.is_delta() {
        c.fill(Rect::new(r.x, r.y + r.h / 2, r.w, 1), v.palette.dim);
    }
}

fn status<C: Canvas>(c: &mut C, v: &View<'_>, r: Rect) {
    let p = v.palette;
    let Some(s) = v.state else {
        return pill(c, r, "NO BMS", p.warn, on(p.warn));
    };
    if s.faults.any() {
        return pill(c, r, "FAULT", p.bad, on(p.bad));
    }
    let states = [
        ("CHG", s.charge_fet_on, p.good),
        ("DSG", s.discharge_fet_on, p.good),
        ("BAL", s.balancing, p.accent),
    ];
    let upright = r.h > r.w;
    let n = states.len() as i32;
    for (i, (name, active, color)) in (0..).zip(states) {
        let gap = 3;
        let slot = if upright {
            let (a, b) = (i * (r.h + gap) / n, (i + 1) * (r.h + gap) / n - gap);
            Rect::new(r.x, r.y + a, r.w, b - a)
        } else {
            let (a, b) = (i * (r.w + gap) / n, (i + 1) * (r.w + gap) / n - gap);
            Rect::new(r.x + a, r.y, b - a, r.h)
        };
        let (ground, ink) = if active {
            (color, on(color))
        } else {
            (p.track, p.dim)
        };
        pill(c, slot, name, ground, ink);
    }
}

fn pill<C: Canvas>(c: &mut C, r: Rect, s: &str, ground: Rgb, ink: Rgb) {
    round_rect(c, r, (r.h / 2).min(8), ground);
    let t = Type::fit(s, r.w - 6, (r.h * 3 / 5).min(20), Weight::Bold);
    let (x, y) = (r.x + (r.w - t.width(s)) / 2, r.y + (r.h - t.cap()) / 2);
    t.draw(c, s, x, y, ink);
}

fn text<C: Canvas>(c: &mut C, v: &View<'_>, r: Rect) {
    let s = v.block.title();
    let cap = match v.block.size {
        0 => r.h,
        s => i32::from(s).min(r.h),
    };
    let mut t = Type::fit(s, r.w, cap, weight(v));
    // Room for tails.
    if s.contains(['g', 'j', 'p', 'q', 'y', ',']) && t.cap() + t.tail() > r.h {
        t = Type::fit(s, r.w, r.h * 4 / 5, weight(v));
    }
    let y = r.y + (r.h - t.cap()) / 2;
    t.draw(c, s, v.align(&r, t.width(s)), y, v.palette.ink(v.block.ink));
}
