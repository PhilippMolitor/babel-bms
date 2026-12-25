//! The Backup page: saves everything set up on the board as a TOML file, and
//! puts such a file back on this board or another one.
//!
//! [`file`] is the file and [`restore`] what a restore does; both know
//! nothing of the page, and are tested against the demo's board.

mod file;
mod restore;
#[cfg(all(test, feature = "site"))]
mod tests;

use bms_ble::{Addr, BmsKind, Pin};
use bms_console::{
    AlarmSettings, AlarmsStatus, BthomeKey, BthomeStatus, CanSettings, CanStatus, Command,
    DisplayAddr, HidSettings, HomeSettings, HotspotSettings, HotspotStatus, LinkSettings,
    MqttSettings, MqttStatus, NutLogin, NutSettings, NutStatus, Pins, PinsStatus, PinsUpdate,
    RelaySettings, RelayStatus, Secret, SecretOf, Status, UartProtocol, WifiStatus,
};
use bms_display::Layout;
use bms_display::panel::PanelSettings;
use board_pins::Board;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::board::{js_err, read_file, save_file};
use crate::firmware::board_label;
use crate::state::{Conn, PairUi, Ui};
use crate::view::{icon, kind_label};
use restore::{Action, Part, Target};

/// Everything set up on a board; `None` for what a file leaves out.
#[derive(Debug, Clone, PartialEq, Default)]
struct Settings {
    /// The board and the firmware it was saved from.
    board: String,
    firmware: String,
    bms: Option<Bms>,
    alarms: Option<AlarmSettings>,
    computer: Option<HidSettings>,
    can: Option<CanSettings>,
    /// The layout only with a panel to show it on.
    display: Option<(PanelSettings, Option<Layout>)>,
    home_assistant: Option<HomeAssistant>,
    mqtt: Option<MqttSettings>,
    nut: Option<NutSettings>,
    wifi: Option<Wifi>,
    pins: Option<Pins>,
}

#[derive(Debug, Clone, PartialEq)]
struct Bms {
    link: LinkSettings,
    paired: Option<Paired>,
    phone_app: Option<RelaySettings>,
}

/// The BMS it is paired with over Bluetooth.
#[derive(Debug, Clone, PartialEq)]
struct Paired {
    kind: BmsKind,
    addr: Addr,
    pin: Option<Pin>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct HomeAssistant {
    on: bool,
    encrypt: bool,
    /// None before it was first switched on.
    key: Option<BthomeKey>,
}

#[derive(Debug, Clone, PartialEq)]
struct Wifi {
    home: Option<HomeSettings>,
    hotspot: Option<HotspotSettings>,
}

/// What the board said about its settings.
#[derive(Debug, Clone, Default)]
struct Answers {
    status: Option<Status>,
    link: Option<LinkSettings>,
    relay: Option<RelayStatus>,
    alarms: Option<AlarmsStatus>,
    hid: Option<HidSettings>,
    can: Option<CanStatus>,
    display: Option<PanelSettings>,
    layout: Option<Layout>,
    bthome: Option<BthomeStatus>,
    mqtt: Option<MqttStatus>,
    nut: Option<NutStatus>,
    wifi: Option<WifiStatus>,
    hotspot: Option<HotspotStatus>,
    pins: Option<PinsStatus>,
    secrets: Vec<Secret>,
}

impl Answers {
    fn of(ui: &Ui) -> Self {
        Self {
            status: ui.status.get_untracked(),
            link: ui.link.get_untracked(),
            relay: ui.relay.get_untracked(),
            alarms: ui.alarms.get_untracked(),
            hid: ui.hid.get_untracked().map(|h| h.settings),
            can: ui.can.get_untracked(),
            display: ui.screen.status.get_untracked().map(|s| s.settings),
            layout: ui.screen.layout.get_untracked(),
            bthome: ui.bthome.get_untracked(),
            mqtt: ui.mqtt.get_untracked(),
            nut: ui.nut.get_untracked(),
            wifi: ui.wifi.get_untracked(),
            hotspot: ui.hotspot.get_untracked(),
            pins: ui.pins.get_untracked(),
            secrets: ui.secrets.get_untracked(),
        }
    }

    /// The password or PIN for `of`; empty if there is none.
    fn secret<const N: usize>(&self, of: SecretOf) -> heapless::String<N> {
        let secret = self.secrets.iter().find(|s| s.of == of);
        secret
            .and_then(|s| s.value.as_str().try_into().ok())
            .unwrap_or_default()
    }

    /// The board's settings, once it has said all of them. `hid`: it can be
    /// a USB battery.
    fn settings(&self, board: &str, firmware: &str, hid: bool) -> Option<Settings> {
        let status = self.status.as_ref()?;
        let relay = self.relay.as_ref()?;
        let bms_pin: Pin = self.secret(SecretOf::Bms);
        let display = self.display.clone()?;
        // Its blocks come one by one.
        let layout = match display.panel {
            Some(_) => Some(self.layout.clone()?),
            None => None,
        };
        let bthome = self.bthome.as_ref()?;
        let mqtt = self.mqtt.as_ref()?;
        let nut = self.nut.as_ref()?;
        let wifi = self.wifi.as_ref()?;
        let hotspot = self.hotspot.as_ref()?;
        Some(Settings {
            board: board.into(),
            firmware: firmware.into(),
            bms: Some(Bms {
                link: self.link?,
                paired: status.paired.map(|(kind, addr)| Paired {
                    kind,
                    addr,
                    pin: (!bms_pin.is_empty()).then_some(bms_pin),
                }),
                phone_app: Some(RelaySettings {
                    enabled: relay.enabled,
                    // The usual name goes with the board, not with the file.
                    name: if relay.custom {
                        relay.name.clone()
                    } else {
                        Default::default()
                    },
                    pin: self.secret(SecretOf::App),
                }),
            }),
            alarms: Some(self.alarms.as_ref()?.settings.clone()),
            computer: if hid { Some(self.hid?) } else { None },
            can: Some(self.can?.settings),
            display: Some((display, layout)),
            home_assistant: Some(HomeAssistant {
                on: bthome.on,
                encrypt: bthome.encrypt,
                key: bthome.key,
            }),
            mqtt: Some(MqttSettings {
                enabled: mqtt.on,
                host: mqtt.host.clone(),
                port: mqtt.port,
                user: mqtt.user.clone(),
                pass: self.secret(SecretOf::Mqtt),
                prefix: mqtt.prefix.clone(),
                every_secs: mqtt.every_secs,
                retain: mqtt.retain,
                discovery: mqtt.discovery,
            }),
            nut: Some(NutSettings {
                levels: nut.levels,
                login: NutLogin {
                    user: nut.user.clone(),
                    pass: self.secret(SecretOf::Nut),
                },
            }),
            wifi: Some(Wifi {
                home: Some(HomeSettings {
                    on: wifi.on,
                    web: wifi.web,
                    page_pass: self.secret(SecretOf::Page),
                    ssid: wifi.ssid.clone(),
                    pass: self.secret(SecretOf::Wifi),
                }),
                hotspot: Some(HotspotSettings {
                    name: if hotspot.custom {
                        hotspot.name.clone()
                    } else {
                        Default::default()
                    },
                    pass: self.secret(SecretOf::Hotspot),
                }),
            }),
            pins: Some(self.pins?.pins),
        })
    }
}

impl Settings {
    /// What the file has for `part`, in a line.
    fn summary(&self, part: Part) -> String {
        let on = |on: bool, more: String| {
            if on {
                format!("On, {more}")
            } else {
                "Off".into()
            }
        };
        let text = match part {
            Part::Bms => self.bms.as_ref().map(|b| match (&b.paired, b.link.wired) {
                (_, true) => match b.link.protocol {
                    UartProtocol::Jbd => "JBD on UART".into(),
                    UartProtocol::DalyA5 => "Daly on UART".into(),
                },
                (Some(p), false) => format!("{} {}", kind_label(p.kind), DisplayAddr(p.addr)),
                (None, false) => "Not paired".into(),
            }),
            Part::Alarms => self.alarms.as_ref().map(|a| {
                let n = a.rules.0.len();
                let s = if n == 1 { "" } else { "s" };
                on(a.enabled, format!("{n} alarm{s}"))
            }),
            Part::Can => self.can.map(|c| {
                on(
                    c.enabled,
                    format!("{}, {} kbit/s", c.protocol.as_str(), c.kbps),
                )
            }),
            Part::HomeAssistant => self.home_assistant.map(|h| {
                let how = if h.encrypt {
                    "encrypted"
                } else {
                    "not encrypted"
                };
                on(h.on, how.into())
            }),
            Part::Mqtt => self
                .mqtt
                .as_ref()
                .map(|m| on(m.enabled, format!("{}:{}", m.host, m.port))),
            Part::Nut => self
                .nut
                .as_ref()
                .map(|n| on(n.levels.enabled, percents(n.levels))),
            Part::Display => self.display.as_ref().map(|(p, l)| {
                let blocks = l.as_ref().map_or(0, |l| l.blocks.len());
                match p.panel {
                    Some(p) => format!("{}, {blocks} blocks", p.name),
                    None => "None".into(),
                }
            }),
            Part::Pins => self.pins.as_ref().map(|p| {
                let list = restore::features(p).join(", ");
                if list.is_empty() {
                    "None in use".into()
                } else {
                    list
                }
            }),
            Part::Computer => self.computer.map(|h| on(h.enabled, percents(h))),
            Part::Wifi => self.wifi.as_ref().map(|w| match &w.home {
                Some(h) if !h.ssid.is_empty() => {
                    let off = if h.on { "" } else { " (off)" };
                    format!("{}{off}, hotspot", h.ssid)
                }
                _ => "Hotspot".into(),
            }),
        };
        text.unwrap_or_default()
    }
}

fn percents(h: HidSettings) -> String {
    format!(
        "warns at {} %, shuts down at {} %",
        h.warning_percent, h.shutdown_percent
    )
}

/// Today, as `2026-12-25`.
fn today() -> String {
    let d = js_sys::Date::new_0();
    format!(
        "{}-{:02}-{:02}",
        d.get_full_year(),
        d.get_month() + 1,
        d.get_date()
    )
}

/// Asks the board for the passwords and saves everything as a file.
async fn save(ui: Ui) -> Result<(), String> {
    ui.secrets.set(Vec::new());
    ui.secrets_count.set(None);
    let all = |ui: &Ui| ui.secrets_count.with_untracked(Option::is_some);
    let asked = ui.change(Command::Secrets, all).await;
    let now = Answers::of(&ui);
    ui.secrets.set(Vec::new());
    asked.map_err(|e| {
        if e.contains("unknown command") {
            "This board's firmware can't hand out its settings yet. Update it on the Firmware page, then try again.".into()
        } else {
            e
        }
    })?;
    if ui.secrets_count.get_untracked().map(usize::from) != Some(now.secrets.len()) {
        return Err("Some of the board's answers got lost. Try again.".into());
    }
    let (Conn::Connected { version, board }, Some(caps)) =
        (ui.conn.get_untracked(), ui.caps.get_untracked())
    else {
        return Err("The board is gone. Connect it and try again.".into());
    };
    let settings = now
        .settings(&board, &version, caps.hid)
        .ok_or("The board is still telling its settings. Try again in a moment.")?;
    let date = today();
    let text = file::write(&settings, &date)?;
    let host = now.wifi.map(|w| w.host.to_string()).unwrap_or_default();
    save_file(&format!("{host}-{date}.toml"), &text);
    Ok(())
}

/// How long the board may take to pair: it gives up by itself after 45 s.
const PAIR_SECS: u32 = 60;

async fn run(ui: Ui, action: Action) -> Result<(), String> {
    match action {
        Action::Send {
            command,
            done,
            answer,
        } => {
            let before = ui.answers.get_untracked();
            ui.change(*command, move |ui| {
                (!answer || ui.answers.get_untracked() != before) && done(&Answers::of(ui))
            })
            .await
        }
        Action::Pair(command) => {
            ui.pair.set(PairUi::Busy);
            ui.clear_data();
            crate::board::send(command);
            let busy = |ui: &Ui| ui.pair.get_untracked() != PairUi::Busy;
            let answered = ui.wait(PAIR_SECS, busy).await;
            let result = ui.pair.get_untracked();
            ui.pair.set(PairUi::None);
            answered?;
            match result {
                PairUi::Failed(why) => Err(format!("Not paired. {why}")),
                _ => Ok(()),
            }
        }
        Action::Layout(l) => ui.screen.replace(ui, *l).await,
        Action::Pins(pins) => ui.change_pins(PinsUpdate::all(pins)).await,
        Action::Computer(s) => {
            crate::computer::apply(ui, restore::levels(s), move |h| h == s).await
        }
    }
}

/// How far the restore of a part is.
#[derive(Debug, Clone, PartialEq)]
enum Step {
    Waiting,
    Running,
    Done,
    Failed(String),
}

/// A file that was read, and which of its parts to restore.
#[derive(Clone)]
struct Picked {
    name: String,
    settings: StoredValue<Settings>,
    parts: Vec<(Part, RwSignal<bool>, RwSignal<Step>)>,
}

impl Picked {
    fn wants(&self, part: Part) -> bool {
        self.parts.iter().any(|(p, on, _)| *p == part && on.get())
    }
}

/// Reads the file; everything wrong with it if it can't be used.
async fn open(f: web_sys::File) -> Result<Picked, Vec<String>> {
    let one = |e: &str| vec![e.to_string()];
    if f.size() > file::MAX_FILE as f64 {
        return Err(one("It is too large to be a backup."));
    }
    let bytes = read_file(&f).await.map_err(|e| vec![js_err(e)])?;
    let text = String::from_utf8(js_sys::Uint8Array::new(&bytes).to_vec())
        .map_err(|_| one("It isn't a text file."))?;
    let settings = file::read(&text)?;
    let parts = settings.parts().into_iter();
    Ok(Picked {
        name: f.name(),
        parts: parts
            .map(|p| (p, RwSignal::new(true), RwSignal::new(Step::Waiting)))
            .collect(),
        settings: StoredValue::new(settings),
    })
}

#[component]
pub(crate) fn BackupPage(
    ui: Ui,
    board: &'static Board,
    /// A save is under way on any of the pages.
    busy: RwSignal<bool>,
) -> impl IntoView {
    view! {
        <div class="setup wide">
            <div class="features">
                <SaveGroup ui=ui busy=busy />
                <RestoreGroup ui=ui board=board busy=busy />
            </div>
        </div>
    }
}

#[component]
fn SaveGroup(ui: Ui, busy: RwSignal<bool>) -> impl IntoView {
    let result = RwSignal::new(None::<Result<(), String>>);
    let start = move |_| {
        spawn_local(async move {
            busy.set(true);
            result.set(None);
            let r = save(ui).await;
            busy.set(false);
            // The page may be gone with its board by now.
            let _ = result.try_set(Some(r));
        });
    };
    view! {
        <section class="group">
            <h2>"Save"</h2>
            <p class="hint">"Everything set up on this board, in one TOML file you can read and edit. Your passwords, PINs and keys are in it in plain text, so keep it private."</p>
            <div class="actions">
                <button type="button" class="btn primary" disabled=move || busy.get() on:click=start>
                    {icon("download")}"Save to a file"
                </button>
                <span class="saved" role="status">
                    {move || (result.get() == Some(Ok(()))).then(|| view! { {icon("check")}"Saved" })}
                </span>
            </div>
            {move || result.get().and_then(Result::err).map(|e| view! {
                <p class="status bad" role="alert">{icon("alert")}<span>{e}</span></p>
            })}
        </section>
    }
}

#[component]
fn RestoreGroup(ui: Ui, board: &'static Board, busy: RwSignal<bool>) -> impl IntoView {
    let picked = RwSignal::new(None::<Result<Picked, (String, Vec<String>)>>);
    // Shown until another file is picked.
    let over = RwSignal::new(false);
    let pick = move |ev| {
        let input: web_sys::HtmlInputElement = event_target(&ev);
        let Some(f) = input.files().and_then(|l| l.get(0)) else {
            return;
        };
        // So the same file can be picked again once it is corrected.
        input.set_value("");
        spawn_local(async move {
            let name = f.name();
            let read = open(f).await.map_err(|e| (name, e));
            let _ = over.try_set(false);
            let _ = picked.try_set(Some(read));
        });
    };
    let target = move || Target {
        board,
        hid: ui
            .caps
            .with_untracked(|c| c.as_ref().is_some_and(|c| c.hid)),
    };
    let start = move |p: Picked| {
        spawn_local(async move {
            busy.set(true);
            let (to, now) = (target(), Answers::of(&ui));
            let pins = untrack(|| p.wants(Part::Pins));
            for (part, on, step) in &p.parts {
                if !on.get_untracked() {
                    continue;
                }
                let plan = p.settings.with_value(|s| s.plan(*part, to, &now, pins));
                if plan.actions.is_empty() {
                    // Its note says why.
                    continue;
                }
                step.set(Step::Running);
                let mut end = Step::Done;
                for action in plan.actions {
                    // The rest of it may still work.
                    if let Err(e) = run(ui, action).await {
                        end = Step::Failed(e);
                    }
                }
                step.set(end);
                if ui.caps.with_untracked(Option::is_none) {
                    // The board didn't come back from a restart; the page
                    // says so, and this part of it is gone.
                    break;
                }
            }
            busy.set(false);
            let _ = over.try_set(true);
        });
    };
    view! {
        <section class="group">
            <h2>"Restore"</h2>
            <p class="hint">"Puts a saved file back on this board, or on another one. You choose what to restore before anything changes."</p>
            <div class="actions">
                <label class="btn file-btn" class:disabled=move || busy.get()>
                    {icon("file")}
                    {move || if picked.with(Option::is_some) { "Choose another file" } else { "Choose a file" }}
                    <input type="file" class="sr-only" accept=".toml,application/toml,text/plain" disabled=move || busy.get() on:change=pick />
                </label>
            </div>
            {move || picked.get().map(|p| match p {
                Err((name, problems)) => view! { <Problems name=name problems=problems /> }.into_any(),
                Ok(p) => {
                    let (go, chosen) = (p.clone(), p.clone());
                    let none = move || !chosen.parts.iter().any(|(_, on, _)| on.get());
                    view! {
                        <Parts ui=ui p=p target=target() busy=busy over=over />
                        <Show when=move || !over.get()>
                            <div class="actions">
                                <button type="button" class="btn primary"
                                    disabled={let none = none.clone(); move || busy.get() || none()}
                                    on:click={let go = go.clone(); move |_| start(go.clone())}>
                                    {move || if ui.restarting.get() { "Restarting the board…" } else if busy.get() { "Restoring…" } else { "Restore" }}
                                </button>
                                <button type="button" class="btn quiet" disabled=move || busy.get() on:click=move |_| picked.set(None)>"Cancel"</button>
                            </div>
                        </Show>
                    }.into_any()
                }
            })}
        </section>
    }
}

/// Why a file can't be used.
#[component]
fn Problems(name: String, problems: Vec<String>) -> impl IntoView {
    view! {
        <div class="alert bad" role="alert">
            {icon("alert")}
            <div>
                <p><b>{name}</b>" can't be restored. Nothing was changed."</p>
                <ul class="problems">{problems.into_iter().map(|p| view! { <li>{p}</li> }).collect_view()}</ul>
            </div>
        </div>
    }
}

/// What is in a file: what to restore of it, then how that went.
#[component]
fn Parts(
    ui: Ui,
    p: Picked,
    target: Target,
    busy: RwSignal<bool>,
    over: RwSignal<bool>,
) -> impl IntoView {
    let (board, firmware) = p
        .settings
        .with_value(|s| (s.board.clone(), s.firmware.clone()));
    let other = board != target.board.name;
    let from = format!("From {} {firmware}", board_label(&board));
    let failed = {
        let p = p.clone();
        move || {
            p.parts
                .iter()
                .any(|(.., s)| matches!(s.get(), Step::Failed(_)))
        }
    };
    let rows = p.parts.clone().into_iter().map(|(part, on, step)| {
        let summary = p.settings.with_value(|s| s.summary(part));
        let p = p.clone();
        let notes = Memo::new(move |_| {
            // Pins left out or in change what a wired BMS can do.
            let pins = p.wants(Part::Pins);
            // Read again once it is through: a BMS that is paired is no note.
            if !on.get() || step.get() == Step::Running {
                return Vec::new();
            }
            let now = Answers::of(&ui);
            p.settings.with_value(|s| s.plan(part, target, &now, pins).notes)
        });
        view! {
            <label class="part-pick" class:off=move || !on.get()>
                <input type="checkbox"
                    prop:checked=move || on.get()
                    disabled=move || busy.get() || over.get()
                    on:change=move |ev| on.set(event_target_checked(&ev)) />
                <span>
                    <b>{part.label()}</b>
                    <small>{summary}</small>
                    {move || notes.get().into_iter().map(|n| view! { <small class="note">{n}</small> }).collect_view()}
                    {move || match step.get() {
                        Step::Failed(e) => Some(view! { <small class="failed">{e}</small> }),
                        _ => None,
                    }}
                </span>
                {move || match step.get() {
                    Step::Waiting => ().into_any(),
                    Step::Running => view! { <span class="spinner" aria-label="Restoring"></span> }.into_any(),
                    Step::Done => view! { <span class="done" role="img" aria-label="Restored">{icon("check")}</span> }.into_any(),
                    Step::Failed(_) => view! { <span class="failed" role="img" aria-label="Failed">{icon("alert")}</span> }.into_any(),
                }}
            </label>
        }
    }).collect_view();
    view! {
        <div class="backup-file">
            <b>{p.name.clone()}</b>
            <small>{from}</small>
        </div>
        {other.then(|| view! {
            <p class="status warn">{icon("alert")}<span>{format!(
                "This board is another model ({}). Check the pins before you connect anything to them.",
                target.board.label
            )}</span></p>
        })}
        <div class="part-picks">{rows}</div>
        <p class="hint">"What you leave out, and what the file doesn't have, stays as it is on the board."</p>
        {move || ui.onboard.get().then(|| view! {
            <p class="status warn">{icon("wifi")}<span>"You are connected over WiFi. The board may restart or change networks, so you may have to join its network again."</span></p>
        })}
        {move || over.get().then(|| if failed() {
            view! { <p class="status warn" role="status">{icon("alert")}<span>"Restored, except for what is marked above."</span></p> }.into_any()
        } else {
            view! { <p class="status good" role="status">{icon("check")}<span>"Restored."</span></p> }.into_any()
        })}
    }
}
