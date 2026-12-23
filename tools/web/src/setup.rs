//! The setup tabs: where the data comes from (BMS), a tab for each thing it
//! goes to (computer, VESC, display), and the board itself. Every feature is
//! off until switched on here.
//!
//! A feature with a tab of its own shows its settings right away; the BMS
//! and Board tabs have a row per feature that opens them. Features that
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

use crate::board::send;
use crate::can::{CanForm, can_info};
use crate::computer::{ComputerForm, computer_info};
use crate::display::{DisplayForm, Views, display_info, wiring_for};
use crate::link::{UartForm, uart_info};
use crate::onboard::{Hotspot, hotspot_info};
use crate::pairing::{BluetoothPanel, bluetooth_info};
use crate::pinmap::{Draft, PinMap, PinSlots};
use crate::relay::{RelayForm, relay_info};
use crate::settings::Tab;
use crate::state::Ui;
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
    Log,
    Switch(Function),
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
            Row::Switch(Function::Charge) => "charge-switch",
            Row::Switch(Function::Discharge) => "discharge-switch",
            Row::Switch(Function::Balancer) => "balancer-switch",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Row::Bluetooth => "Bluetooth",
            Row::Uart => "Wired UART",
            Row::Computer => "This computer",
            Row::Can => "VESC motor controller",
            Row::Display => "Display",
            Row::PhoneApp => "Phone app",
            Row::Light => "Status light",
            Row::Hotspot => "WiFi hotspot",
            Row::Log => "Debug log on a pin",
            Row::Switch(Function::Charge) => "Charging",
            Row::Switch(Function::Discharge) => "Discharging",
            Row::Switch(Function::Balancer) => "Balancing",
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
            Row::Switch(_) => "switch",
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

/// What the open panel works with; every tab has its own.
#[derive(Clone, Copy)]
pub(crate) struct Ctx {
    pub(crate) ui: Ui,
    pub(crate) board: &'static Board,
    pub(crate) draft: RwSignal<Option<Draft>>,
    /// The pin last tapped on the map.
    seen: RwSignal<Option<u8>>,
    /// The row that is open.
    open: RwSignal<Option<Row>>,
    /// The tab is about one feature: there is no row to close.
    fixed: bool,
    work: RwSignal<Work>,
    /// A save is under way in any tab: another one would run into its restart.
    busy: RwSignal<bool>,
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

    /// For a tab that is about `row` alone.
    fn fixed(ui: Ui, board: &'static Board, row: Row, busy: RwSignal<bool>) -> Self {
        Self {
            fixed: true,
            ..Self::new(ui, board, RwSignal::new(Some(row)), busy)
        }
    }

    /// Starts the pins being chosen from the board's, and again when those
    /// change under them: another tab may have taken one.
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
                // A switch's wiring is chosen right in the draft.
                let fits = |d: &Draft| {
                    d.wiring == wiring
                        || (matches!(f, Feature::Switch(_)) && d.wiring.feature() == f)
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
    fn close(self) {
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
                // The tab may be gone with its board by now.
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
    /// There is something to save while the feature is on.
    #[prop(default = true)]
    saves: bool,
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
            <button type="button" class="btn primary" hidden=move || on.get() && !saves
                disabled=move || ctx.saving() || !ready.get()
                on:click=move |_| save.run(())>
                {move || if ui.restarting.get() && ctx.work.get() == Work::Saving {
                    "Restarting the board…"
                } else if ctx.work.get() == Work::Saving {
                    "Saving…"
                } else if on.get() {
                    "Save"
                } else {
                    start.get()
                }}
            </button>
            {(!ctx.fixed).then(|| view! {
                <button type="button" class="btn quiet" disabled=move || ctx.saving() on:click=move |_| ctx.close()>"Cancel"</button>
            })}
            {off.map(|off| view! {
                <Show when=move || on.get()>
                    <button type="button" class="btn quiet" disabled=move || ctx.saving() on:click=move |_| off.run(())>"Turn off"</button>
                </Show>
            })}
            <span class="saved" role="status">
                {move || (ctx.work.get() == Work::Saved).then(|| view! { {icon("check")}"Saved" })}
            </span>
        </div>
        {move || (!note.get().is_empty()).then(|| view! { <p class="hint">{note.get()}</p> })}
    }
}

fn log_info(ui: Ui) -> Info {
    match pin_list(ui, Feature::Log) {
        Some(p) => Info::On(Tone::Good, format!("On ({p})")),
        None => Info::Off(
            "Sends the log to a serial adapter. The Log tab works without it. Needs 1 pin.".into(),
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
            ready=Signal::derive(move || ctx.pins_ready())
            save=save
            off=move |()| ctx.turn_off(Feature::Log)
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

fn light_info(ui: Ui, board: &'static Board, led: u8) -> Info {
    let Some(p) = ui.pins.get() else {
        return Info::Off("Off".into());
    };
    match p.pins.owner(board, led) {
        Some((Feature::Light, _)) => Info::On(Tone::Good, format!("GPIO{led}, on the board")),
        Some(_) => Info::Unavailable("Something else uses its pin."),
        None => Info::Off("Off".into()),
    }
}

/// The light on the board: nothing to set up, so just a switch.
#[component]
fn LightRow(ctx: Ctx, led: u8) -> impl IntoView {
    let ui = ctx.ui;
    let info = Signal::derive(move || light_info(ui, ctx.board, led));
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

/// Asks for the bus state while CAN is on: it changes without the board
/// saying so.
pub(crate) fn poll_can(ui: Ui) {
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
}

/// What a tab with a single feature says about it, also as a dot on the tab.
pub(crate) fn tab_info(ui: Ui, tab: Tab) -> Option<Info> {
    match tab {
        Tab::Computer => Some(computer_info(ui)),
        Tab::Vesc => Some(can_info(ui)),
        Tab::Display => Some(display_info(ui)),
        _ => None,
    }
}

/// The body of a setup tab.
#[component]
pub(crate) fn SetupTab(
    ui: Ui,
    board: &'static Board,
    tab: Tab,
    /// A save is under way in any of the tabs.
    busy: RwSignal<bool>,
) -> impl IntoView {
    match tab {
        Tab::Bms => view! { <BmsTab ctx=Ctx::new(ui, board, ui.open, busy) /> }.into_any(),
        Tab::Computer => {
            let ctx = Ctx::fixed(ui, board, Row::Computer, busy);
            view! {
                <Page ctx=ctx row=Row::Computer info=Signal::derive(move || computer_info(ui))>
                    <ComputerForm ctx=ctx />
                </Page>
            }
            .into_any()
        }
        Tab::Vesc => {
            let ctx = Ctx::fixed(ui, board, Row::Can, busy);
            view! {
                <Page ctx=ctx row=Row::Can info=Signal::derive(move || can_info(ui))>
                    <CanForm ctx=ctx />
                </Page>
            }
            .into_any()
        }
        Tab::Display => {
            let ctx = Ctx::fixed(ui, board, Row::Display, busy);
            // The layout takes the whole width; pins aren't chosen there.
            let views = Views::new(ui);
            view! {
                <Page ctx=ctx row=Row::Display info=Signal::derive(move || display_info(ui)) wide=Signal::derive(move || views.layout())>
                    <DisplayForm ctx=ctx views=views />
                </Page>
            }
            .into_any()
        }
        Tab::Board => {
            view! { <BoardTab ctx=Ctx::new(ui, board, RwSignal::new(None), busy) /> }.into_any()
        }
        Tab::Firmware | Tab::Log => ().into_any(),
    }
}

/// The board's pins, next to what uses them.
#[component]
fn BoardSide(ctx: Ctx) -> impl IntoView {
    view! {
        <aside class="board-side" aria-label="Board pins">
            <PinMap ui=ctx.ui board=ctx.board draft=ctx.draft seen=ctx.seen />
        </aside>
    }
}

/// A tab with one feature: its settings, without a row to open first.
#[component]
fn Page(
    ctx: Ctx,
    row: Row,
    #[prop(into)] info: Signal<Info>,
    /// No pins to choose here now.
    #[prop(into, default = false.into())]
    wide: Signal<bool>,
    children: Children,
) -> impl IntoView {
    let pins = Memo::new(move |_| ctx.draft.with(Option::is_some) && !wide.get());
    view! {
        <div class="setup" class:editing=pins class:wide=move || !pins.get()>
            <section class="features">
                <div class="group page-feature">
                    <div class="feat-head">{feat_name(row, info)}</div>
                    <div class="feat-body">{children()}</div>
                </div>
            </section>
            <Show when=move || pins.get()><BoardSide ctx=ctx /></Show>
        </div>
    }
}

/// Where the data comes from: one BMS, over Bluetooth or a wire.
#[component]
fn BmsTab(ctx: Ctx) -> impl IntoView {
    let ui = ctx.ui;
    let pins = Memo::new(move |_| ctx.draft.with(Option::is_some));
    view! {
        <div class="setup" class:editing=pins class:wide=move || !pins.get()>
            <div class="features">
                <section class="group">
                    <h2>"BMS connection"</h2>
                    <FeatureRow ctx=ctx row=Row::Bluetooth info=Signal::derive(move || bluetooth_info(ui))>
                        <BluetoothPanel ui=ui />
                    </FeatureRow>
                    <FeatureRow ctx=ctx row=Row::Uart info=Signal::derive(move || uart_info(ui))>
                        <UartForm ctx=ctx />
                    </FeatureRow>
                </section>
                <section class="group">
                    <h2>"Use the BMS's phone app as well"</h2>
                    <FeatureRow ctx=ctx row=Row::PhoneApp info=Signal::derive(move || relay_info(ui))>
                        <RelayForm ctx=ctx />
                    </FeatureRow>
                </section>
            </div>
            <Show when=move || pins.get()><BoardSide ctx=ctx /></Show>
        </div>
    }
}

/// The board itself, and which feature uses which pin.
#[component]
fn BoardTab(ctx: Ctx) -> impl IntoView {
    let ui = ctx.ui;
    view! {
        <div class="setup" class:editing=move || ctx.draft.with(Option::is_some)>
            <div class="features">
                <section class="group">
                    <h2>{ctx.board.label}</h2>
                    {ctx.board.led_gpio().map(|led| view! { <LightRow ctx=ctx led=led /> })}
                    <FeatureRow ctx=ctx row=Row::Hotspot fixed=true info=Signal::derive(move || hotspot_info(ui))>
                        <Hotspot ctx=ctx />
                    </FeatureRow>
                    <FeatureRow ctx=ctx row=Row::Log info=Signal::derive(move || log_info(ui))>
                        <LogForm ctx=ctx />
                    </FeatureRow>
                </section>
                <section class="group">
                    <h2>"Switches and buttons for the BMS"</h2>
                    {Function::ALL.into_iter().map(|f| view! {
                        <FeatureRow ctx=ctx row=Row::Switch(f) info=Signal::derive(move || switch_info(ui, f))>
                            <SwitchForm ctx=ctx function=f />
                        </FeatureRow>
                    }).collect_view()}
                </section>
            </div>
            <BoardSide ctx=ctx />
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
    let wires = [Feature::Can, Feature::Uart, Feature::Display, Feature::Log];
    let mut wires = wires.into_iter().chain(Function::ALL.map(Feature::Switch));
    !has_bms(ui)
        && wires.all(|f| pins.get(f).is_none())
        && !ui.hid.get().is_some_and(|h| h.settings.enabled)
        && !ui.relay.with(|r| r.as_ref().is_some_and(|r| r.enabled))
}

/// Waits a little; saves check their result this often.
pub(crate) async fn tick() {
    TimeoutFuture::new(50).await;
}
