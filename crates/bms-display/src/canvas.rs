//! Where pixels go: a band of a color LCD, or a whole OLED frame.
//!
//! Drawing hands over rows of coverage (0..=255 per pixel), so edges come
//! out smooth on a color LCD and as clean on/off pixels on an OLED.

use crate::color::Rgb;
use crate::geom::Rect;

/// The widest row a panel has.
pub const MAX_WIDTH: usize = 480;

/// A surface to draw on. Pixels outside [`Canvas::clip`] are dropped.
pub trait Canvas {
    fn clip(&self) -> Rect;

    /// Blends `color` over a row starting at `x`, by coverage.
    fn row(&mut self, x: i32, y: i32, coverage: &[u8], color: Rgb);

    /// Fills a rectangle.
    fn fill(&mut self, r: Rect, color: Rgb);
}

/// The part of a coverage row that falls inside `clip`: `(first x, slice)`.
pub(crate) fn clip_row<'a>(clip: &Rect, x: i32, y: i32, cov: &'a [u8]) -> Option<(i32, &'a [u8])> {
    if y < clip.y || y >= clip.bottom() {
        return None;
    }
    let from = x.max(clip.x);
    let to = (x + cov.len() as i32).min(clip.right());
    if from >= to {
        return None;
    }
    Some((from, cov.get((from - x) as usize..(to - x) as usize)?))
}

/// A band of an LCD: some full-color rows of `area`, sent before the next
/// band is drawn into the same buffer. A whole frame wouldn't fit in RAM.
///
/// Pixels are stored big-endian, as the LCDs take them over SPI.
#[derive(Debug)]
pub struct Band<'a> {
    area: Rect,
    buf: &'a mut [u8],
}

impl<'a> Band<'a> {
    /// `None` if `buf` is too small for `area` (two bytes per pixel).
    pub fn new(area: Rect, buf: &'a mut [u8]) -> Option<Self> {
        let len = (area.w.max(0) as usize).checked_mul(area.h.max(0) as usize)? * 2;
        Some(Self {
            area,
            buf: buf.get_mut(..len)?,
        })
    }

    /// The pixels to send, row by row.
    pub fn bytes(&self) -> &[u8] {
        self.buf
    }

    fn pixels(&mut self, x: i32, y: i32, n: usize) -> impl Iterator<Item = &mut [u8; 2]> {
        let at = ((y - self.area.y) * self.area.w + (x - self.area.x)) as usize;
        self.buf
            .as_chunks_mut::<2>()
            .0
            .get_mut(at..at + n)
            .unwrap_or_default()
            .iter_mut()
    }
}

impl Canvas for Band<'_> {
    fn clip(&self) -> Rect {
        self.area
    }

    fn row(&mut self, x: i32, y: i32, coverage: &[u8], color: Rgb) {
        let Some((x, cov)) = clip_row(&self.area, x, y, coverage) else {
            return;
        };
        for (px, &a) in self.pixels(x, y, cov.len()).zip(cov) {
            if a > 0 {
                *px = Rgb(u16::from_be_bytes(*px)).blend(color, a).0.to_be_bytes();
            }
        }
    }

    fn fill(&mut self, r: Rect, color: Rgb) {
        let r = r.intersect(&self.area);
        if r.is_empty() {
            return;
        }
        let c = color.0.to_be_bytes();
        for y in r.y..r.bottom() {
            self.pixels(r.x, y, r.w as usize).for_each(|p| *p = c);
        }
    }
}

/// Bytes a [`Mono`] frame of the largest OLED (128 × 128) takes.
pub const MONO_LEN: usize = 128 * 128 / 8;

/// A whole OLED frame, one bit per pixel in the controllers' own order:
/// pages of eight rows, one byte per column, top pixel in bit 0.
///
/// The frame is stored as the panel sits; `rotation` (quarter turns)
/// turns what is drawn. Controllers can only flip, not turn by 90°.
#[derive(Debug, Clone)]
pub struct Mono {
    /// Panel size, unrotated.
    w: i32,
    h: i32,
    rotation: u8,
    bits: [u8; MONO_LEN],
}

impl Mono {
    /// `w` × `h` as the panel sits, at most 128 × 128.
    pub fn new(w: u16, h: u16, rotation: u8) -> Self {
        Self {
            w: i32::from(w.min(128)),
            h: i32::from(h.min(128)),
            rotation: rotation % 4,
            bits: [0; MONO_LEN],
        }
    }

    pub fn clear(&mut self) {
        self.bits.fill(0);
    }

    /// Pages (rows of bytes) in the frame.
    pub fn pages(&self) -> u8 {
        (self.h as u8).div_ceil(8)
    }

    /// One page's bytes, one per column.
    pub fn page(&self, page: u8) -> &[u8] {
        let w = self.w as usize;
        let at = usize::from(page) * w;
        self.bits.get(at..at + w).unwrap_or_default()
    }

    /// Whether the pixel at `x`, `y` (as drawn) is lit.
    pub fn lit(&self, x: i32, y: i32) -> bool {
        self.at(x, y)
            .and_then(|(i, bit)| self.bits.get(i).map(|b| b & bit != 0))
            .unwrap_or(false)
    }

    /// Byte and bit of a pixel in drawing coordinates.
    fn at(&self, x: i32, y: i32) -> Option<(usize, u8)> {
        let c = self.clip();
        if x < 0 || y < 0 || x >= c.w || y >= c.h {
            return None;
        }
        let (px, py) = match self.rotation {
            0 => (x, y),
            1 => (self.w - 1 - y, x),
            2 => (self.w - 1 - x, self.h - 1 - y),
            _ => (y, self.h - 1 - x),
        };
        Some(((py / 8 * self.w + px) as usize, 1 << (py % 8)))
    }

    fn set(&mut self, x: i32, y: i32, on: bool) {
        if let Some((i, bit)) = self.at(x, y)
            && let Some(b) = self.bits.get_mut(i)
        {
            if on { *b |= bit } else { *b &= !bit }
        }
    }
}

impl Canvas for Mono {
    fn clip(&self) -> Rect {
        if self.rotation % 2 == 1 {
            Rect::new(0, 0, self.h, self.w)
        } else {
            Rect::new(0, 0, self.w, self.h)
        }
    }

    fn row(&mut self, x: i32, y: i32, coverage: &[u8], color: Rgb) {
        let on = color.luma() >= 128;
        for (i, &a) in coverage.iter().enumerate() {
            if a >= 128 {
                self.set(x + i as i32, y, on);
            }
        }
    }

    fn fill(&mut self, r: Rect, color: Rgb) {
        let r = r.intersect(&self.clip());
        let on = color.luma() >= 128;
        for y in r.y..r.bottom() {
            for x in r.x..r.right() {
                self.set(x, y, on);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn band_clips_rows_and_fills() {
        let mut buf = [0u8; 4 * 2 * 2];
        let mut b = Band::new(Rect::new(10, 5, 4, 2), &mut buf).unwrap();
        b.fill(Rect::new(0, 0, 100, 6), Rgb::WHITE);
        b.row(8, 6, &[255; 3], Rgb::WHITE);
        b.row(13, 6, &[255; 90], Rgb::WHITE);
        b.row(0, 7, &[255; 90], Rgb::WHITE);
        b.row(0, 4, &[255; 90], Rgb::WHITE);
        let lit: heapless::Vec<bool, 8> = b.bytes().chunks(2).map(|p| p[0] != 0).collect();
        assert_eq!(lit, [true, true, true, true, true, false, false, true]);
    }

    #[test]
    fn band_needs_room() {
        assert!(Band::new(Rect::new(0, 0, 10, 10), &mut [0; 199]).is_none());
        assert!(Band::new(Rect::new(0, 0, 10, 10), &mut [0; 200]).is_some());
    }

    #[test]
    fn mono_rotations_keep_corners_apart() {
        for rot in 0..4 {
            let mut m = Mono::new(128, 32, rot);
            let c = m.clip();
            assert_eq!((c.w, c.h), if rot % 2 == 0 { (128, 32) } else { (32, 128) });
            for (x, y) in [(0, 0), (c.w - 1, 0), (0, c.h - 1), (c.w - 1, c.h - 1)] {
                m.clear();
                m.row(x, y, &[255], Rgb::WHITE);
                assert!(m.lit(x, y));
                let n: u32 = (0..m.pages())
                    .flat_map(|p| m.page(p))
                    .map(|b| b.count_ones())
                    .sum();
                assert_eq!(n, 1, "rotation {rot}");
            }
            m.row(-5, -5, &[255; 3], Rgb::WHITE);
        }
        // Turned by 180°, the drawing's top left is the panel's bottom right.
        let mut m = Mono::new(128, 32, 2);
        m.row(0, 0, &[255], Rgb::WHITE);
        assert_eq!(m.page(3)[127], 0x80);
    }
}
