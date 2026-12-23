//! The display tab: which display is connected and how it sits, and its
//! layout (`editor.rs`).

use bms_console::DisplayUpdate;
use bms_display::panel::{PANELS, Panel, PanelSettings};
use leptos::prelude::*;

use crate::editor::Editor;
use crate::screen::state_text;
use crate::state::Ui;
use crate::view::icon;

#[component]
pub(crate) fn DisplayPanel(ui: Ui) -> impl IntoView {
    let screen = ui.screen;
    let panel = Memo::new(move |_| screen.panel());
    let ready = Memo::new(move |_| screen.layout.with(Option::is_some));
    let state = move || {
        screen.status.with(|s| s.as_ref().map(|s| s.state)).map(|s| {
            let (tone, title, detail) = state_text(s);
            view! {
                <div class="row">
                    <span class="row-label">"Display"</span>
                    <span class="row-value">
                        <span class=format!("state {}", tone.class())><i class="dot"></i>{title}</span>
                        <span class="muted-text">" " {detail}</span>
                    </span>
                </div>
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
    view! {
        <section class="section">
            <div class="section-head">
                <h2>"Display"</h2>
                <p>"A small screen on the board that shows your pack: a color LCD on SPI, or an OLED on I²C or SPI. Changes here apply at once."</p>
            </div>
            <div class="section-body">
                {state}
                <label class="field">
                    <span>"Connected display"</span>
                    <select on:change=move |ev| {
                        let chosen = Panel::find(&event_target_value(&ev));
                        screen.set_panel(DisplayUpdate { panel: Some(chosen), ..DisplayUpdate::default() });
                    }>
                        <option value="" selected=move || panel.get().is_none()>"None"</option>
                        <optgroup label="Color LCD">{options(true)}</optgroup>
                        <optgroup label="Monochrome OLED">{options(false)}</optgroup>
                    </select>
                </label>
                {move || panel.get().map(|p| view! { <PanelFields ui=ui panel=p /> })}
            </div>
        </section>
        <Show when=move || panel.get().is_some()>
            <section class="section stacked">
                <div class="section-head">
                    <h2>"Layout"</h2>
                    <p>"This is what the display shows, pixel by pixel. Move the blocks around, and pick one to change it."</p>
                </div>
                <div class="section-body">
                    <Show
                        when=move || ready.get()
                        fallback=|| view! {
                            <div class="skeleton" aria-label="Reading the layout">
                                <i style="width:100%;height:12rem"></i><i style="width:40%"></i>
                            </div>
                        }
                    >
                        <Editor ui=ui />
                    </Show>
                </div>
            </section>
        </Show>
    }
}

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
fn PanelFields(ui: Ui, panel: &'static Panel) -> impl IntoView {
    let screen = ui.screen;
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
                        // The way round it is usually mounted, and upside down from there.
                        let turned = if (r + 4 - panel.rotation) % 4 >= 2 { ", turned over" } else { "" };
                        view! {
                            <option value=r.to_string() selected=move || settings.with(|s| s.rotation) == r>{format!("{w} × {h}{turned}")}</option>
                        }
                    }).collect_view()}
                </select>
            </label>
            <label class="field">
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
                {panel.color.then(|| view! { <small>"Needs the backlight pin wired to the board"</small> })}
            </label>
        </div>
        <details class="osd-more">
            <summary>"Wrong colors, a shifted picture, or nothing at all?"</summary>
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
                            on:change=move |ev| offset(event_target_value(&ev).parse().ok(), None) />
                    </label>
                    <label class="field">
                        <span>"First row"</span>
                        <input type="number" class="num" min="0" max="255" placeholder="auto"
                            prop:value=move || settings.with(|s| s.offset.map(|o| o.1.to_string())).unwrap_or_default()
                            on:change=move |ev| offset(None, event_target_value(&ev).parse().ok()) />
                    </label>
                })}
                <label class="field">
                    <span>"SPI clock (MHz)"</span>
                    <input type="number" class="num" min="1" max=PanelSettings::MAX_MHZ.to_string() placeholder=panel.mhz.to_string()
                        prop:value=move || settings.with(|s| if s.mhz > 0 { s.mhz.to_string() } else { String::new() })
                        on:change=move |ev| set(DisplayUpdate {
                            mhz: Some(event_target_value(&ev).parse().unwrap_or(0).min(PanelSettings::MAX_MHZ)),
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
        </details>
    }
}
