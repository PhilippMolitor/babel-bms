//! Pixel rectangles.

/// A rectangle in pixels. `w` and `h` of zero or less mean empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub const fn right(&self) -> i32 {
        self.x + self.w
    }

    pub const fn bottom(&self) -> i32 {
        self.y + self.h
    }

    pub const fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    /// The part both share; empty if they don't touch.
    pub fn intersect(&self, o: &Rect) -> Rect {
        let x = self.x.max(o.x);
        let y = self.y.max(o.y);
        Rect {
            x,
            y,
            w: (self.right().min(o.right()) - x).max(0),
            h: (self.bottom().min(o.bottom()) - y).max(0),
        }
    }

    pub fn intersects(&self, o: &Rect) -> bool {
        !self.intersect(o).is_empty()
    }

    /// Shrunk by `d` on every side.
    pub fn inset(&self, d: i32) -> Rect {
        self.inset_xy(d, d)
    }

    /// Shrunk by `dx` left and right, `dy` at top and bottom.
    pub fn inset_xy(&self, dx: i32, dy: i32) -> Rect {
        Rect {
            x: self.x + dx,
            y: self.y + dy,
            w: (self.w - 2 * dx).max(0),
            h: (self.h - 2 * dy).max(0),
        }
    }

    /// Splits off the top `h` pixels: `(top, rest)`.
    pub fn split_top(&self, h: i32) -> (Rect, Rect) {
        let h = h.clamp(0, self.h.max(0));
        (
            Rect { h, ..*self },
            Rect {
                y: self.y + h,
                h: self.h - h,
                ..*self
            },
        )
    }

    /// Splits off the left `w` pixels: `(left, rest)`.
    pub fn split_left(&self, w: i32) -> (Rect, Rect) {
        let w = w.clamp(0, self.w.max(0));
        (
            Rect { w, ..*self },
            Rect {
                x: self.x + w,
                w: self.w - w,
                ..*self
            },
        )
    }
}
