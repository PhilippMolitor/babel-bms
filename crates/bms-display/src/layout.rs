//! What is on the screen: blocks on a grid, each with its settings.
//!
//! The grid's cells are [`CELL`] pixels, on every panel. That is fine enough
//! for a 64 × 32 OLED and divides the common panel sizes well. Where a
//! panel's side isn't a multiple of it (135 px), blocks in the last column
//! or row reach to the edge.

use heapless::{String, Vec};
use onboard_web::crc32::Crc32;

use crate::color::{Ink, Rgb, Theme};
use crate::geom::Rect;
use crate::metric::Metric;

/// Side of a grid cell in pixels.
pub const CELL: i32 = 4;
/// Most blocks on a screen.
pub const MAX_BLOCKS: usize = 20;
/// Longest label, in bytes.
pub const MAX_TEXT: usize = 16;
/// Most color steps of a block.
pub const MAX_STOPS: usize = 4;

/// The grid of a screen this many pixels large.
pub const fn grid(w: u16, h: u16) -> (u8, u8) {
    (cells(w), cells(h))
}

const fn cells(px: u16) -> u8 {
    let n = px / CELL as u16;
    if n > 255 { 255 } else { n as u8 }
}

/// What a block draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Kind {
    /// A number with label and unit.
    #[default]
    Value,
    Bar,
    /// A battery that fills up, with a bolt while charging.
    Battery,
    /// A round gauge.
    Gauge,
    /// A value over time.
    Graph,
    /// One bar per cell.
    Cells,
    /// Charge and discharge switches, balancing, faults.
    Status,
    /// Fixed text.
    Text,
}

impl Kind {
    pub const ALL: [Self; 8] = [
        Self::Value,
        Self::Bar,
        Self::Battery,
        Self::Gauge,
        Self::Graph,
        Self::Cells,
        Self::Status,
        Self::Text,
    ];

    /// Its name in the setup protocol.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Value => "value",
            Self::Bar => "bar",
            Self::Battery => "battery",
            Self::Gauge => "gauge",
            Self::Graph => "graph",
            Self::Cells => "cells",
            Self::Status => "status",
            Self::Text => "text",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// Whether it shows a metric of choice.
    pub const fn has_metric(self) -> bool {
        matches!(self, Self::Value | Self::Bar | Self::Gauge | Self::Graph)
    }

    /// Whether it has a scale from a lowest to a highest value.
    pub const fn has_range(self) -> bool {
        matches!(self, Self::Bar | Self::Gauge | Self::Graph | Self::Cells)
    }

    /// The names of its looks; [`Block::style`] picks one.
    pub const fn styles(self) -> &'static [&'static str] {
        match self {
            Self::Bar => &["solid", "steps"],
            Self::Gauge => &["wide", "half"],
            Self::Graph => &["area", "line", "bars"],
            // Voltages from the bottom, or distances from the average cell,
            // up and down from the middle.
            Self::Cells => &["level", "delta"],
            _ => &["plain"],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

impl Align {
    pub const ALL: [Self; 3] = [Self::Left, Self::Center, Self::Right];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Center => "center",
            Self::Right => "right",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.as_str() == s)
    }
}

/// From this value on, the block turns this color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Stop {
    /// In the metric's own thousandths (seconds for times).
    pub from: i32,
    pub ink: Ink,
}

/// One block and everything that can be set about it. Settings a kind has
/// no use for are kept but ignored.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Block {
    pub kind: Kind,
    pub metric: Metric,
    /// Position and size in grid cells.
    pub x: u8,
    pub y: u8,
    pub w: u8,
    pub h: u8,
    /// One of [`Kind::styles`].
    pub style: u8,
    pub align: Align,
    /// Height of the number (or text) in pixels; 0 fits it to the block.
    pub size: u8,
    /// Digits after the point; `None` for the metric's own.
    pub decimals: Option<u8>,
    /// Shows the label (the block's `text`, or the metric's name).
    pub label: bool,
    /// Shows the unit.
    pub unit: bool,
    /// Shows the number in a bar, battery, gauge or graph.
    pub value: bool,
    /// Drops the sign.
    pub absolute: bool,
    /// Sits on a card (a frame on an OLED).
    pub card: bool,
    /// Grid lines and scale of a graph.
    pub scale: bool,
    /// Bold numbers.
    pub bold: bool,
    /// Averages the value over about this many tenths of a second.
    pub smooth: u8,
    /// Shows a new value at most this often, in tenths of a second.
    pub every: u8,
    /// Lowest and highest value of the scale; `None` for the metric's own
    /// (a graph then follows its values).
    pub range: Option<(i32, i32)>,
    /// How far back a graph reaches, in seconds.
    pub window: u32,
    /// Its color below the first stop.
    pub ink: Ink,
    /// Colors by value, lowest first.
    pub stops: Vec<Stop, MAX_STOPS>,
    /// Blends from stop to stop instead of switching.
    pub blend: bool,
    /// The label, or the text of a text block; empty for the metric's name.
    pub text: String<MAX_TEXT>,
}

impl Default for Block {
    fn default() -> Self {
        Self {
            kind: Kind::Value,
            metric: Metric::Soc,
            x: 0,
            y: 0,
            w: 8,
            h: 4,
            style: 0,
            align: Align::Left,
            size: 0,
            decimals: None,
            label: true,
            unit: true,
            value: true,
            absolute: false,
            card: false,
            scale: true,
            bold: true,
            smooth: 0,
            every: 5,
            range: None,
            window: 600,
            ink: Ink::Text,
            stops: Vec::new(),
            blend: false,
            text: String::new(),
        }
    }
}

/// Whether `s` can be a label.
pub fn valid_text(s: &str) -> bool {
    s.len() <= MAX_TEXT && !s.chars().any(char::is_control)
}

impl Block {
    pub const MIN_WINDOW: u32 = 10;
    pub const MAX_WINDOW: u32 = 24 * 3600;

    /// Bytes a block takes in flash.
    const LEN: usize = 74;

    /// Where the block sits on a screen of `w` × `h` pixels.
    pub fn rect(&self, w: u16, h: u16) -> Rect {
        let (cols, rows) = grid(w, h);
        // The last column and row take what the grid leaves over.
        let edge = |at: u8, n: u8, px: u16| {
            if at >= n {
                i32::from(px)
            } else {
                i32::from(at) * CELL
            }
        };
        let x = i32::from(self.x) * CELL;
        let y = i32::from(self.y) * CELL;
        Rect::new(
            x,
            y,
            edge(self.x.saturating_add(self.w), cols, w) - x,
            edge(self.y.saturating_add(self.h), rows, h) - y,
        )
    }

    /// Whether every setting is in its limits, on a grid of this size.
    pub fn is_valid(&self, (cols, rows): (u8, u8)) -> bool {
        self.w > 0
            && self.h > 0
            && self.x.checked_add(self.w).is_some_and(|r| r <= cols)
            && self.y.checked_add(self.h).is_some_and(|b| b <= rows)
            && usize::from(self.style) < self.kind.styles().len()
            && self.decimals.is_none_or(|d| d <= 3)
            && self.every > 0
            && self.range.is_none_or(|(lo, hi)| lo < hi)
            && (Self::MIN_WINDOW..=Self::MAX_WINDOW).contains(&self.window)
            && self.stops.is_sorted_by(|a, b| a.from < b.from)
            && valid_text(&self.text)
    }

    /// The label to show.
    pub fn title(&self) -> &str {
        if !self.text.is_empty() {
            return &self.text;
        }
        match self.kind {
            Kind::Cells => "Cells",
            Kind::Status | Kind::Battery | Kind::Text => "",
            _ => self.metric.label(),
        }
    }

    fn write(&self, w: &mut Writer<'_>) {
        let flags = [
            self.label,
            self.unit,
            self.value,
            self.absolute,
            self.card,
            self.scale,
            self.bold,
            self.blend,
        ];
        let bits = flags
            .iter()
            .enumerate()
            .fold(0u8, |a, (i, f)| a | (u8::from(*f) << i));
        let (lo, hi) = self.range.unwrap_or((0, 0));
        w.put(&[
            index(&Kind::ALL, &self.kind),
            index(&Metric::ALL, &self.metric),
            self.x,
            self.y,
            self.w,
            self.h,
            self.style,
            index(&Align::ALL, &self.align),
            self.size,
            self.decimals.unwrap_or(0xFF),
            bits,
            self.smooth,
            self.every,
            self.stops.len() as u8,
            self.text.len() as u8,
        ]);
        w.put(&lo.to_le_bytes());
        w.put(&hi.to_le_bytes());
        w.put(&self.window.to_le_bytes());
        w.put(&self.ink.to_bytes());
        for i in 0..MAX_STOPS {
            let s = self.stops.get(i).copied().unwrap_or(Stop {
                from: 0,
                ink: Ink::Text,
            });
            w.put(&s.from.to_le_bytes());
            w.put(&s.ink.to_bytes());
        }
        let mut text = [0u8; MAX_TEXT];
        for (d, s) in text.iter_mut().zip(self.text.bytes()) {
            *d = s;
        }
        w.put(&text);
    }

    fn read(r: &mut Reader<'_>) -> Option<Self> {
        let [
            kind,
            metric,
            x,
            y,
            w,
            h,
            style,
            align,
            size,
            decimals,
            bits,
            smooth,
            every,
            stops,
            text,
        ] = r.take()?;
        let flag = |i: u8| bits & (1 << i) != 0;
        let (lo, hi) = (i32::from_le_bytes(r.take()?), i32::from_le_bytes(r.take()?));
        let window = u32::from_le_bytes(r.take()?);
        let ink = Ink::from_bytes(r.take()?)?;
        let mut all = Vec::<Stop, MAX_STOPS>::new();
        for _ in 0..MAX_STOPS {
            let stop = Stop {
                from: i32::from_le_bytes(r.take()?),
                ink: Ink::from_bytes(r.take()?)?,
            };
            all.push(stop).ok()?;
        }
        all.truncate(usize::from(stops));
        let raw: [u8; MAX_TEXT] = r.take()?;
        let label = core::str::from_utf8(raw.get(..usize::from(text))?).ok()?;
        Some(Self {
            kind: *Kind::ALL.get(usize::from(kind))?,
            metric: *Metric::ALL.get(usize::from(metric))?,
            x,
            y,
            w,
            h,
            style,
            align: *Align::ALL.get(usize::from(align))?,
            size,
            decimals: (decimals != 0xFF).then_some(decimals),
            label: flag(0),
            unit: flag(1),
            value: flag(2),
            absolute: flag(3),
            card: flag(4),
            scale: flag(5),
            bold: flag(6),
            blend: flag(7),
            smooth,
            every,
            range: (lo < hi).then_some((lo, hi)),
            window,
            ink,
            stops: all,
            text: label.try_into().ok()?,
        })
    }
}

fn index<T: PartialEq>(all: &[T], v: &T) -> u8 {
    all.iter().position(|a| a == v).unwrap_or(0) as u8
}

/// A screen's blocks (later ones on top) and its theme.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Layout {
    pub theme: Theme,
    pub blocks: Vec<Block, MAX_BLOCKS>,
}

const MAGIC: [u8; 4] = *b"BBLY";
/// Bumped when the bytes change meaning; an unknown version reads as
/// nothing saved.
const VERSION: u8 = 1;
/// Magic, version, block count, screen size, theme (3 + 3 + 2 bytes).
const HEAD: usize = 4 + 1 + 1 + 4 + 8;

impl Layout {
    /// Bytes in flash (a multiple of 4: flash writes whole words).
    pub const LEN: usize = (HEAD + MAX_BLOCKS * Block::LEN + 4).next_multiple_of(4);

    /// The layout for flash, with the size of the screen it was made for.
    pub fn to_bytes(&self, (w, h): (u16, u16)) -> [u8; Self::LEN] {
        let mut b = [0u8; Self::LEN];
        let mut out = Writer { b: &mut b, at: 0 };
        out.put(&MAGIC);
        out.put(&[VERSION, self.blocks.len() as u8]);
        out.put(&w.to_le_bytes());
        out.put(&h.to_le_bytes());
        let t = &self.theme;
        out.put(&Ink::Custom(t.accent).to_bytes());
        let ground = t.background.map_or(Ink::Text, Ink::Custom);
        out.put(&ground.to_bytes());
        out.put(&[u8::from(t.light), u8::from(t.fahrenheit)]);
        for block in &self.blocks {
            block.write(&mut out);
        }
        let (body, end) = b.split_at_mut(Self::LEN - 4);
        end.copy_from_slice(&Crc32::of(body).to_le_bytes());
        b
    }

    /// The size of the screen a saved layout was made for.
    pub fn screen(b: &[u8]) -> Option<(u16, u16)> {
        let mut r = Reader(b);
        let ([m0, m1, m2, m3, version], [_count]) = (r.take()?, r.take()?);
        let size = (u16::from_le_bytes(r.take()?), u16::from_le_bytes(r.take()?));
        ([m0, m1, m2, m3] == MAGIC && version == VERSION).then_some(size)
    }

    /// The saved layout, or `None` for erased, foreign or damaged bytes, or
    /// one made for a screen of another size.
    pub fn from_bytes(b: &[u8], (w, h): (u16, u16)) -> Option<Self> {
        let (body, crc) = b.get(..Self::LEN)?.split_last_chunk::<4>()?;
        if u32::from_le_bytes(*crc) != Crc32::of(body) {
            return None;
        }
        let mut r = Reader(body);
        if r.take()? != MAGIC {
            return None;
        }
        let [version, count] = r.take()?;
        let size = (u16::from_le_bytes(r.take()?), u16::from_le_bytes(r.take()?));
        if version != VERSION || size != (w, h) {
            return None;
        }
        let Ink::Custom(accent) = Ink::from_bytes(r.take()?)? else {
            return None;
        };
        let background = match Ink::from_bytes(r.take()?)? {
            Ink::Custom(c) => Some(c),
            _ => None,
        };
        let [light, fahrenheit] = r.take()?;
        let mut blocks = Vec::new();
        for _ in 0..count {
            let block = Block::read(&mut r).filter(|b| b.is_valid(grid(w, h)))?;
            blocks.push(block).ok()?;
        }
        Some(Self {
            theme: Theme {
                light: light != 0,
                background,
                accent,
                fahrenheit: fahrenheit != 0,
            },
            blocks,
        })
    }
}

struct Writer<'a> {
    b: &'a mut [u8],
    at: usize,
}

impl Writer<'_> {
    fn put(&mut self, d: &[u8]) {
        if let Some(to) = self.b.get_mut(self.at..self.at + d.len()) {
            to.copy_from_slice(d);
        }
        self.at += d.len();
    }
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }
}

/// The background as the setup protocol spells it.
pub fn parse_background(s: &str) -> Option<Option<Rgb>> {
    match s {
        "auto" => Some(None),
        c => Rgb::parse(c).map(Some),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full() -> Block {
        Block {
            kind: Kind::Graph,
            metric: Metric::Power,
            x: 3,
            y: 2,
            w: 20,
            h: 9,
            style: 2,
            align: Align::Right,
            size: 20,
            decimals: Some(2),
            label: false,
            unit: false,
            value: true,
            absolute: true,
            card: true,
            scale: false,
            bold: true,
            smooth: 30,
            every: 20,
            range: Some((-5_000, 7_000)),
            window: 86_400,
            ink: Ink::Custom(Rgb::hex(0x336699)),
            stops: [
                Stop {
                    from: -10,
                    ink: Ink::Bad,
                },
                Stop {
                    from: 10,
                    ink: Ink::Accent,
                },
            ]
            .into_iter()
            .collect(),
            blend: true,
            text: "Motor °".try_into().unwrap(),
        }
    }

    #[test]
    fn roundtrip() {
        let mut l = Layout {
            theme: Theme {
                light: true,
                background: Some(Rgb::BLACK),
                accent: Rgb::hex(0xFF8800),
                fahrenheit: true,
            },
            ..Layout::default()
        };
        while l.blocks.push(full()).is_ok() {}
        let b = l.to_bytes((284, 76));
        assert_eq!(b.len() % 4, 0);
        assert_eq!(Layout::from_bytes(&b, (284, 76)), Some(l));
        let empty = Layout::default();
        assert_eq!(
            Layout::from_bytes(&empty.to_bytes((64, 32)), (64, 32)),
            Some(empty)
        );
    }

    #[test]
    fn damaged_or_other_screens_read_as_none() {
        let mut l = Layout::default();
        l.blocks.push(full()).unwrap();
        let b = l.to_bytes((284, 76));
        assert_eq!(Layout::from_bytes(&b, (76, 284)), None);
        assert_eq!(Layout::screen(&b), Some((284, 76)));
        assert_eq!(Layout::screen(&[0xFF; Layout::LEN]), None);
        assert_eq!(Layout::from_bytes(&[0xFF; Layout::LEN], (284, 76)), None);
        assert_eq!(Layout::from_bytes(&b[..100], (284, 76)), None);
        for i in 0..Layout::LEN {
            let mut bad = b;
            bad[i] ^= 0x10;
            assert_eq!(Layout::from_bytes(&bad, (284, 76)), None, "byte {i}");
        }
    }

    #[test]
    fn a_block_takes_its_bytes() {
        let mut b = [0u8; 200];
        let mut w = Writer { b: &mut b, at: 0 };
        full().write(&mut w);
        assert_eq!(w.at, Block::LEN);
    }

    #[test]
    fn limits() {
        let grid = grid(284, 76);
        assert_eq!(grid, (71, 19));
        let ok = full();
        assert!(ok.is_valid(grid));
        let bad = [
            Block { x: 60, ..full() },
            Block { x: 250, ..full() },
            Block { w: 0, ..full() },
            Block { h: 18, ..full() },
            Block { style: 3, ..full() },
            Block {
                decimals: Some(4),
                ..full()
            },
            Block { every: 0, ..full() },
            Block {
                range: Some((5, 5)),
                ..full()
            },
            Block {
                window: 0,
                ..full()
            },
            Block {
                stops: full().stops.into_iter().rev().collect(),
                ..full()
            },
            Block {
                text: "a\nb".try_into().unwrap(),
                ..full()
            },
        ];
        for b in bad {
            assert!(!b.is_valid(grid), "{b:?}");
        }
    }

    #[test]
    fn the_last_cells_reach_the_edge() {
        // 135 px are 33 cells and 3 px.
        let b = Block {
            x: 30,
            w: 3,
            y: 0,
            h: 60,
            ..Block::default()
        };
        assert_eq!(b.rect(135, 240), Rect::new(120, 0, 15, 240));
        let b = Block { x: 29, ..b };
        assert_eq!(b.rect(135, 240).w, 12);
    }
}
