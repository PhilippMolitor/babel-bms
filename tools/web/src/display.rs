//! The display: which one is connected, its pins, how it sits, and its layout
//! (`editor.rs`).

use bms_console::{DisplayState, DisplayUpdate};
use bms_display::panel::{PANELS, Panel, PanelSettings};
use board_pins::{Board, BuiltIn, Feature, Wiring};
use leptos::prelude::*;

use crate::editor::Editor;
use crate::number::typed_up_to;
use crate::pinmap::Draft;
use crate::screen::state_text;
use crate::setup::{Actions, Ctx, Info, Power, RESTARTS, Slots, pin_list};
use crate::state::Ui;
use crate::view::{Tone, icon};

/// How a display is usually wired: LCDs have only SPI, OLEDs mostly come
/// with I²C.
pub(crate) fn wiring_for(panel: Option<&Panel>, saved: Option<Wiring>) -> Wiring {
    match panel {
        Some(p) if p.color => Wiring::Spi,
        Some(_) => saved.unwrap_or(Wiring::I2c),
        None => saved.unwrap_or(Wiring::Spi),
    }
}

pub(crate) fn display_info(ui: Ui) -> Info {
    if pin_list(ui, Feature::Display).is_none() {
        return Info::Off(match ui.built_in(Feature::Display) {
            Some(_) => "Shows your pack on the board's display.".into(),
            None => "Shows your pack on a small OLED or color LCD. Needs 2 to 6 pins.".into(),
        });
    }
    let Some(panel) = ui.screen.panel() else {
        return Info::On(Tone::Warn, "Choose which display it is".into());
    };
    // Between saving its pins and the restart, the board still has none.
    if ui.restarting.get() {
        return Info::On(Tone::Busy, format!("Restarting, {}", panel.name));
    }
    let state = ui.screen.status.with(|s| s.as_ref().map(|s| s.state));
    let (tone, title, _) = state_text(state.unwrap_or(DisplayState::Off));
    Info::On(tone, format!("{title}, {}", panel.name))
}

pub(crate) fn display_power(ctx: Ctx) -> Power {
    // A display on the board is known, with its pins: nothing to choose.
    let first = ctx.board.built_in(Feature::Display).is_none();
    Power {
        first: Signal::stored(first.then_some("Choose your display and its pins")),
        on: Callback::new(move |()| ctx.flip(ctx.save_pins())),
        ..Power::pins(ctx, Feature::Display, "")
    }
}

/// The two halves of the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    Layout,
    Hardware,
}

/// Which half shows. Once the display is set up, the page opens on the layout.
#[derive(Clone, Copy)]
pub(crate) struct Views {
    picked: RwSignal<View>,
    /// There is a layout to edit: the display is chosen and has its pins.
    ready: Memo<bool>,
}

impl Views {
    pub(crate) fn new(ui: Ui) -> Self {
        Self {
            picked: RwSignal::new(View::Layout),
            ready: Memo::new(move |_| {
                pin_list(ui, Feature::Display).is_some() && ui.screen.panel().is_some()
            }),
        }
    }

    pub(crate) fn layout(self) -> bool {
        self.ready.get() && self.picked.get() == View::Layout
    }
}

#[component]
pub(crate) fn DisplayForm(ctx: Ctx, views: Views) -> impl IntoView {
    let ui = ctx.ui;
    let screen = ui.screen;
    let panel = Memo::new(move |_| screen.panel());
    let on = Memo::new(move |_| pin_list(ui, Feature::Display).is_some());
    let read = Memo::new(move |_| screen.layout.with(Option::is_some));
    // What to do when it doesn't run; the heading says that it does.
    let problem = move || {
        let state = screen.status.with(|s| s.as_ref().map(|s| s.state));
        let state = state.filter(|s| {
            matches!(s, DisplayState::NoPins | DisplayState::Failed)
                && views.ready.get()
                && !ui.restarting.get()
        });
        state.map(|s| {
            let (tone, title, detail) = state_text(s);
            view! {
                <p class=format!("status {}", tone.class())>{icon("alert")}<span>{title} ". " {detail}</span></p>
            }
        })
    };
    let options = move |color: bool| {
        let fitting = PANELS.iter().filter(move |p| p.color == color);
        fitting
            .map(|p| {
                view! { <option value=p.id selected=move || panel.get() == Some(p)>{p.name}</option> }
            })
            .collect_view()
    };
    let pins = move || ui.pins.get_untracked().map(|p| p.pins).unwrap_or_default();
    let wiring = Memo::new(move |_| ctx.draft.get().map(|d| d.wiring));
    let wire = move |w: Wiring| {
        if wiring.get_untracked() != Some(w) {
            ctx.draft.set(Some(Draft::new(w, ctx.board, &pins())));
        }
    };
    let segment = move |w: Wiring, label: &'static str| {
        view! {
            <button type="button" class="segment" aria-pressed=move || (wiring.get() == Some(w)).to_string()
                on:click=move |_| wire(w)>{label}</button>
        }
    };
    // The board has its display: there is none to choose, and no way to wire it.
    let built_in = ctx.board.built_in(Feature::Display).is_some();
    let half = move |v: View, label: &'static str| {
        view! {
            <button type="button" class="segment"
                aria-pressed=move || (views.layout() == (v == View::Layout)).to_string()
                on:click=move |_| views.picked.set(v)>{label}</button>
        }
    };
    view! {
        <Show when=move || views.ready.get()>
            <div class="segmented" role="group" aria-label="Display settings">
                {half(View::Layout, "Layout")}
                {half(View::Hardware, if built_in { "Display" } else { "Display and pins" })}
            </div>
        </Show>
        {problem}
        <div class="half" hidden=move || views.layout()>
        {(!built_in).then(|| view! { <label class="field">
            <span>"Your display"</span>
            <select disabled=move || ctx.saving() on:change=move |ev| {
                let Some(chosen) = Panel::find(&event_target_value(&ev)) else {
                    return;
                };
                screen.set_panel(DisplayUpdate { panel: Some(Some(chosen)), ..DisplayUpdate::default() });
                wire(wiring_for(Some(chosen), pins().get(Feature::Display).map(|w| w.wiring())));
            }>
                <option value="" disabled=true selected=move || panel.get().is_none()>"Choose yours"</option>
                <optgroup label="Color LCD">{options(true)}</optgroup>
                <optgroup label="Monochrome OLED">{options(false)}</optgroup>
            </select>
        </label> })}
        {move || panel.get().map(|p| view! {
            {(!p.color && !built_in).then(|| view! {
                <h3>"Connection"</h3>
                <p class="hint">"A module with four pins uses I²C, one with six or more uses SPI."</p>
                <div class="segmented" role="group" aria-label="Display connection">
                    {segment(Wiring::I2c, "I²C")}
                    {segment(Wiring::Spi, "SPI")}
                </div>
            })}
            <Slots ctx=ctx />
        })}
        // A display on the board has nothing to save: its switch is all of it.
        {(!built_in).then(|| view! {
            <Actions
                ctx=ctx
                on=on
                changed=Signal::derive(move || ctx.pins_changed())
                ready=Signal::derive(move || panel.get().is_some() && ctx.pins_ready())
                save=move |()| ctx.run(ctx.save_pins())
                note=RESTARTS
            />
        })}
        {move || panel.get().filter(|_| on.get()).map(|p| view! {
            <section class="part">
                <h3>"Picture"</h3>
                <p class="hint">"Changes here show on the display at once."</p>
                <PanelFields ui=ui board=ctx.board panel=p />
            </section>
        })}
        </div>
        <div class="half" hidden=move || !views.layout()>
        {move || panel.get().map(|_| view! {
            <div class="osd-box">
                <Show
                    when=move || read.get()
                    fallback=|| view! {
                        <div class="skeleton" aria-label="Reading the layout">
                            <i style="width:100%;height:12rem"></i><i style="width:40%"></i>
                        </div>
                    }
                >
                    <Editor ui=ui />
                </Show>
            </div>
        })}
        </div>
    }
}

/// The board turns the offset together with the picture.
const OFFSET_HINT: &str = "For the display before it is turned";

/// `auto`, on or off, as a select has it.
fn from_choice(v: &str) -> Option<bool> {
    match v {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

/// How the chosen display sits, and what differs on this module.
#[component]
fn PanelFields(ui: Ui, board: &'static Board, panel: &'static Panel) -> impl IntoView {
    let screen = ui.screen;
    let built_in = board.built_in(Feature::Display);
    // The way round it is usually mounted, or is on this board.
    let usual = built_in.and_then(|b| b.panel());
    let usual = usual.map_or(panel.rotation, |p| p.rotation);
    // An OLED dims by itself, an LCD by its backlight's pin.
    let dims = !panel.color || built_in.is_none_or(BuiltIn::has_backlight);
    let settings = Memo::new(move |_| {
        screen
            .status
            .with(|s| s.as_ref().map(|s| s.settings.clone()))
            .unwrap_or_default()
    });
    let set = move |u: DisplayUpdate| screen.set_panel(u);
    let none = DisplayUpdate::default;
    let choice = move |label: &'static str,
                       names: [&'static str; 3],
                       get: fn(&PanelSettings) -> Option<bool>,
                       update: fn(Option<bool>) -> DisplayUpdate| {
        view! {
            <label class="field">
                <span>{label}</span>
                <select on:change=move |ev| set(update(from_choice(&event_target_value(&ev))))>
                    {["", "0", "1"].into_iter().zip(names).map(|(v, name)| view! {
                        <option value=v selected=move || settings.with(get) == from_choice(v)>{name}</option>
                    }).collect_view()}
                </select>
            </label>
        }
    };
    let offset = move |x: Option<u8>, y: Option<u8>| {
        let now = settings.with_untracked(|s| s.offset);
        let next = match (x, y) {
            (None, None) => None,
            _ => {
                let (ox, oy) = now.unwrap_or_default();
                Some((x.unwrap_or(ox), y.unwrap_or(oy)))
            }
        };
        set(DisplayUpdate {
            offset: Some(next),
            ..none()
        });
    };
    view! {
        <div class="fields">
            <label class="field">
                <span>"Orientation"</span>
                <select on:change=move |ev| if let Ok(r) = event_target_value(&ev).parse() {
                    set(DisplayUpdate { rotation: Some(r), ..none() });
                }>
                    {(0..4u8).map(|r| {
                        let (w, h) = panel.size(r);
                        let turned = if (r + 4 - usual) % 4 >= 2 { ", turned over" } else { "" };
                        view! {
                            <option value=r.to_string() selected=move || settings.with(|s| s.rotation) == r>{format!("{w} × {h}{turned}")}</option>
                        }
                    }).collect_view()}
                </select>
            </label>
            {dims.then(|| view! { <label class="field">
                <span>{move || format!("Brightness: {} %", settings.with(|s| s.brightness))}</span>
                <input
                    type="range"
                    min="0"
                    max="100"
                    step="5"
                    prop:value=move || settings.with(|s| s.brightness).to_string()
                    on:change=move |ev| if let Ok(b) = event_target_value(&ev).parse() {
                        set(DisplayUpdate { brightness: Some(b), ..none() });
                    }
                />
                {(panel.color && built_in.is_none()).then(|| view! { <small>"Needs the backlight pin wired to the board"</small> })}
            </label> })}
        </div>
        // What a built-in display needs is known (`Board::panel`).
        {built_in.is_none().then(|| view! { <details class="osd-more">
            <summary>"Fix wrong colors or a shifted picture"</summary>
            <p class="hint">{icon("info")}"Modules sold under the same name differ. The usual settings of this display are the automatic ones."</p>
            <div class="fields">
                {choice("Inverted colors", ["Automatic", "No", "Yes"], |s| s.invert,
                    |v| DisplayUpdate { invert: Some(v), ..DisplayUpdate::default() })}
                {panel.color.then(|| view! {
                    {choice("Red and blue", ["Automatic", "Red first", "Blue first"], |s| s.bgr,
                        |v| DisplayUpdate { bgr: Some(v), ..DisplayUpdate::default() })}
                    <label class="field">
                        <span>"First column"</span>
                        <input type="number" class="num" min="0" max="255" placeholder="auto"
                            prop:value=move || settings.with(|s| s.offset.map(|o| o.0.to_string())).unwrap_or_default()
                            on:change=move |ev| offset(typed_up_to(&ev, u8::MAX), None) />
                        <small>{OFFSET_HINT}</small>
                    </label>
                    <label class="field">
                        <span>"First row"</span>
                        <input type="number" class="num" min="0" max="255" placeholder="auto"
                            prop:value=move || settings.with(|s| s.offset.map(|o| o.1.to_string())).unwrap_or_default()
                            on:change=move |ev| offset(None, typed_up_to(&ev, u8::MAX)) />
                        <small>{OFFSET_HINT}</small>
                    </label>
                })}
                <label class="field">
                    <span>"SPI clock (MHz)"</span>
                    <input type="number" class="num" min="1" max=PanelSettings::MAX_MHZ.to_string() placeholder=panel.mhz.to_string()
                        prop:value=move || settings.with(|s| if s.mhz > 0 { s.mhz.to_string() } else { String::new() })
                        on:change=move |ev| set(DisplayUpdate {
                            mhz: Some(typed_up_to(&ev, PanelSettings::MAX_MHZ).unwrap_or(0)),
                            ..none()
                        }) />
                    <small>"Lower it if the picture flickers"</small>
                </label>
                {(!panel.color).then(|| view! {
                    <label class="field">
                        <span>"I²C address"</span>
                        <select on:change=move |ev| if let Ok(a) = event_target_value(&ev).parse() {
                            set(DisplayUpdate { address: Some(a), ..none() });
                        }>
                            {[0x3Cu8, 0x3D].map(|a| view! {
                                <option value=a.to_string() selected=move || settings.with(|s| s.address) == a>{format!("0x{a:02X}")}</option>
                            }).collect_view()}
                        </select>
                    </label>
                })}
            </div>
            {panel.color.then(|| view! {
                <label class="check">
                    <input type="checkbox" class="switch"
                        prop:checked=move || settings.with(|s| s.mirror)
                        on:change=move |ev| set(DisplayUpdate { mirror: Some(event_target_checked(&ev)), ..none() }) />
                    "Mirror the picture"
                </label>
                <label class="check">
                    <input type="checkbox" class="switch"
                        prop:checked=move || settings.with(|s| s.backlight_low)
                        on:change=move |ev| set(DisplayUpdate { backlight_low: Some(event_target_checked(&ev)), ..none() }) />
                    "The backlight lights up when its pin is low"
                </label>
            })}
        </details> })}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wires_a_display_the_way_it_is_sold() {
        let lcd = Panel::find("st7789-284x76");
        let oled = Panel::find("ssd1306-128x64");
        assert!(lcd.is_some() && oled.is_some());
        // An LCD has no I²C, also when the last display did.
        assert_eq!(wiring_for(lcd, Some(Wiring::I2c)), Wiring::Spi);
        assert_eq!(wiring_for(oled, None), Wiring::I2c);
        assert_eq!(wiring_for(oled, Some(Wiring::Spi)), Wiring::Spi);
        assert_eq!(wiring_for(None, Some(Wiring::I2c)), Wiring::I2c);
    }
}
