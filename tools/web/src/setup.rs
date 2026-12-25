//! The setup pages: where the data comes from (BMS), a page for each thing it
//! goes to (computer, CAN bus, display, Home Assistant, MQTT, network UPS),
//! and the board itself. Every feature is off until switched on here.
//!
//! A feature with a page of its own shows its settings right away; the BMS
//! and WiFi pages have a row per feature that opens them. Features that
//! need pins have a map of the board next to them. Saving sends the
//! feature's settings, then its pins (`PINS`); the board restarts when it
//! has to hand out new pins, and the page waits for it.

use std::future::Future;

use bms_console::{Command, LinkState};
use board_pins::{Board, BuiltIn, Feature, Function, Pins, PinsUpdate, Wires, Wiring};
use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::JsCast;

use crate::alarms::{self, AlarmsTab, alarms_info};
use crate::backup::BackupPage;
use crate::board::send;
use crate::can::{CanForm, can_info, can_power};
use crate::computer::{ComputerForm, computer_info, computer_power};
use crate::display::{DisplayForm, Views, display_info, display_power, wiring_for};
use crate::home_assistant::{HomeAssistantForm, bthome_info, bthome_power};
use crate::home_wifi::{HomeWifiForm, wifi_info, wifi_power};
use crate::link::{UartForm, uart_info, uart_power};
use crate::mqtt::{MqttForm, mqtt_info, mqtt_power};
use crate::nut::{NutForm, nut_info, nut_power};
use crate::onboard::{Hotspot, hotspot_info};
use crate::pairing::{BluetoothPanel, bluetooth_info};
use crate::pinmap::{Draft, PinMap, PinSlots};
use crate::relay::{RelayForm, relay_info, relay_power};
use crate::settings::Page;
use crate::state::{Conn, Ui};
use crate::switches::{self, SwitchForm, switch_info};
use crate::view::{Tone, icon};

/// A feature to set up.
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
    HomeWifi,
    HomeAssistant,
    Mqtt,
    Nut,
    Log,
    Switch(Function),
    Alarms,
    Buzzer,
    AlarmOut,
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
            Row::HomeWifi => "home-wifi",
            Row::HomeAssistant => "home-assistant",
            Row::Mqtt => "mqtt",
            Row::Nut => "nut",
            Row::Log => "log",
            Row::Switch(Function::Charge) => "charge-switch",
            Row::Switch(Function::Discharge) => "discharge-switch",
            Row::Switch(Function::Balancer) => "balancer-switch",
            Row::Alarms => "alarms",
            Row::Buzzer => "buzzer",
            Row::AlarmOut => "alarm-out",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Row::Bluetooth => "Bluetooth",
            Row::Uart => "Wired UART",
            Row::Computer => "This computer",
            Row::Can => "CAN bus",
            Row::Display => "Display",
            Row::PhoneApp => "Phone app",
            Row::Light => "Status light",
            Row::Hotspot => "Hotspot",
            Row::HomeWifi => "Home WiFi",
            Row::HomeAssistant => "Home Assistant",
            Row::Mqtt => "MQTT",
            Row::Nut => "Network UPS",
            Row::Log => "Debug log on a pin",
            Row::Switch(Function::Charge) => "Charging",
            Row::Switch(Function::Discharge) => "Discharging",
            Row::Switch(Function::Balancer) => "Balancing",
            Row::Alarms => "Alarms",
            Row::Buzzer => "Buzzer",
            Row::AlarmOut => "Relay or other output",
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
            Row::HomeWifi | Row::HomeAssistant => "home",
            Row::Mqtt => "broadcast",
            Row::Nut => "server",
            Row::Log => "terminal",
            Row::Switch(_) => "switch",
            Row::Alarms => "bell",
            Row::Buzzer => "sound",
            Row::AlarmOut => "bolt",
        }
    }

    /// The pins it needs, if any.
    fn feature(self) -> Option<(Feature, Wiring)> {
        match self {
            Row::Uart => Some((Feature::Uart, Wiring::Uart)),
            Row::Can => Some((Feature::Can, Wiring::Can)),
            Row::Display => Some((Feature::Display, Wiring::Spi)),
            Row::Log => Some((Feature::Log, Wiring::Log)),
            Row::Switch(f) => Some((Feature::Switch(f), Wiring::Contact(f, switches::USUAL))),
            Row::Buzzer => Some((Feature::Buzzer, Wiring::Buzzer(alarms::BUZZER))),
            Row::AlarmOut => Some((Feature::AlarmOut, Wiring::AlarmOut(alarms::OUT))),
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
    /// Said only where the panel stays open.
    Saved,
    Failed(String),
}

/// How long "Saved" shows.
const SAVED_MS: u32 = 4000;

/// What the open panel works with; every page has its own.
#[derive(Clone, Copy)]
pub(crate) struct Ctx {
    pub(crate) ui: Ui,
    pub(crate) board: &'static Board,
    pub(crate) draft: RwSignal<Option<Draft>>,
    /// The pin last tapped on the map.
    seen: RwSignal<Option<u8>>,
    /// The row that is open.
    open: RwSignal<Option<Row>>,
    /// The page is about one feature: there is no row to close.
    fixed: bool,
    work: RwSignal<Work>,
    /// A save is under way on any page: another one would run into its restart.
    busy: RwSignal<bool>,
    /// The switch of a one-feature page was flipped on, and its feature needs
    /// choices before it can be on.
    arming: RwSignal<bool>,
}

/// How the switch in a feature's head turns it on and off.
#[derive(Clone, Copy)]
pub(crate) struct Power {
    /// What has to be chosen before it can be on, such as "Choose its
    /// pins". The switch then shows the settings, and "Save" switches it
    /// on. `None`: the switch does it at once, with `on`.
    pub(crate) first: Signal<Option<&'static str>>,
    pub(crate) on: Callback<()>,
    pub(crate) off: Callback<()>,
}

impl Power {
    /// For a feature that is on while it has pins, and off without them.
    pub(crate) fn pins(ctx: Ctx, f: Feature, first: &'static str) -> Self {
        Self {
            first: Signal::stored(Some(first)),
            on: Callback::new(|()| {}),
            off: Callback::new(move |()| ctx.flip(ctx.ui.change_pins(PinsUpdate::off(f)))),
        }
    }
}

impl Ctx {
    fn new(
        ui: Ui,
        board: &'static Board,
        open: RwSignal<Option<Row>>,
        busy: RwSignal<bool>,
    ) -> Self {
        let ctx = Self {
            ui,
            board,
            draft: RwSignal::new(None),
            seen: RwSignal::new(None),
            open,
            fixed: false,
            work: RwSignal::new(Work::Idle),
            busy,
            arming: RwSignal::new(false),
        };
        // Whoever opens a row (also the battery section).
        Effect::new(move || {
            open.track();
            ctx.seen.set(None);
            ctx.work.set(Work::Idle);
        });
        ctx.follow_pins();
        ctx
    }

    /// For a page that is about `row` alone.
    fn fixed(ui: Ui, board: &'static Board, row: Row, busy: RwSignal<bool>) -> Self {
        Self {
            fixed: true,
            ..Self::new(ui, board, RwSignal::new(Some(row)), busy)
        }
    }

    /// Starts the pins being chosen from the board's, and again when those
    /// change under them: another page may have taken one.
    fn follow_pins(self) {
        let Self {
            ui, board, open, ..
        } = self;
        let pins = Memo::new(move |_| ui.pins.get().map(|p| p.pins).unwrap_or_default());
        let panel = Memo::new(move |_| ui.screen.panel());
        Effect::new(move |before: Option<(Option<Row>, Pins)>| {
            let (row, pins) = (open.get(), pins.get());
            // Nothing to choose for a part that is built in.
            let needs = row.and_then(Row::feature);
            let needs = needs.filter(|(f, _)| board.built_in(*f).is_none());
            let next = needs.map(|(f, usual)| {
                let saved = pins.get(f);
                let wiring = saved.map(|w| w.wiring());
                let wiring = if f == Feature::Display {
                    wiring_for(panel.get(), wiring)
                } else {
                    wiring.unwrap_or(usual)
                };
                let same = before.is_some_and(|(r, p)| r == row && p.get(f) == saved);
                let kept = self.draft.get_untracked();
                // The kind of switch, buzzer or output is chosen right in
                // the draft; a display's wiring comes with its panel.
                let fits = |d: &Draft| {
                    d.wiring == wiring || (f != Feature::Display && d.wiring.feature() == f)
                };
                kept.filter(|d| same && fits(d) && d.fits(board, &pins))
                    .unwrap_or_else(|| Draft::new(wiring, board, &pins))
            });
            self.draft.set(next);
            (row, pins)
        });
    }

    pub(crate) fn saving(self) -> bool {
        self.busy.get()
    }

    /// Closes the panel; the keyboard goes back to the row's button.
    pub(crate) fn close(self) {
        self.arming.set(false);
        if self.fixed {
            return;
        }
        let Some(row) = self.open.get_untracked() else {
            return;
        };
        self.open.set(None);
        if let Some(el) = document()
            .get_element_by_id(&format!("open-{}", row.id()))
            .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
        {
            let _ = el.focus();
        }
    }

    /// Runs a save; closes the panel when it worked, else says why not.
    pub(crate) fn run(self, save: impl Future<Output = Result<(), String>> + 'static) {
        spawn_local(async move {
            if !self.finish(save).await {
                return;
            }
            self.close();
            if self.fixed {
                self.work.set(Work::Saved);
                TimeoutFuture::new(SAVED_MS).await;
                // The page may be gone with its board by now.
                if self.work.try_get_untracked() == Some(Work::Saved) {
                    self.work.set(Work::Idle);
                }
            }
        });
    }

    async fn finish(self, save: impl Future<Output = Result<(), String>>) -> bool {
        self.busy.set(true);
        self.work.set(Work::Saving);
        let done = save.await;
        let ok = done.is_ok();
        self.work.set(done.err().map_or(Work::Idle, Work::Failed));
        self.busy.set(false);
        ok
    }

    /// The pins for the feature being set up: its built-in part's, or the
    /// chosen ones once every wire has the one it needs.
    fn wires(self) -> Option<Wires> {
        let feature = self.open.get().and_then(Row::feature);
        let part = feature.and_then(|(f, _)| self.board.built_in(f));
        part.map(BuiltIn::wires)
            .or_else(|| self.draft.get()?.wires())
    }

    /// Gives the feature being set up its pins.
    pub(crate) async fn save_pins(self) -> Result<(), String> {
        let wires = untrack(|| self.wires()).ok_or("Choose a pin for every wire first.")?;
        self.ui.change_pins(PinsUpdate::assign(wires)).await
    }

    /// Whether the feature's pins differ from the ones in use.
    pub(crate) fn pins_changed(self) -> bool {
        let now = |f| self.ui.pins.get().and_then(|p| p.pins.get(f));
        self.wires()
            .is_some_and(|w| now(w.wiring().feature()) != Some(w))
    }

    /// Whether every wire has the pin it needs.
    pub(crate) fn pins_ready(self) -> bool {
        self.wires().is_some()
    }

    /// Runs what a head's switch does. Its panel may be closed, so a failure
    /// goes to the top of the page.
    pub(crate) fn flip(self, work: impl Future<Output = Result<(), String>> + 'static) {
        spawn_local(async move {
            self.busy.set(true);
            if let Err(e) = work.await {
                self.ui.error.set(e);
            }
            self.busy.set(false);
        });
    }

    /// Whether `row` is being set up to be switched on, and isn't on yet.
    fn arming(self, row: Row, on: bool) -> bool {
        !on && if self.fixed {
            self.arming.get()
        } else {
            self.open.get() == Some(row)
        }
    }
}

/// The pins of a feature that has some, for its row: `GPIO4, GPIO5`.
pub(crate) fn pin_list(ui: Ui, f: Feature) -> Option<String> {
    let wires = ui.pins.get()?.pins.get(f)?;
    let pins: Vec<_> = wires.iter().map(|(g, _)| format!("GPIO{g}")).collect();
    Some(pins.join(", "))
}

pub(crate) const RESTARTS: &str = "The board restarts to apply this, about 3 seconds.";

/// "Save" under a panel's settings. Switching on and off is the head's.
#[component]
pub(crate) fn Actions(
    ctx: Ctx,
    /// The feature is on. While it isn't, "Save" switches it on.
    #[prop(into)]
    on: Signal<bool>,
    /// The settings differ from the board's: there is something to save.
    #[prop(into)]
    changed: Signal<bool>,
    #[prop(into, default = true.into())] ready: Signal<bool>,
    #[prop(into)] save: Callback<()>,
    /// Said below, such as that the board restarts.
    #[prop(into, default = "".into())]
    note: Signal<&'static str>,
) -> impl IntoView {
    let ui = ctx.ui;
    let idle = move || on.get() && !changed.get();
    view! {
        {move || match ctx.work.get() {
            Work::Failed(e) => Some(view! { <p class="status bad" role="alert">{icon("alert")}<span>{e}</span></p> }),
            _ => None,
        }}
        <div class="actions">
            <button type="button" class="btn primary"
                disabled=move || ctx.saving() || !ready.get() || idle()
                on:click=move |_| save.run(())>
                {move || if ui.restarting.get() && ctx.work.get() == Work::Saving {
                    "Restarting the board…"
                } else if ctx.work.get() == Work::Saving {
                    "Saving…"
                } else {
                    "Save"
                }}
            </button>
            <Show when=move || !on.get()>
                <button type="button" class="btn quiet" disabled=move || ctx.saving() on:click=move |_| ctx.close()>"Cancel"</button>
            </Show>
            <span class="saved" role="status">
                {move || (ctx.work.get() == Work::Saved).then(|| view! { {icon("check")}"Saved" })}
            </span>
        </div>
        {move || (!note.get().is_empty() && !idle()).then(|| view! { <p class="hint">{note.get()}</p> })}
    }
}

fn log_info(ui: Ui) -> Info {
    match pin_list(ui, Feature::Log) {
        Some(p) => Info::On(Tone::Good, format!("On ({p})")),
        None => Info::Off(
            "Also sends the log to a serial adapter, debug lines included. Needs 1 pin.".into(),
        ),
    }
}

#[component]
fn LogForm(ctx: Ctx) -> impl IntoView {
    let save = move |()| ctx.run(ctx.save_pins());
    view! {
        <Slots ctx=ctx />
        <Actions
            ctx=ctx
            on=Signal::derive(move || log_info(ctx.ui).is_on())
            changed=Signal::derive(move || ctx.pins_changed())
            ready=Signal::derive(move || ctx.pins_ready())
            save=save
            note=RESTARTS
        />
    }
}

/// The pins of a feature, to choose from; nothing for a built-in part.
#[component]
pub(crate) fn Slots(ctx: Ctx) -> impl IntoView {
    let choose = Memo::new(move |_| ctx.draft.with(Option::is_some));
    view! {
        <Show when=move || choose.get()>
            <PinSlots ui=ctx.ui board=ctx.board draft=ctx.draft seen=ctx.seen />
        </Show>
    }
}

/// The one switch of a feature, at the end of its head.
#[component]
pub(crate) fn PowerSwitch(
    ctx: Ctx,
    row: Row,
    #[prop(into)] info: Signal<Info>,
    power: Power,
) -> impl IntoView {
    let on = Memo::new(move |_| info.get().is_on());
    let shown = Memo::new(move |_| on.get() || ctx.arming(row, false));
    let input = NodeRef::<leptos::html::Input>::new();
    // A click moves the switch by itself; this puts it back where the
    // feature is, also after a try that failed.
    Effect::new(move || {
        let (shown, _) = (shown.get(), ctx.busy.get());
        if let Some(el) = input.get() {
            el.set_checked(shown);
        }
    });
    // Once it is on there is nothing left to set up first.
    Effect::new(move || {
        if on.get() {
            ctx.arming.set(false);
        }
    });
    let flip = move |_| {
        if on.get_untracked() {
            // Its settings may be open: left open, the row would count as
            // being set up, and the switch would stay on.
            ctx.close();
            power.off.run(());
        } else if shown.get_untracked() {
            ctx.close();
        } else if power.first.get_untracked().is_some() {
            if ctx.fixed {
                ctx.arming.set(true);
            } else {
                ctx.open.set(Some(row));
            }
        } else {
            power.on.run(());
        }
    };
    view! {
        <input
            type="checkbox"
            class="switch"
            // Flipped, but the feature isn't on yet.
            class:pending=move || shown.get() && !on.get()
            node_ref=input
            aria-label=row.name()
            disabled=move || ctx.saving() || matches!(info.get(), Info::Unavailable(_))
            on:change=flip
        />
    }
}

/// What a head says under the feature's name: its state, or, while it is
/// being set up, what is missing.
fn head_info(ctx: Ctx, row: Row, info: Signal<Info>, power: Option<Power>) -> Signal<Info> {
    Signal::derive(move || {
        let now = info.get();
        let first = power.and_then(|p| p.first.get());
        match first.filter(|_| ctx.arming(row, now.is_on())) {
            Some(first) => Info::Off(format!("Not on yet. {first}, then save.")),
            None => now,
        }
    })
}

/// One feature in a list: what it does or is doing, its switch, and its
/// settings once opened.
#[component]
pub(crate) fn FeatureRow(
    ctx: Ctx,
    row: Row,
    #[prop(into)] info: Signal<Info>,
    /// Without it the feature is always there, or is set up in steps:
    /// then a button opens it.
    #[prop(optional)]
    power: Option<Power>,
    /// What that button says while the feature is off.
    #[prop(default = "Edit")]
    start: &'static str,
    /// Its settings, if it has any.
    #[prop(optional)]
    children: Option<ChildrenFn>,
) -> impl IntoView {
    let na = move || matches!(info.get(), Info::Unavailable(_));
    let open = Memo::new(move |_| ctx.open.get() == Some(row) && !na());
    let toggle = move |_| {
        if open.get_untracked() {
            ctx.close();
        } else {
            ctx.open.set(Some(row));
        }
    };
    let action = move || {
        if open.get() {
            "Close"
        } else if info.get().is_on() {
            "Edit"
        } else {
            start
        }
    };
    // With a switch, the button only edits what is on.
    let body = StoredValue::new(children);
    let settings = body.with_value(Option::is_some);
    let button = move || settings && !na() && (power.is_none() || info.get().is_on());
    view! {
        <div class="feat" class:on=move || info.get().is_on() class:open=open class:na=na>
            <div class="feat-head">
                {icon(row.icon())}
                {feat_name(row, head_info(ctx, row, info, power))}
                <Show when=button>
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
                {power.map(|power| view! { <PowerSwitch ctx=ctx row=row info=info power=power /> })}
            </div>
            <Show when=move || open.get() && settings>
                <div class="feat-body">{body.with_value(|b| b.as_ref().map(|b| b()))}</div>
            </Show>
        </div>
    }
}

pub(crate) fn feat_name(row: Row, info: Signal<Info>) -> impl IntoView {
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

fn light_info(ui: Ui, board: &'static Board, led: u8) -> Info {
    let Some(p) = ui.pins.get() else {
        return Info::Off("Off".into());
    };
    match p.pins.owner(board, led) {
        Some((Feature::Light, _)) => Info::On(Tone::Good, format!("GPIO{led}, on the board")),
        Some(_) => Info::Unavailable("Something else uses its pin."),
        None => Info::Off("Shows what the board is doing.".into()),
    }
}

/// The light on the board has nothing to set up: its switch is all of it.
fn light_power(ctx: Ctx) -> Power {
    let set = move |on| ctx.flip(ctx.ui.change_pins(PinsUpdate::light(on)));
    Power {
        first: Signal::stored(None),
        on: Callback::new(move |()| set(true)),
        off: Callback::new(move |()| set(false)),
    }
}

/// How often the states the board doesn't report by itself are asked for.
const POLL: std::time::Duration = std::time::Duration::from_secs(2);

/// Asks for the state of the CAN bus and the network UPS while they are on:
/// it changes without the board saying so.
pub(crate) fn poll_states(ui: Ui) {
    if let Ok(poll) = set_interval_with_handle(
        move || {
            let on = ui
                .can
                .with_untracked(|c| c.is_some_and(|c| c.settings.enabled));
            let nut = ui
                .nut
                .with_untracked(|n| n.as_ref().is_some_and(|n| n.levels.enabled));
            if ui.restarting.get_untracked() {
                return;
            }
            if on {
                send(Command::Can(Default::default()));
            }
            if nut {
                send(Command::Nut(Default::default()));
            }
        },
        POLL,
    ) {
        on_cleanup(move || poll.clear());
    }
}

/// How often the signal of the home network is asked for.
const WIFI_POLL: std::time::Duration = std::time::Duration::from_secs(10);

/// Asks for the home network while it is on: the board says when its state
/// changes, not when the signal does.
pub(crate) fn poll_wifi(ui: Ui) {
    if let Ok(poll) = set_interval_with_handle(
        move || {
            let on = ui.wifi.with_untracked(|w| w.as_ref().is_some_and(|w| w.on));
            if on && !ui.restarting.get_untracked() {
                send(Command::Wifi(Default::default()));
            }
        },
        WIFI_POLL,
    ) {
        on_cleanup(move || poll.clear());
    }
}

/// What the list says about a page: what it is doing and, while something
/// on it is on, a dot.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Line {
    pub(crate) tone: Option<Tone>,
    pub(crate) text: String,
}

impl From<Info> for Line {
    fn from(info: Info) -> Self {
        let (tone, text) = match info {
            Info::On(tone, text) => (Some(tone), text),
            // What it would do is said on its page.
            Info::Off(_) => (None, "Off".into()),
            Info::Unavailable(why) => (None, why.into()),
        };
        Self { tone, text }
    }
}

pub(crate) fn page_line(ui: Ui, board: Option<&'static Board>, page: Page) -> Option<Line> {
    let plain = |text: String| Line { tone: None, text };
    Some(match page {
        Page::Overview => plain(crate::live::summary(ui)?),
        Page::Bms if ui.link.with(|l| l.is_some_and(|l| l.wired)) => uart_info(ui).into(),
        Page::Bms => bluetooth_info(ui).into(),
        Page::Alarms => alarms_info(ui).into(),
        Page::Computer => computer_info(ui).into(),
        Page::Can => can_info(ui).into(),
        Page::Display => display_info(ui).into(),
        Page::HomeAssistant => bthome_info(ui).into(),
        Page::Mqtt => mqtt_info(ui).into(),
        Page::Nut => nut_info(ui).into(),
        Page::Wifi => wifi_info(ui).into(),
        Page::Pins => plain(board?.label.into()),
        Page::Firmware => match ui.conn.get() {
            Conn::Connected { version, .. } => plain(format!("Version {version}")),
            _ => return None,
        },
        Page::Backup | Page::Log => return None,
    })
}

/// The body of a setup page.
#[component]
pub(crate) fn SetupPage(
    ui: Ui,
    board: &'static Board,
    page: Page,
    /// A save is under way on any of the pages.
    busy: RwSignal<bool>,
) -> impl IntoView {
    let rows = move || Ctx::new(ui, board, RwSignal::new(None), busy);
    match page {
        Page::Bms => view! { <BmsPage ctx=Ctx::new(ui, board, ui.open, busy) /> }.into_any(),
        Page::Computer => {
            let ctx = Ctx::fixed(ui, board, Row::Computer, busy);
            view! {
                <FeaturePage ctx=ctx row=Row::Computer info=Signal::derive(move || computer_info(ui)) power=computer_power(ctx)>
                    <ComputerForm ctx=ctx />
                </FeaturePage>
            }
            .into_any()
        }
        Page::Can => {
            let ctx = Ctx::fixed(ui, board, Row::Can, busy);
            view! {
                <FeaturePage ctx=ctx row=Row::Can info=Signal::derive(move || can_info(ui)) power=can_power(ctx)>
                    <CanForm ctx=ctx />
                </FeaturePage>
            }
            .into_any()
        }
        Page::Display => {
            let ctx = Ctx::fixed(ui, board, Row::Display, busy);
            // The layout takes the whole width; pins aren't chosen there.
            let views = Views::new(ui);
            view! {
                <FeaturePage ctx=ctx row=Row::Display info=Signal::derive(move || display_info(ui)) power=display_power(ctx) wide=Signal::derive(move || views.layout())>
                    <DisplayForm ctx=ctx views=views />
                </FeaturePage>
            }
            .into_any()
        }
        Page::HomeAssistant => {
            let ctx = Ctx::fixed(ui, board, Row::HomeAssistant, busy);
            view! {
                <FeaturePage ctx=ctx row=Row::HomeAssistant info=Signal::derive(move || bthome_info(ui)) power=bthome_power(ctx)>
                    <HomeAssistantForm ctx=ctx />
                </FeaturePage>
            }
            .into_any()
        }
        Page::Mqtt => {
            let ctx = Ctx::fixed(ui, board, Row::Mqtt, busy);
            view! {
                <FeaturePage ctx=ctx row=Row::Mqtt info=Signal::derive(move || mqtt_info(ui)) power=mqtt_power(ctx)>
                    <MqttForm ctx=ctx />
                </FeaturePage>
            }
            .into_any()
        }
        Page::Nut => {
            let ctx = Ctx::fixed(ui, board, Row::Nut, busy);
            view! {
                <FeaturePage ctx=ctx row=Row::Nut info=Signal::derive(move || nut_info(ui)) power=nut_power(ctx)>
                    <NutForm ctx=ctx />
                </FeaturePage>
            }
            .into_any()
        }
        Page::Alarms => view! { <AlarmsTab ctx=rows() /> }.into_any(),
        Page::Wifi => view! { <WifiPage ctx=rows() /> }.into_any(),
        Page::Pins => view! { <PinsPage ctx=rows() /> }.into_any(),
        Page::Backup => view! { <BackupPage ui=ui board=board busy=busy /> }.into_any(),
        Page::Overview | Page::Firmware | Page::Log => ().into_any(),
    }
}

/// Says where to switch the home WiFi on, for what can't work without it.
#[component]
pub(crate) fn NeedsWifi(ui: Ui) -> impl IntoView {
    let off = move || !ui.wifi.with(|w| w.as_ref().is_some_and(|w| w.on));
    view! {
        <Show when=off>
            <p class="status">
                {icon("info")}
                <span>"Works once the board is on your home WiFi. "<a href=Page::Wifi.href()>"Set up WiFi"</a></span>
            </p>
        </Show>
    }
}

/// The board's pins, next to what uses them.
#[component]
pub(crate) fn BoardSide(ctx: Ctx) -> impl IntoView {
    view! {
        <aside class="board-side" aria-label="Board pins">
            <PinMap ui=ctx.ui board=ctx.board draft=ctx.draft seen=ctx.seen />
        </aside>
    }
}

/// A page with one feature: its switch, and under it the settings while it
/// is on or being set up.
#[component]
fn FeaturePage(
    ctx: Ctx,
    row: Row,
    #[prop(into)] info: Signal<Info>,
    power: Power,
    /// No pins to choose here now.
    #[prop(into, default = false.into())]
    wide: Signal<bool>,
    children: ChildrenFn,
) -> impl IntoView {
    let shown = Memo::new(move |_| info.get().is_on() || ctx.arming.get());
    let pins = Memo::new(move |_| shown.get() && ctx.draft.with(Option::is_some) && !wide.get());
    let body = StoredValue::new(children);
    view! {
        <div class="setup" class:editing=pins class:wide=move || !pins.get()>
            <section class="features">
                <div class="group page-feature">
                    <div class="feat-head">
                        {icon(row.icon())}
                        {feat_name(row, head_info(ctx, row, info, Some(power)))}
                        <PowerSwitch ctx=ctx row=row info=info power=power />
                    </div>
                    <Show when=move || shown.get()>
                        <div class="feat-body">{body.with_value(|b| b())}</div>
                    </Show>
                </div>
            </section>
            <Show when=move || pins.get()><BoardSide ctx=ctx /></Show>
        </div>
    }
}

/// Where the data comes from: one BMS, over Bluetooth or a wire, and what
/// else reaches that BMS through the board: its phone app, and switches and
/// buttons on the board's pins.
#[component]
fn BmsPage(ctx: Ctx) -> impl IntoView {
    let ui = ctx.ui;
    let pins = Memo::new(move |_| ctx.draft.with(Option::is_some));
    view! {
        <div class="setup" class:editing=pins class:wide=move || !pins.get()>
            <div class="features">
                <section class="group">
                    <h2>"BMS connection"</h2>
                    <FeatureRow ctx=ctx row=Row::Bluetooth start="Pair" info=Signal::derive(move || bluetooth_info(ui))>
                        <BluetoothPanel ui=ui />
                    </FeatureRow>
                    <FeatureRow ctx=ctx row=Row::Uart power=uart_power(ctx) info=Signal::derive(move || uart_info(ui))>
                        <UartForm ctx=ctx />
                    </FeatureRow>
                    <FeatureRow ctx=ctx row=Row::PhoneApp power=relay_power(ctx) info=Signal::derive(move || relay_info(ui))>
                        <RelayForm ctx=ctx />
                    </FeatureRow>
                </section>
                <section class="group">
                    <h2>"Switches and buttons"</h2>
                    {Function::ALL.into_iter().map(|f| view! {
                        <FeatureRow ctx=ctx row=Row::Switch(f) power=Power::pins(ctx, Feature::Switch(f), "Choose its pin") info=Signal::derive(move || switch_info(ui, f))>
                            <SwitchForm ctx=ctx function=f />
                        </FeatureRow>
                    }).collect_view()}
                </section>
            </div>
            <Show when=move || pins.get()><BoardSide ctx=ctx /></Show>
        </div>
    }
}

/// The networks the board is on: the home's, and its own hotspot.
#[component]
fn WifiPage(ctx: Ctx) -> impl IntoView {
    let ui = ctx.ui;
    view! {
        <div class="setup wide">
            <div class="features">
                <section class="group">
                    <h2>"WiFi"</h2>
                    <FeatureRow ctx=ctx row=Row::HomeWifi power=wifi_power(ctx) info=Signal::derive(move || wifi_info(ui))>
                        <HomeWifiForm ctx=ctx />
                    </FeatureRow>
                    <FeatureRow ctx=ctx row=Row::Hotspot info=Signal::derive(move || hotspot_info(ui))>
                        <Hotspot ctx=ctx />
                    </FeatureRow>
                </section>
            </div>
        </div>
    }
}

/// The board itself: its light, and which feature uses which pin.
#[component]
fn PinsPage(ctx: Ctx) -> impl IntoView {
    let ui = ctx.ui;
    view! {
        <div class="setup">
            <div class="features">
                <section class="group">
                    <h2>{ctx.board.label}</h2>
                    {match ctx.board.led_gpio() {
                        Some(led) => view! {
                            <FeatureRow ctx=ctx row=Row::Light power=light_power(ctx) info=Signal::derive(move || light_info(ui, ctx.board, led)) />
                        }.into_any(),
                        None => view! { <p class="hint">"This board has no status light."</p> }.into_any(),
                    }}
                    <p class="hint">"Pins are chosen on the page of the feature that uses them."</p>
                </section>
            </div>
            <BoardSide ctx=ctx />
        </div>
    }
}

/// The log on a pin, under the log itself.
#[component]
pub(crate) fn DebugLog(ui: Ui, board: &'static Board, busy: RwSignal<bool>) -> impl IntoView {
    let ctx = Ctx::new(ui, board, RwSignal::new(None), busy);
    let pins = Memo::new(move |_| ctx.draft.with(Option::is_some));
    view! {
        <div class="setup under" class:editing=pins class:wide=move || !pins.get()>
            <div class="features">
                <section class="group">
                    <FeatureRow ctx=ctx row=Row::Log power=Power::pins(ctx, Feature::Log, "Choose its pin") info=Signal::derive(move || log_info(ui))>
                        <LogForm ctx=ctx />
                    </FeatureRow>
                </section>
            </div>
            <Show when=move || pins.get()><BoardSide ctx=ctx /></Show>
        </div>
    }
}

/// Shown instead of the features for a board this page has no pin table for.
#[component]
pub(crate) fn UnknownBoard() -> impl IntoView {
    view! {
        <section class="section stacked">
            <div class="section-head">
                <h2>"This page doesn't know your board yet"</h2>
                <p>"The board is newer than this page. Reload the page to get the latest version."</p>
            </div>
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
    let wires = [
        Feature::Can,
        Feature::Uart,
        Feature::Display,
        Feature::Log,
        Feature::Buzzer,
        Feature::AlarmOut,
    ];
    let mut wires = wires.into_iter().chain(Function::ALL.map(Feature::Switch));
    !has_bms(ui)
        && wires.all(|f| pins.get(f).is_none())
        && !ui.hid.get().is_some_and(|h| h.settings.enabled)
        && !ui.relay.with(|r| r.as_ref().is_some_and(|r| r.enabled))
        && !ui.bthome.with(|b| b.as_ref().is_some_and(|b| b.on))
        && !ui.wifi.with(|w| w.as_ref().is_some_and(|w| w.on))
        && !ui
            .alarms
            .with(|a| a.as_ref().is_some_and(|a| a.settings.enabled))
        && !ui.mqtt.with(|m| m.as_ref().is_some_and(|m| m.on))
        && !ui.nut.get().is_some_and(|n| n.levels.enabled)
}

/// How often saves check their result.
pub(crate) const TICKS_PER_SEC: u32 = 20;

/// Waits for the next of those checks.
pub(crate) async fn tick() {
    TimeoutFuture::new(1_000 / TICKS_PER_SEC).await;
}
