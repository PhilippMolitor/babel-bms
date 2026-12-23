//! The display's layout editor: the display itself, drawn by the same code
//! as on the board (`bms-display`), with its blocks to drag around on the
//! grid, and the settings of the block picked.

use bms_console::LayoutAction;
use bms_core::{BatteryState, DeciCelsius};
use bms_display::panel::Panel;
use bms_display::{
    Align, Band, Block, CELL, Engine, Ink, Kind, Layout, MAX_BLOCKS, MAX_GRAPHS, MAX_STOPS,
    MAX_TEXT, Metric, Rect, Rgb, Stop, Theme, grid,
};
use gloo_timers::callback::Interval;
use leptos::html;
use leptos::prelude::*;
use wasm_bindgen::{Clamped, JsCast};

use crate::screen::Screen;
use crate::state::Ui;
use crate::view::icon;

/// How often the preview moves: as often as the board looks for changes.
const FRAME_MS: u32 = 100;

pub(crate) fn kind_label(k: Kind) -> &'static str {
    match k {
        Kind::Value => "Number",
        Kind::Bar => "Bar",
        Kind::Battery => "Battery",
        Kind::Gauge => "Gauge",
        Kind::Graph => "Graph",
        Kind::Cells => "Cells",
        Kind::Status => "Status",
        Kind::Text => "Text",
    }
}

pub(crate) fn metric_label(m: Metric) -> &'static str {
    match m {
        Metric::Soc => "State of charge",
        Metric::Voltage => "Voltage",
        Metric::Current => "Current",
        Metric::Power => "Power",
        Metric::Remaining => "Charge left (Ah)",
        Metric::Energy => "Energy left (Wh)",
        Metric::Capacity => "Capacity",
        Metric::TimeLeft => "Time left",
        Metric::CellMin => "Lowest cell",
        Metric::CellMax => "Highest cell",
        Metric::CellAvg => "Average cell",
        Metric::CellSpread => "Cell spread",
        Metric::TempMax => "Highest temperature",
        Metric::TempMin => "Lowest temperature",
        Metric::Health => "State of health",
        Metric::Cycles => "Cycles",
    }
}

fn kind_icon(k: Kind) -> &'static str {
    match k {
        Kind::Value => "number",
        Kind::Bar => "bar",
        Kind::Battery => "battery",
        Kind::Gauge => "gauge",
        Kind::Graph => "graph",
        Kind::Cells => "cells",
        Kind::Status => "info",
        Kind::Text => "text",
    }
}

/// What a block is called in the list.
fn block_label(b: &Block) -> String {
    let what = if b.kind.has_metric() {
        metric_label(b.metric)
    } else if b.kind == Kind::Text {
        &b.text
    } else {
        ""
    };
    format!("{} {what}", kind_label(b.kind)).trim_end().into()
}

/// The metric a block's colors and scale go by.
fn scale_metric(b: &Block) -> Metric {
    match b.kind {
        Kind::Battery => Metric::Soc,
        // Cell voltages, or distances from their average.
        Kind::Cells if b.style == 0 => Metric::CellAvg,
        Kind::Cells => Metric::CellSpread,
        _ => b.metric,
    }
}

/// How many of the layout's units make one that people read.
fn unit_scale(m: Metric) -> f64 {
    if m == Metric::TimeLeft {
        3600.0
    } else {
        1000.0
    }
}

fn to_units(m: Metric, v: i32) -> String {
    let v = f64::from(v) / unit_scale(m);
    // Enough digits for a cell voltage, no trailing zeros.
    format!("{}", (v * 1000.0).round() / 1000.0)
}

fn from_units(m: Metric, s: &str) -> Option<i32> {
    let v = (s.trim().parse::<f64>().ok()? * unit_scale(m)).round();
    // Far enough from the ends of an i32 for any pack.
    (v.abs() <= 1e9).then_some(v as i32)
}

/// A pack at work, for a preview without one: riding, with a stop to charge.
pub(crate) fn sample(ms: u64) -> BatteryState {
    let t = (ms % 3_600_000) as f64 / 1000.0;
    let charging = (ms / 90_000) % 5 == 4;
    let current_ma = if charging {
        9_000
    } else {
        (-18_000.0 + 14_000.0 * (t / 47.0).sin() * (t / 13.0).cos() - 6_000.0 * (t / 5.0).sin())
            as i32
    };
    let cells = [
        3271, 3274, 3268, 3280, 3272, 3270, 3275, 3273, 3269, 3277, 3271, 3272, 3266, 3274, 3273,
        3270,
    ];
    BatteryState {
        voltage_mv: (52_700 + current_ma / 40) as u32,
        current_ma,
        remaining_mah: 68_000,
        full_charge_mah: 100_000,
        design_mah: 104_000,
        soc_percent: 68,
        cycle_count: 41,
        charge_fet_on: true,
        discharge_fet_on: true,
        balancing: charging,
        balancing_cells: if charging { 0b1000 } else { 0 },
        cell_mv: cells
            .into_iter()
            .map(|mv| (mv + current_ma / 640) as u16)
            .collect(),
        temperatures: [DeciCelsius(243 + (30.0 * (t / 300.0).sin()) as i16)]
            .into_iter()
            .collect(),
        ..Default::default()
    }
}

/// Puts RGBA pixels on a canvas of the same size.
fn put(canvas: &web_sys::HtmlCanvasElement, rgba: &[u8], (w, h): (u16, u16)) {
    let context = canvas
        .get_context("2d")
        .ok()
        .flatten()
        .and_then(|c| c.dyn_into::<web_sys::CanvasRenderingContext2d>().ok());
    let image =
        web_sys::ImageData::new_with_u8_clamped_array_and_sh(Clamped(rgba), w.into(), h.into());
    if let (Some(c), Ok(image)) = (context, image) {
        let _ = c.put_image_data(&image, 0.0, 0.0);
    }
}

/// Whether something changed since the last look, all of it then drawn.
fn take_dirty(e: &mut Engine) -> bool {
    std::iter::from_fn(|| e.next_dirty()).count() > 0
}

/// Shows a color display's picture, if it changed.
#[cfg(feature = "site")]
pub(crate) fn paint(canvas: &web_sys::HtmlCanvasElement, e: &mut Engine) {
    if take_dirty(e) {
        put(canvas, &pixels(e), e.size());
    }
}

/// The screen's pixels as a canvas takes them.
pub(crate) fn pixels(engine: &Engine) -> Vec<u8> {
    let (w, h) = engine.size();
    let mut out = Vec::with_capacity(usize::from(w) * usize::from(h) * 4);
    let mut raw = vec![0u8; usize::from(w) * usize::from(h) * 2];
    if let Some(mut c) = Band::new(Rect::new(0, 0, w.into(), h.into()), &mut raw) {
        engine.draw(&mut c);
    }
    for px in raw.as_chunks::<2>().0 {
        let [r, g, b] = Rgb(u16::from_be_bytes(*px)).rgb8();
        out.extend([r, g, b, 0xFF]);
    }
    out
}

/// An OLED's, in the bluish white most of them light up in.
fn oled_pixels(engine: &Engine, panel: &Panel, rotation: u8) -> Vec<u8> {
    let (w, h) = engine.size();
    let mut frame = panel.frame(rotation);
    engine.draw(&mut frame);
    let mut out = Vec::with_capacity(usize::from(w) * usize::from(h) * 4);
    for y in 0..i32::from(h) {
        for x in 0..i32::from(w) {
            out.extend(if frame.lit(x, y) {
                [0xD6, 0xEC, 0xFF, 0xFF]
            } else {
                [0x04, 0x05, 0x08, 0xFF]
            });
        }
    }
    out
}

/// A block of this kind for a new place on the grid: big enough to read,
/// where there is room for it.
fn new_block(kind: Kind, l: &Layout, (cols, rows): (u8, u8)) -> Block {
    let (w, h) = match kind {
        Kind::Value => (16, 8),
        Kind::Bar => (24, 6),
        Kind::Battery => (16, 8),
        Kind::Gauge => (14, 14),
        Kind::Graph => (30, 12),
        Kind::Cells => (24, 10),
        Kind::Status => (24, 4),
        Kind::Text => (16, 4),
    };
    let mut b = Block {
        kind,
        metric: match kind {
            Kind::Graph | Kind::Gauge => Metric::Power,
            Kind::Value => Metric::Voltage,
            _ => Metric::Soc,
        },
        w: w.min(cols),
        h: h.min(rows),
        ink: if matches!(kind, Kind::Value | Kind::Text) {
            Ink::Text
        } else {
            Ink::Accent
        },
        ..Block::default()
    };
    if kind == Kind::Text {
        let _ = b.text.push_str("BabelBMS");
    }
    let free = |x: u8, y: u8| {
        l.blocks.iter().all(|o| {
            x >= o.x.saturating_add(o.w)
                || o.x >= x.saturating_add(b.w)
                || y >= o.y.saturating_add(o.h)
                || o.y >= y.saturating_add(b.h)
        })
    };
    let spot = (0..=rows - b.h)
        .flat_map(|y| (0..=cols - b.w).map(move |x| (x, y)))
        .find(|(x, y)| free(*x, *y));
    (b.x, b.y) = spot.unwrap_or(((cols - b.w) / 2, (rows - b.h) / 2));
    b
}

/// A block moved by `dx`, `dy` cells, or grown by them, kept on the grid.
pub(crate) fn dragged(b: &Block, grow: bool, dx: i32, dy: i32, (cols, rows): (u8, u8)) -> Block {
    let to = |v: u8, d: i32, lo: i32, hi: i32| (i32::from(v) + d).clamp(lo, hi.max(lo)) as u8;
    let mut b = b.clone();
    let (cols, rows) = (i32::from(cols), i32::from(rows));
    if grow {
        b.w = to(b.w, dx, 1, cols - i32::from(b.x));
        b.h = to(b.h, dy, 1, rows - i32::from(b.y));
    } else {
        b.x = to(b.x, dx, 0, cols - i32::from(b.w));
        b.y = to(b.y, dy, 0, rows - i32::from(b.h));
    }
    b
}

/// A drag in progress.
#[derive(Debug, Clone)]
struct Drag {
    block: usize,
    grow: bool,
    /// Where the pointer went down.
    from: (f64, f64),
    /// A grid cell on the page.
    cell: (f64, f64),
    /// The block before.
    was: Block,
}

/// How many changes can be undone.
const MAX_UNDO: usize = 50;

/// The layouts before the one shown, and the ones undone.
#[derive(Debug, Default)]
struct Past {
    now: Option<Layout>,
    undo: Vec<Layout>,
    redo: Vec<Layout>,
    /// A drag already has its step: all of it is undone at once.
    dragged: bool,
}

impl Past {
    /// The layout now shown, whoever changed it.
    fn saw(&mut self, l: &Layout, dragging: bool) {
        if self.now.as_ref() == Some(l) {
            return;
        }
        let before = self.now.replace(l.clone());
        if !(dragging && self.dragged)
            && let Some(before) = before
        {
            if self.undo.len() >= MAX_UNDO {
                self.undo.remove(0);
            }
            self.undo.push(before);
        }
        self.redo.clear();
        self.dragged = dragging;
    }

    /// The layout one step back, or forward again.
    fn step(&mut self, back: bool) -> Option<Layout> {
        let (from, to) = if back {
            (&mut self.undo, &mut self.redo)
        } else {
            (&mut self.redo, &mut self.undo)
        };
        let l = from.pop()?;
        to.extend(self.now.replace(l.clone()));
        self.dragged = false;
        Some(l)
    }
}

/// What the fields of the inspector work on.
#[derive(Clone, Copy)]
struct Picked {
    screen: Screen,
    past: RwSignal<Past>,
    at: RwSignal<Option<usize>>,
    /// Why the last change was refused.
    note: RwSignal<&'static str>,
}

impl Picked {
    fn get<T>(self, f: impl FnOnce(&Block) -> T) -> Option<T> {
        let at = self.at.get()?;
        self.screen
            .layout
            .with(|l| l.as_ref()?.blocks.get(at).map(f))
    }

    fn now(self) -> Option<Block> {
        let at = self.at.get_untracked()?;
        self.screen
            .layout
            .with_untracked(|l| l.as_ref()?.blocks.get(at).cloned())
    }

    fn set(self, f: impl FnOnce(&mut Block)) {
        let Some(at) = self.at.get_untracked() else {
            return;
        };
        let ok = self.screen.edit(|l| {
            if let Some(b) = l.blocks.get_mut(at) {
                f(b);
            }
        });
        self.refused(!ok);
    }

    fn refused(self, refused: bool) {
        let note = if refused {
            "That doesn't fit: check the numbers. A display can record 4 different graphs."
        } else {
            ""
        };
        self.note.set(note);
        if refused {
            // Puts the last good values back into the fields.
            self.screen.layout.update(|_| {});
        }
    }

    fn remove(self) {
        let Some(at) = self.at.get_untracked() else {
            return;
        };
        self.at.set(None);
        self.screen.edit(|l| {
            if at < l.blocks.len() {
                l.blocks.remove(at);
            }
        });
    }

    /// Moves or resizes the block by grid cells.
    fn nudge(self, grow: bool, dx: i32, dy: i32) {
        if let Some((_, (w, h))) = self.screen.panel_untracked() {
            self.set(|b| *b = dragged(b, grow, dx, dy, grid(w, h)));
        }
    }

    /// Whether the block can go there, or be that large.
    fn can_nudge(self, grow: bool, dx: i32, dy: i32) -> bool {
        let Some((w, h)) = self.screen.size() else {
            return false;
        };
        self.get(|b| dragged(b, grow, dx, dy, grid(w, h)) != *b)
            .unwrap_or(false)
    }

    fn duplicate(self) {
        let copy = self.now();
        self.add(|_, grid| copy.map(|b| dragged(&b, false, 2, 2, grid)));
    }

    /// Undoes the last change, or does it again.
    fn step(self, back: bool) {
        let l = self.past.try_update(|p| p.step(back)).flatten();
        if let Some(to) = l {
            self.note.set("");
            self.screen.edit(|l| *l = to);
        }
    }

    fn add(self, make: impl FnOnce(&Layout, (u8, u8)) -> Option<Block>) {
        let Some((_, (w, h))) = self.screen.panel_untracked() else {
            return;
        };
        let mut at = None;
        let ok = self.screen.edit(|l| {
            if let Some(b) = make(l, grid(w, h))
                && l.blocks.push(b).is_ok()
            {
                at = Some(l.blocks.len() - 1);
            }
        });
        self.refused(!ok);
        if ok && at.is_some() {
            self.at.set(at);
        }
    }
}

#[component]
pub(crate) fn Editor(ui: Ui) -> impl IntoView {
    let screen = ui.screen;
    let picked = Picked {
        screen,
        past: RwSignal::new(Past::default()),
        at: RwSignal::new(None),
        note: RwSignal::new(""),
    };
    Effect::new(move || {
        screen.layout.with(|l| {
            if let Some(l) = l {
                picked.past.update(|p| p.saw(l, false));
            }
        });
    });
    // Another layout: what was picked is gone.
    Effect::new(move || {
        let n = screen
            .layout
            .with(|l| l.as_ref().map_or(0, |l| l.blocks.len()));
        if picked.at.get_untracked().is_some_and(|at| at >= n) {
            picked.at.set(None);
        }
    });
    let live = RwSignal::new(false);
    let count = Memo::new(move |_| {
        screen
            .layout
            .with(|l| l.as_ref().map_or(0, |l| l.blocks.len()))
    });

    let tool = move |action: LayoutAction, label: &'static str, disabled: Signal<bool>| {
        view! {
            <button
                class="btn quiet"
                type="button"
                disabled=move || disabled.get()
                on:click=move |_| { picked.at.set(None); screen.load(action) }
            >{label}</button>
        }
    };
    let saved = Signal::derive(move || screen.all_saved());
    let full = move || count.get() >= MAX_BLOCKS;

    view! {
        <div class="osd-bar">
            <div class="segmented" role="group" aria-label="Values in the preview">
                <button class="segment" type="button" aria-pressed=move || (!live.get()).to_string() on:click=move |_| live.set(false)>"Sample ride"</button>
                <button class="segment" type="button" aria-pressed=move || live.get().to_string() on:click=move |_| live.set(true)>"Your BMS"</button>
            </div>
            <div class="osd-tools">
                {icon_button("undo", "Undo", Signal::derive(move || picked.past.with(|p| p.undo.is_empty())), move || picked.step(true))}
                {icon_button("redo", "Redo", Signal::derive(move || picked.past.with(|p| p.redo.is_empty())), move || picked.step(false))}
            </div>
        </div>
        <div class="osd-add" role="group" aria-label="Add a block">
            <span class="osd-caption">{icon("plus")}"Add"</span>
            {Kind::ALL.map(|k| view! {
                <button
                    class="btn"
                    type="button"
                    disabled=full
                    aria-label=format!("Add: {}", kind_label(k))
                    on:click=move |_| picked.add(|l, grid| Some(new_block(k, l, grid)))
                >{icon(kind_icon(k))}{kind_label(k)}</button>
            }).collect_view()}
            {move || full().then(|| view! {
                <p class="hint">{format!("This layout has {MAX_BLOCKS} blocks, the most it can have. Delete one to add another.")}</p>
            })}
        </div>

        <Preview ui=ui picked=picked live=live count=count />
        <BlockTools picked=picked />
        {move || Some(picked.note.get()).filter(|n| !n.is_empty()).map(|n| view! {
            <p class="status warn">{icon("alert")}{n}</p>
        })}

        <div class="actions">
            <button
                class="btn primary"
                type="button"
                disabled=move || saved.get()
                on:click=move |_| screen.save()
            >"Save layout"</button>
            {tool(LayoutAction::Revert, "Back to the saved layout", saved)}
            {tool(LayoutAction::Default, "Use the default layout", Signal::derive(|| false))}
            {move || (!saved.get()).then(|| view! { <span class="unsaved">"Not saved yet: a restart brings the old layout back"</span> })}
        </div>

        <div class="osd-settings">
            <Inspector picked=picked />
            <ThemeFields screen=screen />
        </div>
    }
}

/// A button that is only an icon; its name shows on hover.
fn icon_button(
    name: &'static str,
    label: &'static str,
    disabled: Signal<bool>,
    run: impl Fn() + 'static,
) -> AnyView {
    view! {
        <button class="btn osd-icon" type="button" aria-label=label title=label
            disabled=move || disabled.get() on:click=move |_| run()>{icon(name)}</button>
    }
    .into_any()
}

/// What can be done with the block picked. Always there, so that it is found
/// before a block is picked and nothing jumps when one is.
#[component]
fn BlockTools(picked: Picked) -> impl IntoView {
    let none = Memo::new(move |_| picked.get(|_| ()).is_none());
    let nudge = move |name, label, grow, dx, dy| {
        let stuck = Signal::derive(move || !picked.can_nudge(grow, dx, dy));
        icon_button(name, label, stuck, move || picked.nudge(grow, dx, dy))
    };
    let size = move |get: fn(&Block) -> u8| {
        view! { <output class="num">{move || picked.get(get).map_or("–".into(), |v| v.to_string())}</output> }
    };
    view! {
        <div class="osd-block-tools" role="group" aria-label="The picked block">
            <p class="osd-name" aria-live="polite">
                {move || picked.get(block_label).unwrap_or_else(|| "Pick a block above to change it".into())}
            </p>
            <div class="osd-tools">
                <span class="osd-caption">"Move"</span>
                {nudge("left", "Move left", false, -1, 0)}
                {nudge("up", "Move up", false, 0, -1)}
                {nudge("down", "Move down", false, 0, 1)}
                {nudge("right", "Move right", false, 1, 0)}
            </div>
            <div class="osd-tools">
                <span class="osd-caption">"Width"</span>
                {nudge("minus", "Narrower", true, -1, 0)}
                {size(|b| b.w)}
                {nudge("plus", "Wider", true, 1, 0)}
            </div>
            <div class="osd-tools">
                <span class="osd-caption">"Height"</span>
                {nudge("minus", "Shorter", true, 0, -1)}
                {size(|b| b.h)}
                {nudge("plus", "Taller", true, 0, 1)}
            </div>
            <div class="osd-tools">
                <button class="btn" type="button" disabled=move || none.get()
                    on:click=move |_| picked.duplicate()>{icon("copy")}"Duplicate"</button>
                <button class="btn osd-delete" type="button" disabled=move || none.get()
                    on:click=move |_| picked.remove()>{icon("trash")}"Delete"</button>
            </div>
        </div>
    }
}

/// The display with its blocks to grab.
#[component]
fn Preview(ui: Ui, picked: Picked, live: RwSignal<bool>, count: Memo<usize>) -> impl IntoView {
    let screen = ui.screen;
    let canvas = NodeRef::<html::Canvas>::new();
    let engine = StoredValue::new_local(None::<Engine>);
    // The clock the engine sees starts over with every made-up past.
    let started = StoredValue::new(0.0);
    let stale = StoredValue::new(true);
    let now = || js_sys::Date::now();
    Effect::new(move || {
        screen.layout.track();
        live.track();
        stale.set_value(true);
    });
    let was_live = StoredValue::new(false);

    let frame = move || {
        let Some(canvas) = canvas.get_untracked() else {
            return;
        };
        // In a tab that isn't shown.
        if canvas.offset_width() == 0 {
            return;
        }
        let Some((panel, (w, h))) = screen.panel_untracked() else {
            return;
        };
        let rotation = screen
            .status
            .with_untracked(|s| s.as_ref().map_or(0, |s| s.settings.rotation));
        let live = live.get_untracked();
        engine.update_value(|e| {
            if stale.get_value() {
                stale.set_value(false);
                let Some(l) = screen.layout.get_untracked() else {
                    return;
                };
                match e {
                    // The past of live graphs survives a change to the layout.
                    Some(e) if e.size() == (w, h) && live && was_live.get_value() => e.load(l),
                    _ => {
                        *e = Some(Engine::new(w, h, panel.color, l));
                        started.set_value(now());
                    }
                }
                was_live.set_value(live);
                if let (Some(e), false) = (&mut *e, live) {
                    e.rehearse(sample);
                }
            }
            let Some(e) = e else { return };
            let ms = (now() - started.get_value()).max(0.0) as u64;
            if live {
                ui.data.with_untracked(|state| e.tick(ms, state.as_ref()));
            } else {
                e.tick(ms, Some(&sample(ms)));
            }
            if !take_dirty(e) {
                return;
            }
            let rgba = if panel.color {
                pixels(e)
            } else {
                oled_pixels(e, panel, rotation)
            };
            put(&canvas, &rgba, (w, h));
        });
    };
    let interval = StoredValue::new_local(Some(Interval::new(FRAME_MS, frame)));
    on_cleanup(move || {
        interval.try_update_value(Option::take);
    });

    let drag = StoredValue::new(None::<Drag>);
    let down = move |at: usize, grow: bool, ev: web_sys::PointerEvent| {
        if ev.button() != 0 {
            return;
        }
        ev.stop_propagation();
        picked.at.set(Some(at));
        let (Some(was), Some(canvas), Some((_, (w, h)))) = (
            picked.now(),
            canvas.get_untracked(),
            screen.panel_untracked(),
        ) else {
            return;
        };
        let cell = |shown: i32, px: u16| f64::from(shown) * f64::from(CELL) / f64::from(px);
        picked.past.update(|p| p.dragged = false);
        drag.set_value(Some(Drag {
            block: at,
            grow,
            from: (ev.client_x().into(), ev.client_y().into()),
            cell: (
                cell(canvas.offset_width(), w).max(1.0),
                cell(canvas.offset_height(), h).max(1.0),
            ),
            was,
        }));
        // Moves outside the block still count.
        if let Some(el) = ev
            .current_target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        {
            let _ = el.set_pointer_capture(ev.pointer_id());
        }
    };
    let moved = move |ev: web_sys::PointerEvent| {
        let (Some(d), Some((_, (w, h)))) = (drag.get_value(), screen.panel_untracked()) else {
            return;
        };
        let dx = (f64::from(ev.client_x()) - d.from.0) / d.cell.0;
        let dy = (f64::from(ev.client_y()) - d.from.1) / d.cell.1;
        let to = dragged(
            &d.was,
            d.grow,
            dx.round() as i32,
            dy.round() as i32,
            grid(w, h),
        );
        screen.edit(|l| {
            if let Some(b) = l.blocks.get_mut(d.block) {
                (b.x, b.y, b.w, b.h) = (to.x, to.y, to.w, to.h);
            }
        });
        screen.layout.with_untracked(|l| {
            if let Some(l) = l {
                picked.past.update(|p| p.saw(l, true));
            }
        });
    };
    let up = move |_: web_sys::PointerEvent| drag.set_value(None);
    let key = move |at: usize, ev: web_sys::KeyboardEvent| {
        let (dx, dy) = match ev.key().as_str() {
            "ArrowLeft" => (-1, 0),
            "ArrowRight" => (1, 0),
            "ArrowUp" => (0, -1),
            "ArrowDown" => (0, 1),
            "Delete" | "Backspace" => {
                ev.prevent_default();
                picked.at.set(Some(at));
                return picked.remove();
            }
            _ => return,
        };
        ev.prevent_default();
        picked.at.set(Some(at));
        picked.nudge(ev.shift_key(), dx, dy);
    };

    let size = Memo::new(move |_| screen.size().unwrap_or((1, 1)));
    let frame_style = move || {
        let (w, h) = size.get();
        let (w, h) = (f64::from(w), f64::from(h));
        // As large as the page allows; small displays not absurdly so.
        let zoom = (860.0 / w).min(420.0 / h).min(5.0);
        format!(
            "width:{:.0}px;aspect-ratio:{w}/{h};--cell-x:{:.4}%;--cell-y:{:.4}%",
            w * zoom,
            f64::from(CELL) * 100.0 / w,
            f64::from(CELL) * 100.0 / h
        )
    };
    let round = move || screen.panel().is_some_and(|p| p.round);
    let place = move |at: usize| {
        let (w, h) = size.get();
        screen.layout.with(|l| {
            let r = l
                .as_ref()
                .and_then(|l| l.blocks.get(at))
                .map(|b| b.rect(w, h))
                .unwrap_or_default();
            let of = |v: i32, all: u16| f64::from(v) * 100.0 / f64::from(all);
            format!(
                "left:{:.3}%;top:{:.3}%;width:{:.3}%;height:{:.3}%",
                of(r.x, w),
                of(r.y, h),
                of(r.w, w),
                of(r.h, h)
            )
        })
    };

    view! {
        <div class="osd" style=frame_style on:pointerdown=move |_| picked.at.set(None)>
            <canvas
                node_ref=canvas
                class:round=round
                width=move || size.get().0.to_string()
                height=move || size.get().1.to_string()
                aria-label="Preview of the display"
            ></canvas>
            <div class="osd-grid" class:round=round></div>
            <For each=move || 0..count.get() key=|i| *i let:at>
                <div
                    class="osd-block"
                    role="button"
                    tabindex="0"
                    aria-pressed=move || (picked.at.get() == Some(at)).to_string()
                    aria-label=move || screen.layout.with(|l| {
                        l.as_ref().and_then(|l| l.blocks.get(at)).map(block_label).unwrap_or_default()
                    })
                    style=move || place(at)
                    on:pointerdown=move |ev| down(at, false, ev)
                    on:pointermove=moved
                    on:pointerup=up
                    on:pointercancel=up
                    on:focus=move |_| picked.at.set(Some(at))
                    on:keydown=move |ev| key(at, ev)
                >
                    <i
                        class="osd-grip"
                        on:pointerdown=move |ev| down(at, true, ev)
                        on:pointermove=moved
                        on:pointerup=up
                        on:pointercancel=up
                    ></i>
                </div>
            </For>
        </div>
        <p class="hint osd-hint">"Drag a block to move it, or its corner to resize it. The buttons below do the same."</p>
    }
}

/// The settings of the block picked.
#[component]
fn Inspector(picked: Picked) -> impl IntoView {
    // Only these change which fields there are; the rest keep their focus.
    let shape = Memo::new(move |_| {
        picked.get(|b| (b.kind, scale_metric(b), b.stops.len(), b.range.is_some()))
    });
    let color = Memo::new(move |_| picked.screen.panel().is_some_and(|p| p.color));
    let blocks = move || {
        picked.screen.layout.with(|l| {
            l.as_ref().map_or_else(Vec::new, |l| {
                l.blocks.iter().map(block_label).enumerate().collect()
            })
        })
    };
    view! {
        <div class="osd-group">
            <h3>"Block"</h3>
            <label class="field">
                <span class="sr-only">"Which block"</span>
                <select on:change=move |ev| picked.at.set(event_target_value(&ev).parse().ok())>
                    <option value="" selected=move || picked.at.get().is_none()>"Pick a block to change it"</option>
                    {move || blocks().into_iter().map(|(i, name)| view! {
                        <option value=i.to_string() selected=move || picked.at.get() == Some(i)>{format!("{}. {name}", i + 1)}</option>
                    }).collect_view()}
                </select>
            </label>
            {move || shape.get().map(|(kind, metric, stops, ranged)| {
                fields(picked, kind, metric, stops, ranged, color.get())
            })}
        </div>
    }
}

/// A number field. `set` gets the text and says whether it makes sense.
fn number(
    picked: Picked,
    label: impl Into<String>,
    hint: &'static str,
    step: &'static str,
    get: impl Fn(&Block) -> String + Copy + Send + Sync + 'static,
    set: impl Fn(&mut Block, &str) -> bool + Copy + 'static,
) -> AnyView {
    view! {
        <label class="field">
            <span>{label.into()}</span>
            <input
                type="number"
                class="num"
                step=step
                placeholder="auto"
                prop:value=move || picked.get(get).unwrap_or_default()
                on:change=move |ev| {
                    let text = event_target_value(&ev);
                    let mut ok = true;
                    picked.set(|b| ok = set(b, &text));
                    if !ok {
                        picked.refused(true);
                    }
                }
            />
            {(!hint.is_empty()).then(|| view! { <small>{hint}</small> })}
        </label>
    }
    .into_any()
}

/// A choice from a list; values are its places in the list.
fn choice<T: PartialEq + Copy + Send + Sync + 'static>(
    picked: Picked,
    label: &'static str,
    options: Vec<(T, String)>,
    get: impl Fn(&Block) -> T + Copy + Send + Sync + 'static,
    set: impl Fn(&mut Block, T) + Copy + 'static,
) -> AnyView {
    let values: Vec<T> = options.iter().map(|(v, _)| *v).collect();
    view! {
        <label class="field">
            <span>{label}</span>
            <select on:change=move |ev| {
                let at = event_target_value(&ev).parse::<usize>().ok();
                if let Some(v) = at.and_then(|i| values.get(i)) {
                    picked.set(|b| set(b, *v));
                }
            }>
                {options.into_iter().enumerate().map(|(i, (v, name))| view! {
                    <option value=i.to_string() selected=move || picked.get(get) == Some(v)>{name}</option>
                }).collect_view()}
            </select>
        </label>
    }
    .into_any()
}

fn switch(
    picked: Picked,
    label: &'static str,
    get: impl Fn(&Block) -> bool + Copy + Send + Sync + 'static,
    set: impl Fn(&mut Block, bool) + Copy + 'static,
) -> AnyView {
    view! {
        <label class="osd-switch">
            <input
                type="checkbox"
                class="switch"
                prop:checked=move || picked.get(get).unwrap_or_default()
                on:change=move |ev| { let on = event_target_checked(&ev); picked.set(|b| set(b, on)) }
            />
            {label}
        </label>
    }
    .into_any()
}

/// `RRGGBB` for a color input, which wants `#rrggbb`.
fn hex(c: Rgb) -> String {
    format!("#{c}")
}

/// A color role, or a color of one's own.
fn ink_field(
    label: impl Into<String>,
    get: impl Fn() -> Option<Ink> + Copy + Send + Sync + 'static,
    set: impl Fn(Ink) + Copy + 'static,
) -> AnyView {
    let name = |i: Ink| match i {
        Ink::Text => "Text",
        Ink::Dim => "Quiet",
        Ink::Accent => "Accent",
        Ink::Good => "Green",
        Ink::Warn => "Amber",
        Ink::Bad => "Red",
        Ink::Custom(_) => "Custom",
    };
    let custom = move || match get() {
        Some(Ink::Custom(c)) => Some(c),
        _ => None,
    };
    view! {
        <div class="field">
            <span>{label.into()}</span>
            <div class="osd-ink">
                <select aria-label="Color" on:change=move |ev| {
                    let v = event_target_value(&ev);
                    set(Ink::parse(&v).unwrap_or(Ink::Custom(Theme::ACCENT)));
                }>
                    {Ink::ROLES.map(|r| view! {
                        <option value=r.to_string() selected=move || get() == Some(r)>{name(r)}</option>
                    }).collect_view()}
                    <option value="custom" selected=move || custom().is_some()>"Custom"</option>
                </select>
                <input
                    type="color"
                    aria-label="Custom color"
                    hidden=move || custom().is_none()
                    prop:value=move || custom().map(hex).unwrap_or_default()
                    on:change=move |ev| {
                        if let Some(c) = Rgb::parse(event_target_value(&ev).trim_start_matches('#')) {
                            set(Ink::Custom(c));
                        }
                    }
                />
            </div>
        </div>
    }
    .into_any()
}

/// Puts the stops in order; two at the same value make no sense.
fn sort_stops(b: &mut Block) {
    b.stops.sort_unstable_by_key(|s| s.from);
}

/// One more color step, above the last.
fn next_stop(b: &Block) -> Stop {
    let (lo, hi) = b.range.unwrap_or_else(|| scale_metric(b).range());
    let step = (hi.saturating_sub(lo) / 5).max(1);
    let last = b.stops.last().map_or(lo, |s| s.from);
    Stop {
        from: last.saturating_add(step),
        ink: match b.stops.len() {
            0 => Ink::Good,
            1 => Ink::Warn,
            _ => Ink::Bad,
        },
    }
}

/// How far back a graph can reach.
const WINDOWS: [(u32, &str); 9] = [
    (30, "30 seconds"),
    (60, "1 minute"),
    (300, "5 minutes"),
    (600, "10 minutes"),
    (1800, "30 minutes"),
    (3600, "1 hour"),
    (3 * 3600, "3 hours"),
    (12 * 3600, "12 hours"),
    (24 * 3600, "24 hours"),
];

fn style_label(kind: Kind, style: &str) -> String {
    match (kind, style) {
        (Kind::Gauge, "wide") => "Three quarters",
        (Kind::Gauge, "half") => "Half circle",
        (Kind::Cells, "level") => "Voltage",
        (Kind::Cells, "delta") => "Difference from average",
        (_, "solid") => "Solid",
        (_, "steps") => "Segments",
        (_, "area") => "Filled area",
        (_, "line") => "Line",
        (_, "bars") => "Bars",
        (_, other) => other,
    }
    .into()
}

/// The fields for a kind of block.
fn fields(
    picked: Picked,
    kind: Kind,
    metric: Metric,
    stops: usize,
    ranged: bool,
    color: bool,
) -> AnyView {
    let shows_number = !matches!(kind, Kind::Status | Kind::Text);
    // The number on a cells block is their spread, whatever its bars show.
    let usual = match kind {
        Kind::Cells => Metric::CellSpread,
        _ => metric,
    };
    // Up and down from the middle: the scale has one end to set.
    let delta = kind == Kind::Cells && metric == Metric::CellSpread;
    let unit = metric.unit(false);
    let with_unit = move |s: &str| {
        if unit.is_empty() {
            s.to_string()
        } else {
            format!("{s} ({unit})")
        }
    };
    let mut main = vec![choice(
        picked,
        "Shows as",
        Kind::ALL.map(|k| (k, kind_label(k).into())).to_vec(),
        |b| b.kind,
        |b, k| {
            b.kind = k;
            b.style = 0;
            // They may not be in the new scale's units.
            b.range = None;
            b.stops.clear();
        },
    )];
    if kind.has_metric() {
        main.push(choice(
            picked,
            "Value",
            Metric::ALL.map(|m| (m, metric_label(m).into())).to_vec(),
            |b| b.metric,
            |b, m| {
                b.metric = m;
                b.range = None;
                b.stops.clear();
            },
        ));
    }
    if kind.styles().len() > 1 {
        let looks = (0u8..).zip(kind.styles());
        main.push(choice(
            picked,
            "Look",
            looks.map(|(i, s)| (i, style_label(kind, s))).collect(),
            |b| b.style,
            |b, s| {
                let before = scale_metric(b);
                b.style = s;
                if scale_metric(b) != before {
                    b.range = None;
                    b.stops.clear();
                }
            },
        ));
    }
    if kind == Kind::Graph {
        main.push(choice(
            picked,
            "Time span",
            WINDOWS.map(|(s, name)| (s, name.into())).to_vec(),
            |b| {
                let near = WINDOWS.iter().map(|(s, _)| *s);
                near.min_by_key(|s| s.abs_diff(b.window)).unwrap_or(600)
            },
            |b, s| b.window = s,
        ));
    }
    if kind != Kind::Status {
        main.push(
            view! {
                <label class="field">
                    <span>{if kind == Kind::Text { "Text" } else { "Label" }}</span>
                    <input
                        type="text"
                        maxlength=MAX_TEXT.to_string()
                        placeholder=move || picked.get(|b| b.title().to_string()).unwrap_or_default()
                        prop:value=move || picked.get(|b| b.text.to_string()).unwrap_or_default()
                        on:change=move |ev| {
                            let text = event_target_value(&ev);
                            picked.set(|b| {
                                b.text.clear();
                                for c in text.trim().chars().filter(|c| !c.is_control()) {
                                    if b.text.push(c).is_err() {
                                        break;
                                    }
                                }
                            });
                        }
                    />
                </label>
            }
            .into_any(),
        );
    }
    if matches!(kind, Kind::Value | Kind::Text) {
        main.push(choice(
            picked,
            "Alignment",
            vec![
                (Align::Left, "Left".into()),
                (Align::Center, "Center".into()),
                (Align::Right, "Right".into()),
            ],
            |b| b.align,
            |b, a| b.align = a,
        ));
    }
    if kind != Kind::Status {
        main.push(number(
            picked,
            "Text height (pixels)",
            "Empty fits it to the block",
            "1",
            |b| match b.size {
                0 => String::new(),
                size => size.to_string(),
            },
            |b, s| {
                b.size = s.parse().unwrap_or(0);
                true
            },
        ));
    }
    if shows_number {
        let mut decimals = vec![(None, format!("Usual ({})", usual.decimals()))];
        decimals.extend((0..=3).map(|n| (Some(n), n.to_string())));
        main.push(choice(
            picked,
            "Decimals",
            decimals,
            |b| b.decimals,
            |b, d| b.decimals = d,
        ));
        main.push(number(
            picked,
            "Smoothing (seconds)",
            "0 shows every reading as it is",
            "0.1",
            |b| format!("{}", f64::from(b.smooth) / 10.0),
            |b, s| {
                let v = s.parse::<f64>().unwrap_or(0.0);
                b.smooth = (v * 10.0).round().clamp(0.0, 255.0) as u8;
                true
            },
        ));
    }
    if kind != Kind::Text {
        main.push(number(
            picked,
            "New value every (seconds)",
            "At most; the BMS is read once a second",
            "0.1",
            |b| format!("{}", f64::from(b.every) / 10.0),
            |b, s| {
                let v = s.parse::<f64>().unwrap_or(0.5);
                b.every = (v * 10.0).round().clamp(1.0, 255.0) as u8;
                true
            },
        ));
    }

    let mut switches = Vec::new();
    if !matches!(kind, Kind::Status | Kind::Text) {
        switches.push(switch(picked, "Label", |b| b.label, |b, v| b.label = v));
        if kind != Kind::Value {
            switches.push(switch(picked, "Number", |b| b.value, |b, v| b.value = v));
        }
        switches.push(switch(picked, "Unit", |b| b.unit, |b, v| b.unit = v));
        if metric.signed() && kind.has_metric() {
            switches.push(switch(
                picked,
                "Without sign",
                |b| b.absolute,
                |b, v| b.absolute = v,
            ));
        }
    }
    if kind == Kind::Graph {
        switches.push(switch(
            picked,
            "Grid and scale",
            |b| b.scale,
            |b, v| b.scale = v,
        ));
    }
    if kind != Kind::Status {
        switches.push(switch(picked, "Bold", |b| b.bold, |b, v| b.bold = v));
    }
    let card = if color { "On a card" } else { "Frame" };
    switches.push(switch(picked, card, |b| b.card, |b, v| b.card = v));

    let scale = kind.has_range().then(|| {
        let auto = match kind {
            Kind::Graph | Kind::Cells => "Follows the values",
            _ => "Usual for this value",
        };
        let bounds = ranged.then(|| {
            view! {
                {(!delta).then(|| number(picked, with_unit("From"), "", "any",
                    move |b| b.range.map(|r| to_units(metric, r.0)).unwrap_or_default(),
                    move |b, s| from_units(metric, s).zip(b.range).map(|(v, r)| b.range = Some((v, r.1))).is_some()))}
                {number(picked, with_unit(if delta { "Up and down to" } else { "To" }), "", "any",
                    move |b| b.range.map(|r| to_units(metric, r.1)).unwrap_or_default(),
                    move |b, s| from_units(metric, s).zip(b.range).map(|(v, r)| b.range = Some((r.0, v))).is_some())}
            }
        });
        view! {
            <h4>"Scale"</h4>
            <div class="fields">
                {choice(picked, "Range", vec![(false, auto.into()), (true, "Fixed".into())],
                    |b| b.range.is_some(),
                    move |b, fixed| b.range = fixed.then(|| metric.range()))}
                {bounds}
            </div>
        }
    });

    // An OLED has one color; there a "red" value inverts its block.
    let colors = (kind != Kind::Status && (color || kind.has_metric() || kind == Kind::Battery))
        .then(|| {
            let base = color.then(|| {
                ink_field(
                    if stops > 0 { "Below the first step" } else { "Color" },
                    move || picked.get(|b| b.ink),
                    move |i| picked.set(|b| b.ink = i),
                )
            });
            let steps = (0..stops).map(|i| {
                let from = number(
                    picked,
                    with_unit("From"),
                    "",
                    "any",
                    move |b| {
                        let s = b.stops.get(i);
                        s.map(|s| to_units(metric, s.from)).unwrap_or_default()
                    },
                    move |b, s| {
                        let (Some(v), Some(stop)) = (from_units(metric, s), b.stops.get_mut(i))
                        else {
                            return false;
                        };
                        stop.from = v;
                        sort_stops(b);
                        true
                    },
                );
                let ink = ink_field(
                    if color { "Color" } else { "Color (red inverts the block)" },
                    move || picked.get(|b| b.stops.get(i).map(|s| s.ink)).flatten(),
                    move |ink| {
                        picked.set(|b| {
                            if let Some(s) = b.stops.get_mut(i) {
                                s.ink = ink;
                            }
                        });
                    },
                );
                view! {
                    <div class="osd-stop">
                        {from}
                        {ink}
                        <button class="btn quiet" type="button" aria-label="Remove this color step"
                            on:click=move |_| picked.set(|b| if i < b.stops.len() { b.stops.remove(i); })
                        >{icon("x")}</button>
                    </div>
                }
            });
            let steps = steps.collect_view();
            let full = stops >= MAX_STOPS;
            view! {
                <h4>"Colors by value"</h4>
                {base}
                {(kind != Kind::Text).then(|| view! {
                    {steps}
                    <div class="toolbar">
                        <button class="btn" type="button" disabled=full
                            on:click=move |_| picked.set(|b| { let s = next_stop(b); let _ = b.stops.push(s); })
                        >{icon("plus")}"Add a color step"</button>
                        {(color && stops > 1).then(|| switch(picked, "Blend between steps", |b| b.blend, |b, v| b.blend = v))}
                    </div>
                })}
            }
        });

    let cell = |get: fn(&mut Block) -> &mut u8| {
        move |b: &mut Block, s: &str| match s.parse() {
            Ok(v) => {
                *get(b) = v;
                true
            }
            Err(_) => false,
        }
    };
    view! {
        <div class="fields">{main}</div>
        <div class="osd-switches">{switches}</div>
        {scale}
        {colors}
        <h4>"Place on the grid"</h4>
        <div class="fields osd-place">
            {number(picked, "Column", "", "1", |b| b.x.to_string(), cell(|b| &mut b.x))}
            {number(picked, "Row", "", "1", |b| b.y.to_string(), cell(|b| &mut b.y))}
            {number(picked, "Width", "", "1", |b| b.w.to_string(), cell(|b| &mut b.w))}
            {number(picked, "Height", "", "1", |b| b.h.to_string(), cell(|b| &mut b.h))}
        </div>
    }
    .into_any()
}

/// Colors and units for the whole display.
#[component]
fn ThemeFields(screen: Screen) -> impl IntoView {
    let theme = Memo::new(move |_| {
        screen
            .layout
            .with(|l| l.as_ref().map(|l| l.theme))
            .unwrap_or_default()
    });
    let set = move |f: &dyn Fn(&mut Theme)| {
        screen.edit(|l| f(&mut l.theme));
    };
    let color = Memo::new(move |_| screen.panel().is_some_and(|p| p.color));
    let pick = |ev: &web_sys::Event| Rgb::parse(event_target_value(ev).trim_start_matches('#'));
    view! {
        <div class="osd-group">
            <h3>"Whole display"</h3>
            <div class="fields">
                <div class="field">
                    <span>"Mode"</span>
                    <div class="segmented" role="group" aria-label="Mode">
                        <button class="segment" type="button" aria-pressed=move || (!theme.get().light).to_string() on:click=move |_| set(&|t| t.light = false)>"Dark"</button>
                        <button class="segment" type="button" aria-pressed=move || theme.get().light.to_string() on:click=move |_| set(&|t| t.light = true)>"Light"</button>
                    </div>
                </div>
                <div class="field">
                    <span>"Temperatures"</span>
                    <div class="segmented" role="group" aria-label="Temperatures">
                        <button class="segment" type="button" aria-pressed=move || (!theme.get().fahrenheit).to_string() on:click=move |_| set(&|t| t.fahrenheit = false)>"°C"</button>
                        <button class="segment" type="button" aria-pressed=move || theme.get().fahrenheit.to_string() on:click=move |_| set(&|t| t.fahrenheit = true)>"°F"</button>
                    </div>
                </div>
                <Show when=move || color.get()>
                    <label class="field">
                        <span>"Accent color"</span>
                        <input
                            type="color"
                            prop:value=move || hex(theme.get().accent)
                            on:change=move |ev| if let Some(c) = pick(&ev) { set(&|t| t.accent = c) }
                        />
                    </label>
                    <div class="field">
                        <span>"Background"</span>
                        <div class="osd-ink">
                            <select aria-label="Background" on:change=move |ev| {
                                let own = event_target_value(&ev) == "own";
                                set(&|t| t.background = own.then(|| t.palette().ground));
                            }>
                                <option value="" selected=move || theme.get().background.is_none()>"From the mode"</option>
                                <option value="own" selected=move || theme.get().background.is_some()>"Custom"</option>
                            </select>
                            <input
                                type="color"
                                aria-label="Background color"
                                hidden=move || theme.get().background.is_none()
                                prop:value=move || theme.get().background.map(hex).unwrap_or_default()
                                on:change=move |ev| if let Some(c) = pick(&ev) { set(&|t| t.background = Some(c)) }
                            />
                        </div>
                    </div>
                </Show>
            </div>
            <p class="hint">{format!("Up to {MAX_BLOCKS} blocks. Only {MAX_GRAPHS} graphs can have their own time span.")}</p>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::fits;
    use bms_display::defaults;
    use bms_display::panel::PANELS;

    #[test]
    fn dragging_stays_on_the_grid() {
        let b = Block {
            x: 4,
            y: 2,
            w: 10,
            h: 5,
            ..Block::default()
        };
        let at = |b: Block| (b.x, b.y, b.w, b.h);
        assert_eq!(at(dragged(&b, false, 3, -1, (71, 19))), (7, 1, 10, 5));
        assert_eq!(at(dragged(&b, false, -99, 99, (71, 19))), (0, 14, 10, 5));
        assert_eq!(at(dragged(&b, true, 99, -99, (71, 19))), (4, 2, 67, 1));
    }

    #[test]
    fn undo_takes_a_drag_back_at_once() {
        let mut p = Past::default();
        let at = |x: u8| {
            let mut l = defaults::layout(284, 76, true, false);
            l.blocks.first_mut().unwrap().x = x;
            l
        };
        p.saw(&at(0), false);
        assert!(p.step(true).is_none(), "nothing changed yet");
        p.saw(&at(1), false);
        for x in 2..6 {
            p.saw(&at(x), true);
        }
        // Seen again by the page, once the pointer is up.
        p.saw(&at(5), false);
        assert_eq!(p.step(true), Some(at(1)));
        p.saw(&at(1), false);
        assert_eq!(p.step(false), Some(at(5)));
        assert_eq!(p.step(true), Some(at(1)));
        assert_eq!(p.step(true), Some(at(0)));
        assert!(p.step(true).is_none());
        // A new change can't be mixed with undone ones.
        p.saw(&at(9), false);
        assert!(p.step(false).is_none());
    }

    #[test]
    fn undo_keeps_a_limited_past() {
        let mut p = Past::default();
        for x in 0..200 {
            let mut l = Layout::default();
            l.theme.accent = Rgb(x);
            p.saw(&l, false);
        }
        assert_eq!(p.undo.len(), MAX_UNDO);
    }

    /// Every kind can be added to every display's default layout.
    #[test]
    fn new_blocks_fit_every_display() {
        for p in PANELS {
            for rotation in 0..2 {
                let (w, h) = p.size(rotation);
                for kind in Kind::ALL {
                    let mut l = defaults::layout(w, h, p.color, p.round);
                    let b = new_block(kind, &l, grid(w, h));
                    l.blocks.push(b).unwrap();
                    assert!(fits(&l, w, h, p.color), "{} {kind:?}", p.id);
                }
            }
        }
    }

    #[test]
    fn units_go_both_ways() {
        for (m, v, text) in [
            (Metric::Current, -18_400, "-18.4"),
            (Metric::CellAvg, 3_275, "3.275"),
            (Metric::TimeLeft, 5_400, "1.5"),
            (Metric::Soc, 20_000, "20"),
        ] {
            assert_eq!(to_units(m, v), text);
            assert_eq!(from_units(m, text), Some(v));
        }
        assert_eq!(from_units(Metric::Soc, "x"), None);
        assert_eq!(from_units(Metric::Soc, "1e300"), None);
        assert_eq!(from_units(Metric::Soc, "NaN"), None);
    }

    #[test]
    fn color_steps_come_in_order() {
        let mut b = Block::default();
        for _ in 0..MAX_STOPS {
            let s = next_stop(&b);
            b.stops.push(s).unwrap();
        }
        assert!(b.is_valid((71, 19)));
        b.stops[0].from = i32::MAX;
        sort_stops(&mut b);
        assert!(b.is_valid((71, 19)));
        assert_eq!(b.stops[3].ink, Ink::Good);
    }

    #[test]
    fn draws_the_preview() {
        let l = defaults::layout(284, 76, true, false);
        let mut e = Engine::new(284, 76, true, l);
        e.rehearse(sample);
        e.tick(0, Some(&sample(0)));
        let px = pixels(&e);
        assert_eq!(px.len(), 284 * 76 * 4);
        let first = px.get(..4).unwrap();
        assert!(px.chunks(4).any(|p| p != first));
    }
}
