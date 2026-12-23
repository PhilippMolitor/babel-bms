//! Keeps a screen up to date: smooths values, records graphs, and tells
//! which blocks need drawing again.

use bms_core::BatteryState;
use heapless::Vec;

use crate::canvas::Canvas;
use crate::color::{Palette, Theme};
use crate::geom::Rect;
use crate::history::History;
use crate::layout::{Block, Kind, Layout, MAX_BLOCKS, grid};
use crate::metric::Metric;
use crate::view::View;
use crate::{color_ui, mono_ui};

/// Most different graphs on a screen: each keeps its past values in RAM.
/// Graphs of the same metric, window and smoothing share.
pub const MAX_GRAPHS: usize = 4;

/// What a graph's past values depend on.
type Record = (Metric, u32, u8);

fn record(b: &Block) -> Option<Record> {
    (b.kind == Kind::Graph).then_some((b.metric, b.window, b.smooth))
}

/// A block's state between ticks.
#[derive(Debug, Clone, Copy, Default)]
struct Item {
    /// The smoothed value, in 256ths.
    smooth: Option<i64>,
    shown: Option<i32>,
    /// When it may change next.
    next_ms: u64,
    /// The state this block last showed (for blocks that draw all of it).
    seen: u32,
    dirty: bool,
}

/// A screen: its layout, and what it shows right now.
#[derive(Debug)]
pub struct Engine {
    w: u16,
    h: u16,
    color: bool,
    layout: Layout,
    palette: Palette,
    items: [Item; MAX_BLOCKS],
    graphs: Vec<(Record, History), MAX_GRAPHS>,
    state: Option<BatteryState>,
    /// Counts changes of `state`.
    version: u32,
    last_ms: Option<u64>,
    all_dirty: bool,
}

impl Engine {
    /// For a screen of `w` × `h` pixels as drawn (after rotation).
    pub fn new(w: u16, h: u16, color: bool, layout: Layout) -> Self {
        let mut e = Self {
            w,
            h,
            color,
            palette: layout.theme.palette(),
            layout: Layout::default(),
            items: [Item::default(); MAX_BLOCKS],
            graphs: Vec::new(),
            state: None,
            version: 0,
            last_ms: None,
            all_dirty: true,
        };
        e.load(layout);
        e
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    pub fn size(&self) -> (u16, u16) {
        (self.w, self.h)
    }

    /// Replaces everything on the screen. Invalid blocks are left out.
    pub fn load(&mut self, layout: Layout) {
        self.layout.theme = layout.theme;
        self.layout.blocks.clear();
        for b in layout.blocks {
            let n = self.layout.blocks.len();
            self.set_block(n, b);
        }
        self.items = [Item::default(); MAX_BLOCKS];
        self.changed();
    }

    /// Has the whole screen drawn again, for a display that lost its picture.
    pub fn redraw(&mut self) {
        self.all_dirty = true;
    }

    pub fn set_theme(&mut self, theme: Theme) {
        self.layout.theme = theme;
        self.changed();
    }

    /// Sets block `i`, or adds it if `i` is the number of blocks. `false` if
    /// it doesn't fit the screen, or there are too many.
    pub fn set_block(&mut self, i: usize, block: Block) -> bool {
        if !block.is_valid(grid(self.w, self.h)) || !self.graph_fits(i, &block) {
            return false;
        }
        if let Some(b) = self.layout.blocks.get_mut(i) {
            let same_value = b.metric == block.metric && b.kind == block.kind;
            *b = block;
            if let Some(item) = self.items.get_mut(i) {
                // Moving a block doesn't restart its smoothing.
                item.next_ms = 0;
                if !same_value {
                    *item = Item::default();
                }
            }
        } else if i != self.layout.blocks.len() || self.layout.blocks.push(block).is_err() {
            return false;
        }
        self.changed();
        true
    }

    /// Whether there is room to record the graph `block` at place `i`.
    fn graph_fits(&self, i: usize, block: &Block) -> bool {
        let Some(new) = record(block) else {
            return true;
        };
        let mut all: Vec<Record, MAX_GRAPHS> = Vec::new();
        let _ = all.push(new);
        let others = self.layout.blocks.iter().enumerate();
        others
            .filter(|(j, _)| *j != i)
            .filter_map(|(_, b)| record(b))
            .all(|r| all.contains(&r) || all.push(r).is_ok())
    }

    /// Drops every block from number `count` on.
    pub fn truncate(&mut self, count: usize) {
        self.layout.blocks.truncate(count);
        for i in self.items.iter_mut().skip(count) {
            *i = Item::default();
        }
        self.changed();
    }

    /// After a change to the layout: graphs that stay keep their past.
    fn changed(&mut self) {
        let blocks = &self.layout.blocks;
        self.graphs
            .retain(|(r, _)| blocks.iter().any(|b| record(b) == Some(*r)));
        for r in blocks.iter().filter_map(record) {
            if !self.graphs.iter().any(|(have, _)| *have == r) {
                let _ = self.graphs.push((r, History::new(r.1)));
            }
        }
        self.palette = self.layout.theme.palette();
        self.all_dirty = true;
    }

    /// Takes the pack's state at `now_ms`; `None` when there is no fresh
    /// data, which every block then says.
    pub fn tick(&mut self, now_ms: u64, state: Option<&BatteryState>) {
        let dt = now_ms.saturating_sub(self.last_ms.unwrap_or(now_ms));
        self.last_ms = Some(now_ms);
        let lost = self.state.is_some() && state.is_none();
        if self.state.as_ref() != state {
            self.state = state.cloned();
            self.version = self.version.wrapping_add(1);
        }
        for (b, item) in self.layout.blocks.iter().zip(&mut self.items) {
            let metric = match b.kind {
                Kind::Text => continue,
                Kind::Battery => Metric::Soc,
                Kind::Cells => Metric::CellSpread,
                _ => b.metric,
            };
            let value = state.and_then(|s| metric.read(s));
            item.smooth = value.map(|v| {
                let to = i64::from(v) * 256;
                match item.smooth {
                    Some(at) if b.smooth > 0 => {
                        let tau = i64::from(b.smooth) * 100;
                        let dt = i64::try_from(dt).unwrap_or(i64::MAX).min(1_000_000);
                        at + (to - at) * dt / (tau + dt)
                    }
                    _ => to,
                }
            });
            let value = item.smooth.map(|v| ((v + 128) >> 8) as i32);
            let mut moved = false;
            if let Some(r) = record(b)
                && let Some((_, h)) = self.graphs.iter_mut().find(|(have, _)| *have == r)
            {
                moved = h.push(now_ms, value);
            }
            if moved {
                item.dirty = true;
            }
            if now_ms < item.next_ms && !lost {
                continue;
            }
            let whole = matches!(b.kind, Kind::Battery | Kind::Cells | Kind::Status);
            let news = whole && item.seen != self.version;
            if item.shown != value && b.kind != Kind::Status || news || lost {
                item.shown = value;
                item.seen = self.version;
                item.next_ms = now_ms.saturating_add(u64::from(b.every) * 100);
                item.dirty = true;
            }
        }
    }

    /// The next part of the screen to draw, until everything is current.
    pub fn next_dirty(&mut self) -> Option<Rect> {
        if self.all_dirty {
            self.all_dirty = false;
            for i in &mut self.items {
                i.dirty = false;
            }
            return Some(Rect::new(0, 0, self.w.into(), self.h.into()));
        }
        let blocks = self.layout.blocks.iter();
        for (b, item) in blocks.zip(&mut self.items) {
            if item.dirty {
                item.dirty = false;
                return Some(b.rect(self.w, self.h));
            }
        }
        None
    }

    /// Draws the part of the screen `c` covers.
    pub fn draw<C: Canvas>(&self, c: &mut C) {
        let clip = c.clip();
        let theme = &self.layout.theme;
        let ground = if self.color {
            self.palette.ground
        } else {
            mono_ui::ground(theme.light)
        };
        c.fill(clip, ground);
        for (block, item) in self.layout.blocks.iter().zip(&self.items) {
            let rect = block.rect(self.w, self.h);
            if !rect.intersects(&clip) {
                continue;
            }
            let history = record(block)
                .and_then(|r| self.graphs.iter().find(|(have, _)| *have == r))
                .map(|(_, h)| h);
            let view = View {
                block,
                rect,
                value: item.shown,
                state: self.state.as_ref(),
                history,
                theme,
                palette: &self.palette,
            };
            // A block stays inside its cells, whatever it draws.
            let mut inside = crate::view::Clip {
                canvas: c,
                to: rect,
            };
            if self.color {
                color_ui::draw(&mut inside, &view);
            } else {
                mono_ui::draw(&mut inside, &view);
            }
        }
    }

    /// Fills the graphs with a made-up past, for the setup app's preview.
    pub fn rehearse(&mut self, sample: impl Fn(u64) -> BatteryState) {
        for ((metric, window, _), h) in &mut self.graphs {
            *h = History::new(*window);
            let step = u64::from(*window) * 1000 / crate::history::POINTS as u64;
            for i in 0..=crate::history::POINTS as u64 {
                h.push(i * step, metric.read(&sample(i * step)));
            }
            h.rewind();
        }
        self.all_dirty = true;
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::canvas::{Band, Mono};
    use crate::color::Ink;

    fn pack(ma: i32) -> BatteryState {
        BatteryState {
            voltage_mv: 52_000,
            current_ma: ma,
            soc_percent: 50,
            cell_mv: [3300, 3310].into_iter().collect(),
            ..Default::default()
        }
    }

    fn current(smooth: u8, every: u8) -> Engine {
        let b = Block {
            metric: Metric::Current,
            w: 20,
            h: 10,
            smooth,
            every,
            ..Block::default()
        };
        let mut l = Layout::default();
        l.blocks.push(b).unwrap();
        let mut e = Engine::new(284, 76, true, l);
        while e.next_dirty().is_some() {}
        e
    }

    #[test]
    fn redraws_only_what_changed() {
        let mut e = current(0, 1);
        e.tick(0, Some(&pack(1000)));
        assert_eq!(e.next_dirty(), Some(Rect::new(0, 0, 80, 40)));
        assert_eq!(e.next_dirty(), None);
        e.tick(100, Some(&pack(1000)));
        assert_eq!(e.next_dirty(), None);
        e.tick(200, Some(&pack(2000)));
        assert!(e.next_dirty().is_some());
    }

    #[test]
    fn waits_between_updates_but_not_to_drop_stale_data() {
        let mut e = current(0, 20);
        e.tick(0, Some(&pack(1000)));
        assert!(e.next_dirty().is_some());
        e.tick(1900, Some(&pack(5000)));
        assert!(e.next_dirty().is_none());
        e.tick(2000, Some(&pack(5000)));
        assert!(e.next_dirty().is_some());
        // Hard rule 2: stale data goes at once.
        e.tick(2100, None);
        assert!(e.next_dirty().is_some());
        assert_eq!(e.items[0].shown, None);
    }

    #[test]
    fn smoothing_settles_on_the_value() {
        let mut e = current(20, 1);
        e.tick(0, Some(&pack(0)));
        e.tick(2000, Some(&pack(10_000)));
        assert_eq!(e.items[0].shown, Some(5_000));
        for i in 0..400 {
            e.tick(2100 + i * 100, Some(&pack(10_000)));
        }
        assert!((9_990..=10_000).contains(&e.items[0].shown.unwrap()));
        // New data after a gap starts afresh, not from the old value.
        e.tick(100_000, None);
        e.tick(100_100, Some(&pack(-7_000)));
        assert_eq!(e.items[0].shown, Some(-7_000));
    }

    fn graph(metric: Metric, y: u8) -> Block {
        Block {
            kind: Kind::Graph,
            metric,
            y,
            w: 20,
            h: 4,
            ..Block::default()
        }
    }

    #[test]
    fn graphs_keep_their_past_when_moved() {
        let mut e = current(0, 1);
        assert!(e.set_block(1, graph(Metric::Current, 10)));
        for s in 0..60 {
            e.tick(s * 1000, Some(&pack(1000)));
        }
        assert!(!e.graphs[0].1.is_empty());
        assert!(e.set_block(1, graph(Metric::Current, 12)));
        assert!(!e.graphs[0].1.is_empty());
        assert!(e.set_block(1, graph(Metric::Power, 12)));
        assert!(e.graphs[0].1.is_empty());
        e.truncate(1);
        assert!(e.graphs.is_empty());
    }

    #[test]
    fn refuses_more_graphs_than_it_can_record() {
        let mut e = current(0, 1);
        let metrics = [Metric::Soc, Metric::Voltage, Metric::Current, Metric::Power];
        for (i, m) in metrics.into_iter().enumerate() {
            assert!(e.set_block(i + 1, graph(m, 0)));
        }
        assert!(!e.set_block(5, graph(Metric::Health, 0)));
        // The same graph twice shares its past.
        assert!(e.set_block(5, graph(Metric::Soc, 5)));
        // Changing one in place is fine.
        assert!(!e.set_block(1, graph(Metric::Health, 0)));
        assert!(e.set_block(2, graph(Metric::Health, 0)));
    }

    #[test]
    fn refuses_blocks_off_the_screen() {
        let mut e = current(0, 1);
        let off = Block {
            x: 60,
            w: 20,
            ..Block::default()
        };
        assert!(!e.set_block(1, off));
        assert!(!e.set_block(2, Block::default()));
        while e.set_block(e.layout().blocks.len(), Block::default()) {}
        assert_eq!(e.layout().blocks.len(), MAX_BLOCKS);
    }

    /// Every component at every size: no panic, nothing outside its block.
    #[test]
    fn components_survive_any_size_and_value() {
        let extreme = BatteryState {
            voltage_mv: u32::MAX,
            current_ma: i32::MIN,
            remaining_mah: u32::MAX,
            soc_percent: 255,
            cell_mv: (0..32).map(|i| i * 2000).collect(),
            balancing_cells: u64::MAX,
            ..Default::default()
        };
        let states = [Some(extreme), Some(pack(4_000)), None];
        let mut buf = [0u8; 128 * 128 * 2];
        for kind in Kind::ALL {
            for style in 0..kind.styles().len() as u8 {
                for (w, h) in [(1, 1), (32, 1), (1, 32), (3, 2), (9, 7), (15, 4), (32, 32)] {
                    let mut b = Block {
                        kind,
                        style,
                        metric: Metric::Current,
                        w,
                        h,
                        card: h % 2 == 0,
                        ink: if w == 9 { Ink::Bad } else { Ink::Text },
                        ..Block::default()
                    };
                    let _ = b.text.push_str("gauge, WWWW");
                    for color in [true, false] {
                        let mut l = Layout::default();
                        l.blocks.push(b.clone()).unwrap();
                        let mut e = Engine::new(128, 128, color, l);
                        for (i, s) in states.iter().enumerate() {
                            e.tick(i as u64 * 9_000, s.as_ref());
                            if color {
                                let all = Rect::new(0, 0, 128, 128);
                                e.draw(&mut Band::new(all, &mut buf).unwrap());
                            } else {
                                e.draw(&mut Mono::new(128, 128, 0));
                            }
                        }
                    }
                }
            }
        }
    }

    /// Drawn in bands, a screen looks the same as in one piece.
    #[test]
    fn bands_join_up() {
        let mut e = Engine::new(284, 76, true, crate::defaults::layout(284, 76, true, false));
        e.rehearse(|ms| pack((ms % 9_000) as i32));
        e.tick(0, Some(&pack(4_000)));
        let mut whole = std::vec![0u8; 284 * 76 * 2];
        e.draw(&mut Band::new(Rect::new(0, 0, 284, 76), &mut whole).unwrap());
        let mut parts = std::vec::Vec::new();
        for y in (0..76).step_by(7) {
            let area = Rect::new(0, y, 284, (76 - y).min(7));
            let mut buf = [0u8; 284 * 7 * 2];
            let mut band = Band::new(area, &mut buf).unwrap();
            e.draw(&mut band);
            parts.extend_from_slice(band.bytes());
        }
        assert!(whole == parts);
    }
}
