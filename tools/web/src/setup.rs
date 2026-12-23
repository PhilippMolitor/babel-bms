//! The Setup tab: every feature the board has, each off until switched on
//! here, next to a map of the board's pins.
//!
//! A row opens a panel with what the feature needs. Saving sends the
//! feature's settings, then its pins (`PINS`); the board restarts when it
//! has to hand out new pins, and the page waits for it.

use std::future::Future;

use bms_console::{Command, LinkState};
use board_pins::{Board, Feature, PinsUpdate, Wiring};
use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::JsCast;

use crate::board::send;
use crate::can::{CanForm, can_info};
use crate::computer::{ComputerForm, computer_info};
use crate::link::{UartForm, uart_info};
use crate::onboard::{Hotspot, hotspot_info};
use crate::pairing::{BluetoothPanel, bluetooth_info};
use crate::pinmap::{Draft, PinMap, PinSlots};
use crate::relay::{RelayForm, relay_info};
use crate::settings::Tab;
use crate::state::Ui;
use crate::view::{Tone, icon};

/// A row of the Setup tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Row {
    Bluetooth,
    Uart,
    Computer,
    Can,
    Display,
    PhoneApp,
    Light,
    Hotspot,
    Log,
}

impl Row {
    fn id(self) -> &'static str {
        match self {
            Row::Bluetooth => "bluetooth",
            Row::Uart => "uart",
            Row::Computer => "computer",
            Row::Can => "can",
            Row::Display => "display",
            Row::PhoneApp => "phone-app",
            Row::Light => "light",
            Row::Hotspot => "hotspot",
            Row::Log => "log",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Row::Bluetooth => "Bluetooth",
            Row::Uart => "Wired UART",
            Row::Computer => "This computer",
            Row::Can => "VESC motor controller",
            Row::Display => "Display",
            Row::PhoneApp => "The BMS's phone app",
            Row::Light => "Status light",
            Row::Hotspot => "WiFi hotspot",
            Row::Log => "Debug log on a pin",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Row::Bluetooth => "bluetooth",
            Row::Uart => "plug",
            Row::Computer => "laptop",
            Row::Can => "bus",
            Row::Display => "display",
            Row::PhoneApp => "phone",
            Row::Light => "light",
            Row::Hotspot => "wifi",
            Row::Log => "terminal",
        }
    }

    /// The pins it needs, if any. A display starts out on SPI.
    fn feature(self) -> Option<(Feature, Wiring)> {
        match self {
            Row::Uart => Some((Feature::Uart, Wiring::Uart)),
            Row::Can => Some((Feature::Can, Wiring::Can)),
            Row::Display => Some((Feature::Display, Wiring::Spi)),
            Row::Log => Some((Feature::Log, Wiring::Log)),
            _ => None,
        }
    }
}

/// What a row says about its feature.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Info {
    /// What it would do.
    Off(String),
    On(Tone, String),
    /// Can't be switched on, and why.
    Unavailable(&'static str),
}

impl Info {
    pub(crate) fn is_on(&self) -> bool {
        matches!(self, Info::On(..))
    }
}

/// What the buttons of an open panel are doing.
#[derive(Debug, Clone, PartialEq)]
enum Work {
    Idle,
    Saving,
    Failed(String),
}

/// What the open panel works with.
#[derive(Clone, Copy)]
pub(crate) struct Ctx {
    pub(crate) ui: Ui,
    pub(crate) board: &'static Board,
    pub(crate) draft: RwSignal<Option<Draft>>,
    /// The pin last tapped on the map.
    seen: RwSignal<Option<u8>>,
    work: RwSignal<Work>,
}

impl Ctx {
    pub(crate) fn saving(self) -> bool {
        self.work.get() == Work::Saving
    }

    /// Closes the panel; the keyboard goes back to the row's button.
    fn close(self) {
        let Some(row) = self.ui.open.get_untracked() else {
            return;
        };
        self.ui.open.set(None);
        if let Some(el) = document()
            .get_element_by_id(&format!("open-{}", row.id()))
            .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
        {
            let _ = el.focus();
        }
    }

    /// Runs a save; closes the panel when it worked, else says why not.
    pub(crate) fn run(self, save: impl Future<Output = Result<(), String>> + 'static) {
        self.work.set(Work::Saving);
        spawn_local(async move {
            match save.await {
                Ok(()) => {
                    self.work.set(Work::Idle);
                    self.close();
                }
                Err(e) => self.work.set(Work::Failed(e)),
            }
        });
    }

    /// Gives the feature being set up its chosen pins.
    pub(crate) async fn save_pins(self) -> Result<(), String> {
        let wires = self
            .draft
            .get_untracked()
            .and_then(|d| d.wires())
            .ok_or("Choose a pin for every wire first.")?;
        self.ui.change_pins(PinsUpdate::assign(wires)).await
    }

    /// Whether the chosen pins differ from the ones in use.
    pub(crate) fn pins_changed(self) -> bool {
        let wires = self.draft.get().and_then(|d| d.wires());
        let now = |f| self.ui.pins.get().and_then(|p| p.pins.get(f));
        wires.is_some_and(|w| now(w.wiring().feature()) != Some(w))
    }

    /// Whether every wire has the pin it needs.
    pub(crate) fn pins_ready(self) -> bool {
        self.draft.get().is_some_and(|d| d.wires().is_some())
    }

    /// Switches a feature with pins off, by taking them away.
    pub(crate) fn turn_off(self, f: Feature) {
        self.run(self.ui.change_pins(PinsUpdate::off(f)));
    }
}

/// The pins of a feature that has some, for its row: `GPIO4, GPIO5`.
pub(crate) fn pin_list(ui: Ui, f: Feature) -> Option<String> {
    let wires = ui.pins.get()?.pins.get(f)?;
    let pins: Vec<_> = wires.iter().map(|(g, _)| format!("GPIO{g}")).collect();
    Some(pins.join(", "))
}

pub(crate) const RESTARTS: &str = "The board restarts to apply this, about 3 seconds.";

/// The buttons under a panel's settings.
#[component]
pub(crate) fn Actions(
    ctx: Ctx,
    /// The feature is on: "Save" and "Turn off" instead of "Turn on".
    #[prop(into)]
    on: Signal<bool>,
    /// What the button says while the feature is off.
    #[prop(into, default = "Turn on".into())]
    start: Signal<&'static str>,
    #[prop(into, default = true.into())] ready: Signal<bool>,
    #[prop(into)] save: Callback<()>,
    #[prop(into, optional)] off: Option<Callback<()>>,
    /// Said below, such as that the board restarts.
    #[prop(into, default = "".into())]
    note: Signal<&'static str>,
) -> impl IntoView {
    let ui = ctx.ui;
    view! {
        {move || match ctx.work.get() {
            Work::Failed(e) => Some(view! { <p class="status bad" role="alert">{icon("alert")}<span>{e}</span></p> }),
            _ => None,
        }}
        <div class="actions">
            <button type="button" class="btn primary" disabled=move || ctx.saving() || !ready.get()
                on:click=move |_| save.run(())>
                {move || if ui.restarting.get() {
                    "Restarting the board…"
                } else if ctx.saving() {
                    "Saving…"
                } else if on.get() {
                    "Save"
                } else {
                    start.get()
                }}
            </button>
            <button type="button" class="btn quiet" disabled=move || ctx.saving() on:click=move |_| ctx.close()>"Cancel"</button>
            {off.map(|off| view! {
                <Show when=move || on.get()>
                    <button type="button" class="btn quiet" disabled=move || ctx.saving() on:click=move |_| off.run(())>"Turn off"</button>
                </Show>
            })}
        </div>
        {move || (!note.get().is_empty()).then(|| view! { <p class="hint">{note.get()}</p> })}
    }
}

fn log_info(ui: Ui) -> Info {
    match pin_list(ui, Feature::Log) {
        Some(p) => Info::On(Tone::Good, format!("On · {p}")),
        None => Info::Off("For a serial adapter. The Log tab works without it. 1 pin.".into()),
    }
}

#[component]
fn LogForm(ctx: Ctx) -> impl IntoView {
    let save = move |()| ctx.run(ctx.save_pins());
    view! {
        <PinSlots ui=ctx.ui board=ctx.board draft=ctx.draft seen=ctx.seen />
        <Actions
            ctx=ctx
            on=Signal::derive(move || log_info(ctx.ui).is_on())
            ready=Signal::derive(move || ctx.pins_ready())
            save=save
            off=move |()| ctx.turn_off(Feature::Log)
            note=RESTARTS
        />
    }
}

fn display_info(ui: Ui) -> Info {
    let wires = ui.pins.get().and_then(|p| p.pins.get(Feature::Display));
    match wires {
        Some(w) => {
            let bus = if w.wiring() == Wiring::I2c {
                "I²C"
            } else {
                "SPI"
            };
            Info::On(Tone::Good, format!("On · {bus}, {} pins", w.iter().count()))
        }
        None => Info::Off("A small screen on SPI or I²C. 2 to 6 pins.".into()),
    }
}

#[component]
fn DisplayForm(ctx: Ctx) -> impl IntoView {
    let wiring = move || ctx.draft.get().map(|d| d.wiring);
    let pick = move |w: Wiring| {
        let pins = ctx
            .ui
            .pins
            .get_untracked()
            .map(|p| p.pins)
            .unwrap_or_default();
        ctx.draft.set(Some(Draft::new(w, ctx.board, &pins)));
    };
    let segment = move |w: Wiring, label: &'static str| {
        view! {
            <button type="button" class="segment" aria-pressed=move || (wiring() == Some(w)).to_string()
                on:click=move |_| pick(w)>{label}</button>
        }
    };
    let save = move |()| ctx.run(ctx.save_pins());
    view! {
        <div class="segmented" role="group" aria-label="Display connection">
            {segment(Wiring::Spi, "SPI")}
            {segment(Wiring::I2c, "I²C")}
        </div>
        <p class="hint segmented-hint">
            {move || if wiring() == Some(Wiring::I2c) {
                "Most small monochrome screens, such as the SSD1306."
            } else {
                "Color screens such as the ST7789, and some monochrome ones."
            }}
        </p>
        <PinSlots ui=ctx.ui board=ctx.board draft=ctx.draft seen=ctx.seen />
        <Actions
            ctx=ctx
            on=Signal::derive(move || display_info(ctx.ui).is_on())
            ready=Signal::derive(move || ctx.pins_ready())
            save=save
            off=move |()| ctx.turn_off(Feature::Display)
            note=RESTARTS
        />
    }
}

/// The pins and the fields of a feature that needs both.
#[component]
pub(crate) fn Slots(ctx: Ctx) -> impl IntoView {
    view! { <PinSlots ui=ctx.ui board=ctx.board draft=ctx.draft seen=ctx.seen /> }
}

/// One feature: what it does or is doing, and its panel once opened.
#[component]
fn FeatureRow(
    ctx: Ctx,
    row: Row,
    #[prop(into)] info: Signal<Info>,
    /// Always there, so its button says "Edit" and the text isn't a state.
    #[prop(optional)]
    fixed: bool,
    children: ChildrenFn,
) -> impl IntoView {
    let ui = ctx.ui;
    let na = move || matches!(info.get(), Info::Unavailable(_));
    let open = Memo::new(move |_| ui.open.get() == Some(row) && !na());
    let toggle = move |_| {
        if open.get_untracked() {
            ctx.close();
        } else {
            ui.open.set(Some(row));
        }
    };
    let action = move || {
        if open.get() {
            "Close"
        } else if fixed || info.get().is_on() {
            "Edit"
        } else {
            "Set up"
        }
    };
    let body = StoredValue::new(children);
    view! {
        <div class="feat" class:on=move || info.get().is_on() class:open=open class:na=na>
            <div class="feat-head">
                {icon(row.icon())}
                {feat_name(row, info)}
                <Show when=move || !na()>
                    <button
                        type="button"
                        class="btn"
                        id=format!("open-{}", row.id())
                        aria-expanded=move || open.get().to_string()
                        aria-label=move || format!("{} {}", action(), row.name())
                        // A save under way in another panel would lose its place.
                        disabled=move || ctx.saving()
                        on:click=toggle
                    >{action}</button>
                </Show>
            </div>
            <Show when=move || open.get()>
                <div class="feat-body">{body.with_value(|b| b())}</div>
            </Show>
        </div>
    }
}

fn feat_name(row: Row, info: Signal<Info>) -> impl IntoView {
    view! {
        <span class="feat-name">
            <b>{row.name()}</b>
            {move || match info.get() {
                Info::On(tone, text) => view! {
                    <small class="st"><i class=format!("dot {}", tone.class())></i>{text}</small>
                }.into_any(),
                Info::Off(text) => view! { <small>{text}</small> }.into_any(),
                Info::Unavailable(why) => view! { <small>{why}</small> }.into_any(),
            }}
        </span>
    }
}

fn light_info(ui: Ui, board: &'static Board) -> Info {
    let Some(p) = ui.pins.get() else {
        return Info::Off("Off".into());
    };
    match p.pins.owner(board, board.led) {
        Some((Feature::Light, _)) => {
            Info::On(Tone::Good, format!("GPIO{}, on the board", board.led))
        }
        Some(_) => Info::Unavailable("Its pin is used by something else."),
        None => Info::Off("Off".into()),
    }
}

/// The light on the board: nothing to set up, so just a switch.
#[component]
fn LightRow(ctx: Ctx) -> impl IntoView {
    let ui = ctx.ui;
    let info = Signal::derive(move || light_info(ui, ctx.board));
    let busy = RwSignal::new(false);
    let flip = move |ev| {
        let on = event_target_checked(&ev);
        busy.set(true);
        spawn_local(async move {
            if let Err(e) = ui.change_pins(PinsUpdate::light(on)).await {
                ui.error.set(e);
                // Back to what the board has.
                ui.pins.notify();
            }
            busy.set(false);
        });
    };
    view! {
        <div class="feat" class:on=move || info.get().is_on()>
            <div class="feat-head">
                {icon(Row::Light.icon())}
                {feat_name(Row::Light, info)}
                <input
                    type="checkbox"
                    class="switch"
                    aria-label=Row::Light.name()
                    prop:checked=move || info.get().is_on()
                    disabled=move || busy.get() || ctx.saving() || matches!(info.get(), Info::Unavailable(_))
                    on:change=flip
                />
            </div>
        </div>
    }
}

/// How often the CAN bus state is asked for.
const CAN_POLL: std::time::Duration = std::time::Duration::from_secs(2);

#[component]
pub(crate) fn Setup(ui: Ui, board: &'static Board) -> impl IntoView {
    let ctx = Ctx {
        ui,
        board,
        draft: RwSignal::new(None),
        seen: RwSignal::new(None),
        work: RwSignal::new(Work::Idle),
    };
    // Whoever opens a row (also the battery card): start from its pins.
    Effect::new(move || {
        let wiring = ui.open.get().and_then(Row::feature);
        let pins = ui.pins.get_untracked().map(|p| p.pins).unwrap_or_default();
        ctx.draft.set(wiring.map(|(f, usual)| {
            let w = pins.get(f).map_or(usual, |w| w.wiring());
            Draft::new(w, board, &pins)
        }));
        ctx.seen.set(None);
        ctx.work.set(Work::Idle);
    });
    // The bus state changes without the board saying so.
    if let Ok(poll) = set_interval_with_handle(
        move || {
            let on = ui
                .can
                .with_untracked(|c| c.is_some_and(|c| c.settings.enabled));
            if on && !ui.restarting.get_untracked() {
                send(Command::Can(Default::default()));
            }
        },
        CAN_POLL,
    ) {
        on_cleanup(move || poll.clear());
    }

    view! {
        <div class="setup" class:editing=move || ctx.draft.with(Option::is_some)>
            <div class="features">
                <section class="group">
                    <h2>"Read the battery from"</h2>
                    <p>"One BMS at a time."</p>
                    <FeatureRow ctx=ctx row=Row::Bluetooth info=Signal::derive(move || bluetooth_info(ui))>
                        <BluetoothPanel ui=ui />
                    </FeatureRow>
                    <FeatureRow ctx=ctx row=Row::Uart info=Signal::derive(move || uart_info(ui))>
                        <UartForm ctx=ctx />
                    </FeatureRow>
                </section>
                <section class="group">
                    <h2>"Send it to"</h2>
                    <p>"Turn on as many as you like."</p>
                    <FeatureRow ctx=ctx row=Row::Computer info=Signal::derive(move || computer_info(ui))>
                        <ComputerForm ctx=ctx />
                    </FeatureRow>
                    <FeatureRow ctx=ctx row=Row::Can info=Signal::derive(move || can_info(ui))>
                        <CanForm ctx=ctx />
                    </FeatureRow>
                    <Show when=move || ui.display.get()>
                        <FeatureRow ctx=ctx row=Row::Display info=Signal::derive(move || display_info(ui))>
                            <DisplayForm ctx=ctx />
                        </FeatureRow>
                    </Show>
                    <FeatureRow ctx=ctx row=Row::PhoneApp info=Signal::derive(move || relay_info(ui))>
                        <RelayForm ctx=ctx />
                    </FeatureRow>
                </section>
                <section class="group">
                    <h2>"On the board"</h2>
                    <LightRow ctx=ctx />
                    <FeatureRow ctx=ctx row=Row::Hotspot fixed=true info=Signal::derive(move || hotspot_info(ui))>
                        <Hotspot ctx=ctx />
                    </FeatureRow>
                    <FeatureRow ctx=ctx row=Row::Log info=Signal::derive(move || log_info(ui))>
                        <LogForm ctx=ctx />
                    </FeatureRow>
                </section>
            </div>
            <aside class="board-side" aria-label="Board pins">
                <PinMap ui=ui board=board draft=ctx.draft seen=ctx.seen />
            </aside>
        </div>
    }
}

/// Shown instead of the features when the page and the board's firmware
/// don't fit together.
#[component]
pub(crate) fn Mismatch(ui: Ui, old_firmware: bool) -> impl IntoView {
    view! {
        <section class="section stacked">
            {if old_firmware {
                view! {
                    <div class="section-head">
                        <h2>"This board needs an update first"</h2>
                        <p>"Its firmware is from before features and pins could be chosen here. The update keeps the pairing and everything the board does today."</p>
                    </div>
                    <div class="section-body">
                        <button type="button" class="btn primary" on:click=move |_| ui.tab.set(Tab::Firmware)>"Go to Firmware"</button>
                    </div>
                }.into_any()
            } else {
                view! {
                    <div class="section-head">
                        <h2>"This page doesn't know your board yet"</h2>
                        <p>"The board is newer than this page. Reload the page to get the latest version."</p>
                    </div>
                }.into_any()
            }}
        </section>
    }
}

/// Whether the board has a BMS to read, or is looking at one.
pub(crate) fn has_bms(ui: Ui) -> bool {
    ui.link.with(|l| l.is_some_and(|l| l.wired))
        || ui.status.with(|s| {
            s.as_ref()
                .is_some_and(|s| s.paired.is_some() || s.state == LinkState::Connected)
        })
}

/// Whether nothing at all is switched on, as on a new board.
pub(crate) fn all_off(ui: Ui) -> bool {
    let pins = ui.pins.get().map(|p| p.pins).unwrap_or_default();
    let wires = [Feature::Can, Feature::Uart, Feature::Display, Feature::Log];
    !has_bms(ui)
        && wires.into_iter().all(|f| pins.get(f).is_none())
        && !ui.hid.get().is_some_and(|h| h.settings.enabled)
        && !ui.relay.with(|r| r.as_ref().is_some_and(|r| r.enabled))
}

/// Waits a little; saves check their result this often.
pub(crate) async fn tick() {
    TimeoutFuture::new(50).await;
}
