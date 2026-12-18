//! BabelBMS setup, in the browser (Chrome or Edge).
//!
//! - Talks to the board over a line protocol (`crates/bms-console`), today
//!   over its USB serial port (Web Serial): the board scans for BMSes over
//!   Bluetooth, pairs with the chosen one and its PIN, streams live data and
//!   takes the VESC CAN settings.
//! - Installs firmware from the latest GitHub Release, served next to this page:
//!   the board restarts into the ESP32-S3 ROM download mode and esptool-js
//!   writes the image (`src/platform.js`).

use std::cell::RefCell;

use bms_ble::BmsKind;
use bms_console::{
    CanBus, CanSettings, CanStatus, CanUpdate, Command, DisplayAddr, LinkState, PairError, Reply,
    Status,
};
use bms_core::BatteryState;
use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

/// Written by `cargo xtask dist` for each release; the Pages build serves the
/// latest release's copy (`.github/workflows/pages.yml`).
const INDEX_URL: &str = "firmware/index.json";

#[wasm_bindgen(module = "/src/platform.js")]
extern "C" {
    #[wasm_bindgen(js_name = serialAvailable)]
    fn serial_available() -> bool;

    /// The board's USB serial port, one text line per message.
    #[wasm_bindgen(js_name = SerialLink)]
    type Board;
    #[wasm_bindgen(constructor, js_class = "SerialLink")]
    fn new(on_line: &Closure<dyn FnMut(String)>, on_close: &Closure<dyn FnMut()>) -> Board;
    #[wasm_bindgen(method, catch, js_class = "SerialLink")]
    async fn open(this: &Board, reuse: bool) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(method, catch, js_class = "SerialLink")]
    async fn send(this: &Board, line: &str) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(method, js_class = "SerialLink")]
    async fn close(this: &Board);

    #[wasm_bindgen(js_name = pickRomPort, catch)]
    async fn pick_rom_port() -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = flashImage, catch)]
    async fn flash_image(
        port: &JsValue,
        bytes: &js_sys::Uint8Array,
        offset: u32,
        on_progress: &Closure<dyn FnMut(f64, f64)>,
        on_log: &Closure<dyn FnMut(String)>,
    ) -> Result<JsValue, JsValue>;
}

thread_local! {
    static BOARD: RefCell<Option<Board>> = const { RefCell::new(None) };
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
struct Index {
    repo: String,
    releases: Vec<Release>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
struct Release {
    tag: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: String,
    url: String,
    targets: Vec<TargetEntry>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
struct TargetEntry {
    /// The board, such as `esp32s3-supermini`.
    target: String,
    #[serde(default)]
    description: String,
    /// Path of the image, relative to this page.
    path: String,
    /// Flash address the image goes to.
    #[serde(default)]
    offset: u32,
}

#[derive(Debug, Clone, PartialEq)]
enum Conn {
    Disconnected,
    Connecting,
    Connected {
        version: String,
        link: String,
    },
    /// The port opened but the firmware doesn't answer: too old for setup.
    Silent,
}

#[derive(Debug, Clone, PartialEq)]
struct Device {
    kind: BmsKind,
    addr: bms_ble::Addr,
    rssi: i8,
    name: String,
}

#[derive(Debug, Clone, PartialEq)]
enum PairUi {
    None,
    Busy(String),
    Done(String),
    Failed(String),
}

/// Everything the page shows; all `Copy` handles.
#[derive(Clone, Copy)]
struct Ui {
    conn: RwSignal<Conn>,
    status: RwSignal<Option<Status>>,
    devices: RwSignal<Vec<Device>>,
    scanning: RwSignal<bool>,
    pair: RwSignal<PairUi>,
    data: RwSignal<Option<BatteryState>>,
    can: RwSignal<Option<CanStatus>>,
    error: RwSignal<String>,
    log: RwSignal<Vec<String>>,
}

fn main() {
    console_error_panic_hook::set_once();
    mount_to_body(App);
}

fn js_err(e: JsValue) -> String {
    e.as_string()
        .or_else(|| {
            e.dyn_ref::<js_sys::Error>()
                .map(|e| String::from(e.message()))
        })
        .unwrap_or_else(|| format!("{e:?}"))
}

async fn fetch_bytes(url: &str) -> Result<Vec<u8>, String> {
    let window = web_sys::window().ok_or("no window")?;
    let resp: web_sys::Response = JsFuture::from(window.fetch_with_str(url))
        .await
        .map_err(js_err)?
        .dyn_into()
        .map_err(js_err)?;
    if !resp.ok() {
        return Err(format!("{url}: HTTP {}", resp.status()));
    }
    let buf = JsFuture::from(resp.array_buffer().map_err(js_err)?)
        .await
        .map_err(js_err)?;
    Ok(js_sys::Uint8Array::new(&buf).to_vec())
}

fn send(cmd: Command) {
    let line = cmd.to_line();
    spawn_local(async move {
        let board = BOARD.with(|b| {
            b.borrow()
                .as_ref()
                .map(|b| JsValue::from(b).unchecked_into::<Board>())
        });
        if let Some(b) = board {
            let _ = b.send(&line).await;
        }
    });
}

impl Ui {
    fn on_line(&self, line: String) {
        self.log.update(|l| {
            l.push(line.clone());
            let n = l.len();
            if n > 40 {
                l.drain(..n - 40);
            }
        });
        let Some(reply) = Reply::parse(&line) else {
            return;
        };
        match reply {
            Reply::Hello { version, link } => self.conn.set(Conn::Connected {
                version: version.to_string(),
                link: link.to_string(),
            }),
            Reply::Status(s) => self.status.set(Some(s)),
            Reply::Device {
                kind,
                addr,
                rssi,
                name,
            } => self.devices.update(|d| {
                d.push(Device {
                    kind,
                    addr,
                    rssi,
                    name: name.to_string(),
                })
            }),
            Reply::ScanDone { .. } => self.scanning.set(false),
            Reply::Paired { kind, addr, pin } => self.pair.set(PairUi::Done(format!(
                "Paired with the {} BMS {}{}. Live data follows below.",
                kind_label(kind),
                DisplayAddr(addr),
                if pin { ", PIN saved" } else { "" }
            ))),
            Reply::PairFailed(e) => self.pair.set(PairUi::Failed(pair_error(e).into())),
            Reply::Data(s) => self.data.set(Some(s)),
            Reply::Can(c) => self.can.set(Some(c)),
            Reply::Ok => {}
            Reply::Err(m) => {
                self.scanning.set(false);
                self.error.set(format!("The board says: {m}"));
            }
        }
    }

    async fn connect(self, reuse: bool) -> Result<(), String> {
        self.error.set(String::new());
        self.conn.set(Conn::Connecting);
        let ui = self;
        let on_line = Closure::<dyn FnMut(String)>::new(move |l| ui.on_line(l));
        let on_close = Closure::<dyn FnMut()>::new(move || {
            BOARD.with(|b| b.borrow_mut().take());
            ui.conn.set(Conn::Disconnected);
            ui.status.set(None);
            ui.data.set(None);
            ui.can.set(None);
            ui.scanning.set(false);
        });
        let board = Board::new(&on_line, &on_close);
        // The board lives as long as the page; so do its callbacks.
        on_line.forget();
        on_close.forget();
        let opened = board.open(reuse).await;
        match opened {
            Ok(v) if v.as_bool() == Some(false) => {
                self.conn.set(Conn::Disconnected);
                return Err("no board".into());
            }
            Ok(_) => {}
            Err(e) => {
                self.conn.set(Conn::Disconnected);
                return Err(js_err(e));
            }
        }
        BOARD.with(|b| *b.borrow_mut() = Some(board));
        send(Command::Hello);
        send(Command::Status);
        send(Command::Watch(true));
        send(Command::Can(CanUpdate::default()));
        TimeoutFuture::new(1500).await;
        if self.conn.get_untracked() == Conn::Connecting {
            self.conn.set(Conn::Silent);
        }
        Ok(())
    }
}

fn kind_label(k: BmsKind) -> &'static str {
    match k {
        BmsKind::Jbd => "JBD",
        BmsKind::Jk => "JK",
    }
}

fn pair_error(e: PairError) -> &'static str {
    match e {
        PairError::Connect => {
            "Couldn't connect. Is the BMS in range, and is the phone app closed? A BMS takes one connection at a time."
        }
        PairError::NotABms => "That device doesn't have the BMS's Bluetooth service.",
        PairError::NoData => "Connected, but the BMS sent no valid data.",
        PairError::WrongPin => {
            "The BMS is password protected and the PIN didn't work (the factory PINs were tried too)."
        }
        PairError::Failed => "Bluetooth error or timeout. Try again.",
    }
}

fn state_label(s: LinkState) -> &'static str {
    match s {
        LinkState::Idle => "not paired",
        LinkState::Discovering => "looking for a BMS",
        LinkState::Scanning => "scanning",
        LinkState::Pairing => "pairing",
        LinkState::Connecting => "connecting to the BMS",
        LinkState::Connected => "connected",
        LinkState::Locked => "BMS is password protected: pair again with its PIN",
        LinkState::Uart => "wired UART",
    }
}

#[component]
fn App() -> impl IntoView {
    let ui = Ui {
        conn: RwSignal::new(Conn::Disconnected),
        status: RwSignal::new(None),
        devices: RwSignal::new(Vec::new()),
        scanning: RwSignal::new(false),
        pair: RwSignal::new(PairUi::None),
        data: RwSignal::new(None),
        can: RwSignal::new(None),
        error: RwSignal::new(String::new()),
        log: RwSignal::new(Vec::new()),
    };
    let index = RwSignal::new(None::<Result<Index, String>>);
    spawn_local(async move {
        let r = fetch_bytes(INDEX_URL)
            .await
            .and_then(|b| serde_json::from_slice::<Index>(&b).map_err(|e| e.to_string()));
        index.set(Some(r));
    });
    // Reconnect silently to a board this page was allowed to use before.
    if serial_available() {
        spawn_local(async move {
            let _ = ui.connect(true).await;
        });
    }

    let connect = move |_| {
        spawn_local(async move {
            if let Err(e) = ui.connect(false).await
                && !e.contains("No port selected")
            {
                ui.error.set(e);
            }
        });
    };
    let disconnect = move |_| {
        spawn_local(async move {
            let board = BOARD.with(|b| b.borrow_mut().take());
            if let Some(b) = board {
                b.close().await;
            }
        });
    };

    let connected = move || matches!(ui.conn.get(), Conn::Connected { .. });
    let ble = move || matches!(ui.conn.get(), Conn::Connected { link, .. } if link == "ble");

    view! {
        <main>
            <h1>"BabelBMS setup"</h1>
            <p class="lead">
                "Connect the board with USB to pair it with your BMS, set up the VESC CAN link, check the live data and update its firmware. "
                "Works in Chrome and Edge on Windows, macOS and Linux."
            </p>
            {(!serial_available()).then(|| view! {
                <p class="error">"This browser can't talk to USB serial devices. Open this page in Chrome or Edge."</p>
            })}

            <section>
                <h2>"Board"</h2>
                {move || match ui.conn.get() {
                    Conn::Disconnected => view! {
                        <p>
                            <button class="primary" on:click=connect disabled=!serial_available()>"Connect board…"</button>
                            <span class="hint">" Pick “BabelBMS Battery” in the list."</span>
                        </p>
                    }.into_any(),
                    Conn::Connecting => view! { <p>"Connecting…"</p> }.into_any(),
                    Conn::Silent => view! {
                        <p class="error">
                            "The board doesn't answer. Its firmware is probably older than the setup feature: update it below."
                        </p>
                        <button on:click=disconnect>"Disconnect"</button>
                    }.into_any(),
                    Conn::Connected { version, link } => view! {
                        <p class="ok">
                            "Connected: firmware " {version} ", " {if link == "ble" { "Bluetooth" } else { "wired UART" }} " build. "
                            <button on:click=disconnect>"Disconnect"</button>
                        </p>
                        {move || ui.status.get().map(|s| view! {
                            <p>
                                "Status: " <b>{state_label(s.state)}</b>
                                {s.paired.map(|(kind, addr)| format!(
                                    ". Paired with the {} BMS {}{}.",
                                    kind_label(kind),
                                    DisplayAddr(addr),
                                    if s.pin { " (PIN saved)" } else { "" }
                                ))}
                            </p>
                        })}
                    }.into_any(),
                }}
            </section>

            <Show when=ble>
                <Pairing ui=ui />
            </Show>
            <Show when=connected>
                <CanPanel ui=ui />
                <LiveData ui=ui />
            </Show>
            <Firmware ui=ui index=index />

            {move || (!ui.error.get().is_empty()).then(|| view! { <p class="error">{ui.error.get()}</p> })}

            <details>
                <summary>"Board messages"</summary>
                <pre class="log">{move || ui.log.get().join("\n")}</pre>
            </details>
        </main>
    }
}

#[component]
fn Pairing(ui: Ui) -> impl IntoView {
    let pin = RwSignal::new(String::new());
    let scan = move |_| {
        ui.devices.set(Vec::new());
        ui.scanning.set(true);
        ui.pair.set(PairUi::None);
        send(Command::Scan { secs: 8 });
    };
    let forget = move |_| {
        ui.pair.set(PairUi::None);
        ui.data.set(None);
        send(Command::Forget);
    };
    let pair_with = move |d: Device| {
        let p = pin.get_untracked().trim().to_string();
        let pin = if p.is_empty() || d.kind != BmsKind::Jbd {
            None
        } else {
            match bms_ble::Pin::try_from(p.as_str()) {
                Ok(p) => Some(p),
                Err(_) => {
                    ui.pair.set(PairUi::Failed(
                        "The PIN can be at most 16 characters.".into(),
                    ));
                    return;
                }
            }
        };
        ui.pair.set(PairUi::Busy(format!(
            "Connecting to {} and checking that it answers… (up to 45 s)",
            if d.name.is_empty() {
                DisplayAddr(d.addr).to_string()
            } else {
                d.name.clone()
            }
        )));
        ui.data.set(None);
        send(Command::Pair {
            kind: d.kind,
            addr: d.addr,
            pin,
        });
    };

    view! {
        <section>
            <h2>"Pair with your BMS"</h2>
            <p class="hint">
                "Close the Xiaoxiang or JK app first: a BMS accepts one Bluetooth connection at a time."
            </p>
            <div class="row">
                <button class="primary" on:click=scan disabled=move || ui.scanning.get()>
                    {move || if ui.scanning.get() { "Scanning…" } else { "Scan for BMSes" }}
                </button>
                <label>
                    "PIN (JBD, if it has one) "
                    <input
                        class="pin"
                        maxlength="16"
                        autocomplete="off"
                        placeholder="none"
                        prop:value=move || pin.get()
                        on:input=move |ev| pin.set(event_target_value(&ev))
                    />
                </label>
                <button on:click=forget>"Forget pairing"</button>
            </div>
            <p class="hint">"Without a PIN the board tries the factory PINs 123456, 123123 and 000000. JK BMSes need no PIN."</p>
            {move || {
                let list = ui.devices.get();
                (!list.is_empty()).then(|| view! {
                    <table>
                        <thead><tr><th>"Name"</th><th>"Type"</th><th>"Signal"</th><th>"Address"</th><th></th></tr></thead>
                        <tbody>
                            {list.into_iter().map(|d| {
                                let paired = ui.status.get().and_then(|s| s.paired).map(|(_, a)| a) == Some(d.addr);
                                let dev = d.clone();
                                view! {
                                    <tr class:paired=paired>
                                        <td>{if d.name.is_empty() { "(no name)".to_string() } else { d.name.clone() }}</td>
                                        <td>{kind_label(d.kind)}</td>
                                        <td>{format!("{} dBm", d.rssi)}</td>
                                        <td class="mono">{DisplayAddr(d.addr).to_string()}</td>
                                        <td>
                                            <button
                                                disabled=move || matches!(ui.pair.get(), PairUi::Busy(_))
                                                on:click=move |_| pair_with(dev.clone())
                                            >{if paired { "Pair again" } else { "Pair" }}</button>
                                        </td>
                                    </tr>
                                }
                            }).collect_view()}
                        </tbody>
                    </table>
                })
            }}
            {move || (!ui.scanning.get() && ui.devices.get().is_empty() && ui.log.get().iter().any(|l| l.starts_with("SCAN count=0"))).then(|| view! {
                <p>"No JBD or JK BMS found. Is it awake (some sleep until current flows) and in range?"</p>
            })}
            {move || match ui.pair.get() {
                PairUi::None => ().into_any(),
                PairUi::Busy(m) => view! { <p class="notice">{m}</p> }.into_any(),
                PairUi::Done(m) => view! { <p class="ok">{m}</p> }.into_any(),
                PairUi::Failed(m) => view! { <p class="error">{m}</p> }.into_any(),
            }}
        </section>
    }
}

fn fmt_milli(v: i64, unit: &str) -> String {
    format!("{:.2} {unit}", v as f64 / 1000.0)
}

#[component]
fn LiveData(ui: Ui) -> impl IntoView {
    view! {
        <section>
            <h2>"Live data"</h2>
            {move || match ui.data.get() {
                None => view! { <p class="hint">"No data from the BMS yet."</p> }.into_any(),
                Some(s) => {
                    let watts = s.voltage_mv as f64 * s.current_ma as f64 / 1e6;
                    let min = s.cell_mv.iter().min().copied();
                    let max = s.cell_mv.iter().max().copied();
                    view! {
                        <div class="tiles">
                            <div class="tile"><span>"Charge"</span><b>{format!("{} %", s.soc_percent)}</b></div>
                            <div class="tile"><span>"Voltage"</span><b>{fmt_milli(s.voltage_mv as i64, "V")}</b></div>
                            <div class="tile"><span>"Current"</span><b>{fmt_milli(s.current_ma as i64, "A")}</b></div>
                            <div class="tile"><span>"Power"</span><b>{format!("{watts:.0} W")}</b></div>
                            <div class="tile"><span>"Remaining"</span><b>{format!("{:.1} / {:.1} Ah", s.remaining_mah as f64 / 1000.0, s.full_charge_mah as f64 / 1000.0)}</b></div>
                            <div class="tile"><span>"Cycles"</span><b>{s.cycle_count}</b></div>
                        </div>
                        <p>
                            "Charge FET " {if s.charge_fet_on { "on" } else { "off" }}
                            ", discharge FET " {if s.discharge_fet_on { "on" } else { "off" }}
                            {s.faults.any().then_some(", protection active")}
                            "."
                        </p>
                        {(!s.cell_mv.is_empty()).then(|| view! {
                            <p>
                                {format!("{} cells", s.cell_mv.len())}
                                {min.zip(max).map(|(a, b)| format!(", {a}–{b} mV (Δ {} mV)", b - a))}
                            </p>
                            <div class="cells">
                                {s.cell_mv.iter().enumerate().map(|(i, mv)| {
                                    let edge = Some(*mv) == min || Some(*mv) == max;
                                    view! { <div class="cell" class:edge=edge><span>{i + 1}</span>{format!("{:.3}", *mv as f64 / 1000.0)}</div> }
                                }).collect_view()}
                            </div>
                        })}
                        {(!s.temperatures.is_empty()).then(|| view! {
                            <p>
                                "Temperatures: "
                                {s.temperatures.iter().map(|t| format!("{:.1} °C", t.0 as f64 / 10.0)).collect::<Vec<_>>().join(", ")}
                            </p>
                        })}
                    }.into_any()
                }
            }}
        </section>
    }
}

fn bus_label(b: CanBus) -> &'static str {
    match b {
        CanBus::Off => "switched off",
        CanBus::Waiting => "waiting for BMS data",
        CanBus::Ok => "sending, the bus acknowledges",
        CanBus::NoAck => {
            "nobody acknowledges: check the wiring, the 120 Ω termination and the bitrate"
        }
        CanBus::BusOff => "too many bus errors, recovering: check the wiring and the bitrate",
    }
}

/// How often the CAN panel asks the board for the bus state.
const CAN_POLL_MS: u32 = 2000;

#[component]
fn CanPanel(ui: Ui) -> impl IntoView {
    // The settings as edited here; `None` follows the board's.
    let draft = RwSignal::new(None::<CanSettings>);
    let saving = RwSignal::new(false);
    Effect::new(move || {
        if let Some(c) = ui.can.get() {
            if draft.get_untracked().is_none() || saving.get_untracked() {
                draft.set(Some(c.settings));
            }
            saving.set(false);
        }
    });
    // Keep the bus state fresh while this panel is shown.
    spawn_local(async move {
        loop {
            TimeoutFuture::new(CAN_POLL_MS).await;
            if !matches!(ui.conn.get_untracked(), Conn::Connected { .. }) {
                break;
            }
            send(Command::Can(CanUpdate::default()));
        }
    });

    let edit = move |f: &dyn Fn(&mut CanSettings)| {
        draft.update(|d| {
            if let Some(d) = d {
                f(d);
            }
        })
    };
    let changed = move || {
        draft
            .get()
            .zip(ui.can.get())
            .is_some_and(|(d, c)| d != c.settings)
    };
    let save = move |_| {
        if let Some(d) = draft.get_untracked() {
            saving.set(true);
            send(Command::Can(CanUpdate {
                enabled: Some(d.enabled),
                node_id: Some(d.node_id),
                kbps: Some(d.kbps),
                rate_hz: Some(d.rate_hz),
            }));
        }
    };
    let revert = move |_| draft.set(ui.can.get_untracked().map(|c| c.settings));

    view! {
        <section>
            <h2>"VESC CAN"</h2>
            <p class="hint">
                "The board shows up on the VESC's CAN bus as a VESC BMS, so the controller sees the pack's "
                "voltages, current, temperatures and charge, and can limit current by them. Wire an SN65HVD230: "
                "CTX to GPIO4, CRX to GPIO5, CANH and CANL to the VESC."
            </p>
            {move || match (draft.get(), ui.can.get()) {
                (Some(d), Some(c)) => view! {
                    <div class="grid">
                        <label class="check">
                            <input
                                type="checkbox"
                                prop:checked=d.enabled
                                on:change=move |ev| { let on = event_target_checked(&ev); edit(&|s| s.enabled = on) }
                            />
                            " Send BMS data on CAN"
                        </label>
                        <label>
                            "Node ID"
                            <input
                                type="number"
                                min="0"
                                max="254"
                                prop:value=d.node_id.to_string()
                                on:change=move |ev| {
                                    if let Ok(id) = event_target_value(&ev).parse::<u8>() {
                                        edit(&|s| s.node_id = id.min(254));
                                    }
                                }
                            />
                        </label>
                        <label>
                            "Bitrate"
                            <select
                                prop:value=d.kbps.to_string()
                                on:change=move |ev| {
                                    if let Ok(k) = event_target_value(&ev).parse::<u16>() {
                                        edit(&|s| s.kbps = k);
                                    }
                                }
                            >
                                {vesc_can::BITRATES_KBPS.iter().map(|k| view! {
                                    <option value=k.to_string() selected=*k == d.kbps>{format!("{k} kbit/s")}</option>
                                }).collect_view()}
                            </select>
                        </label>
                        <label>
                            "Updates per second"
                            <input
                                type="number"
                                min="1"
                                max=CanSettings::MAX_RATE_HZ.to_string()
                                prop:value=d.rate_hz.to_string()
                                on:change=move |ev| {
                                    if let Ok(hz) = event_target_value(&ev).parse::<u8>() {
                                        edit(&|s| s.rate_hz = hz.clamp(1, CanSettings::MAX_RATE_HZ));
                                    }
                                }
                            />
                        </label>
                    </div>
                    <p class="hint">"VESC Tool uses 500 kbit/s unless you changed it. The node ID must differ from every VESC on the bus."</p>
                    <div class="row">
                        <button class="primary" on:click=save disabled=move || !changed() || saving.get()>
                            {move || if saving.get() { "Saving…" } else { "Save" }}
                        </button>
                        <button on:click=revert disabled=move || !changed()>"Undo changes"</button>
                    </div>
                    <p>
                        "Bus: " <b>{bus_label(c.bus)}</b>
                        {(c.vescs > 0).then(|| format!(". {} VESC{} heard on the bus", c.vescs, if c.vescs == 1 { "" } else { "s" }))}
                        "."
                    </p>
                    {c.id_conflict.then(|| view! {
                        <p class="error">"Another device on the bus uses node ID " {c.settings.node_id} ". Pick a different one."</p>
                    })}
                }.into_any(),
                _ => view! { <p class="hint">"Asking the board for its CAN settings…"</p> }.into_any(),
            }}
        </section>
    }
}

#[derive(Debug, Clone, PartialEq)]
enum FwUi {
    Idle,
    /// The board was sent to its ROM download mode; pick that port next.
    WaitPort,
    Busy(String),
    Done(String),
    Failed(String),
}

/// The release the page offers first: the newest that isn't a pre-release.
fn default_release(releases: &[Release]) -> Option<&Release> {
    releases.iter().find(|r| !r.prerelease).or(releases.first())
}

#[component]
fn Firmware(ui: Ui, index: RwSignal<Option<Result<Index, String>>>) -> impl IntoView {
    let state = RwSignal::new(FwUi::Idle);
    let tag = RwSignal::new(String::new());
    let board = RwSignal::new(String::new());

    let releases = move || match index.get() {
        Some(Ok(i)) => i.releases,
        _ => Vec::new(),
    };
    let release = move || releases().into_iter().find(|r| r.tag == tag.get());
    Effect::new(move || {
        if tag.get_untracked().is_empty()
            && let Some(r) = default_release(&releases())
        {
            tag.set(r.tag.clone());
        }
    });
    Effect::new(move || {
        if let Some(r) = release()
            && !r.targets.iter().any(|t| t.target == board.get_untracked())
            && let Some(t) = r.targets.first()
        {
            board.set(t.target.clone());
        }
    });

    let to_download_mode = move |_| {
        state.set(FwUi::WaitPort);
        send(Command::Bootloader);
    };

    let install = move |_| {
        let Some(release) = releases()
            .into_iter()
            .find(|r| r.tag == tag.get_untracked())
        else {
            state.set(FwUi::Failed("Pick a version first.".into()));
            return;
        };
        let Some(entry) = release
            .targets
            .iter()
            .find(|t| t.target == board.get_untracked())
            .cloned()
        else {
            state.set(FwUi::Failed(format!(
                "{} has no build for this board.",
                release.tag
            )));
            return;
        };
        spawn_local(async move {
            // First, while the click still counts as one: the browser asks for the port.
            let port = match pick_rom_port().await {
                Ok(p) => p,
                Err(e) => {
                    let msg = js_err(e);
                    if !msg.contains("No port selected") {
                        state.set(FwUi::Failed(msg));
                    }
                    return;
                }
            };
            state.set(FwUi::Busy(format!("Downloading {}…", release.tag)));
            let bytes = match fetch_bytes(&entry.path).await {
                Ok(b) => b,
                Err(e) => return state.set(FwUi::Failed(e)),
            };
            state.set(FwUi::Busy("Connecting to the chip…".into()));
            let on_progress = Closure::<dyn FnMut(f64, f64)>::new(move |done: f64, total: f64| {
                let pct = if total > 0.0 {
                    done / total * 100.0
                } else {
                    0.0
                };
                state.set(FwUi::Busy(format!(
                    "Writing… {pct:.0} %. Keep the board plugged in."
                )));
            });
            let on_log = Closure::<dyn FnMut(String)>::new(move |l: String| {
                ui.log
                    .update(|log| log.push(format!("esptool: {}", l.trim_end())));
            });
            let array = js_sys::Uint8Array::from(bytes.as_slice());
            match flash_image(&port, &array, entry.offset, &on_progress, &on_log).await {
                Ok(_) => {
                    state.set(FwUi::Done(format!(
                        "BabelBMS {} installed. The board restarts; reconnecting…",
                        release.tag
                    )));
                    for _ in 0..10 {
                        TimeoutFuture::new(1500).await;
                        if ui.connect(true).await.is_ok() {
                            state.set(FwUi::Done(format!("BabelBMS {} installed.", release.tag)));
                            break;
                        }
                    }
                }
                Err(e) => state.set(FwUi::Failed(format!("Installing failed: {}", js_err(e)))),
            }
        });
    };

    let latest = move || default_release(&releases()).map(|r| r.tag.clone());
    let board_version = move || match ui.conn.get() {
        Conn::Connected { version, .. } => Some(version),
        _ => None,
    };

    view! {
        <section>
            <h2>"Firmware"</h2>
            {move || match index.get() {
                None => view! { <p>"Loading releases…"</p> }.into_any(),
                Some(Err(e)) => view! { <p class="error">"Couldn't load the release list: " {e}</p> }.into_any(),
                Some(Ok(i)) if i.releases.is_empty() => view! { <p>"No releases yet."</p> }.into_any(),
                Some(Ok(i)) => view! {
                    {move || match (board_version(), latest()) {
                        (Some(b), Some(l)) if b == l => view! { <p class="ok">"The board runs the latest release, " {l} "."</p> }.into_any(),
                        (Some(b), Some(l)) => view! { <p>"The board runs " {b} "; the latest release is " <b>{l}</b> "."</p> }.into_any(),
                        _ => ().into_any(),
                    }}
                    <div class="row">
                        <label>
                            "Version "
                            <select prop:value=move || tag.get() on:change=move |ev| tag.set(event_target_value(&ev))>
                                {i.releases.iter().map(|r| view! {
                                    <option value=r.tag.clone()>
                                        {format!("{}{}{}", r.tag, if r.prerelease { " (pre-release)" } else { "" },
                                            r.published_at.get(..10).map(|d| format!(", {d}")).unwrap_or_default())}
                                    </option>
                                }).collect_view()}
                            </select>
                        </label>
                        <label>
                            "Board "
                            <select prop:value=move || board.get() on:change=move |ev| board.set(event_target_value(&ev))>
                                {move || release().map(|r| r.targets.into_iter().map(|t| view! {
                                    <option value=t.target.clone() title=t.description.clone()>{t.target.clone()}</option>
                                }).collect_view())}
                            </select>
                        </label>
                        <a href=move || release().map(|r| r.url).unwrap_or_default() target="_blank">"Release notes"</a>
                        " · "
                        <a href=format!("https://github.com/{}", i.repo) target="_blank">"Source"</a>
                    </div>
                }.into_any(),
            }}
            {move || if !serial_available() {
                view! { <p class="error">"Installing needs Chrome or Edge on a computer."</p> }.into_any()
            } else if matches!(ui.conn.get(), Conn::Connected { .. }) && state.get() == FwUi::Idle {
                view! {
                    <p>
                        <button on:click=to_download_mode>"Update this board…"</button>
                        <span class="hint">" The board restarts into its download mode; then you pick it once more."</span>
                    </p>
                }.into_any()
            } else {
                view! {
                    {move || (state.get() == FwUi::WaitPort).then(|| view! {
                        <p class="notice">"The board restarted into its download mode. Install, then pick “USB JTAG/serial debug unit”:"</p>
                    })}
                    {move || (state.get() == FwUi::Idle).then(|| view! {
                        <p class="hint">
                            "New board, or it doesn't answer: hold its BOOT button while you plug it in (or press RESET while holding BOOT), "
                            "release BOOT, then install and pick “USB JTAG/serial debug unit”."
                        </p>
                    })}
                    <button class="primary" on:click=install disabled=move || matches!(state.get(), FwUi::Busy(_))>"Install…"</button>
                    <p class="hint">"Settings and pairing stay on the board."</p>
                }.into_any()
            }}
            {move || match state.get() {
                FwUi::Busy(m) => view! { <p class="notice">{m}</p> }.into_any(),
                FwUi::Done(m) => view! { <p class="ok">{m}</p> }.into_any(),
                FwUi::Failed(m) => view! { <p class="error">{m}</p> }.into_any(),
                FwUi::Idle | FwUi::WaitPort => ().into_any(),
            }}
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, prerelease: bool) -> Release {
        Release {
            tag: tag.into(),
            prerelease,
            published_at: String::new(),
            url: String::new(),
            targets: Vec::new(),
        }
    }

    #[test]
    fn offers_the_newest_stable_release_first() {
        let list = [release("v0.3.0-rc.1", true), release("v0.2.0", false)];
        assert_eq!(
            default_release(&list).map(|r| r.tag.as_str()),
            Some("v0.2.0")
        );
        let only_pre = [release("v0.1.0-rc.1", true)];
        assert_eq!(
            default_release(&only_pre).map(|r| r.tag.as_str()),
            Some("v0.1.0-rc.1")
        );
        assert!(default_release(&[]).is_none());
    }

    #[test]
    fn reads_the_index_xtask_dist_writes() {
        // As written by `index_json` in xtask/src/firmware.rs.
        let json = r#"{"repo": "o/babel-bms", "releases": [{
  "tag": "v0.2.0", "prerelease": false, "url": "https://github.com/o/babel-bms/releases/tag/v0.2.0", "targets": [
    {"target": "esp32s3-supermini", "description": "SuperMini", "chip": "esp32s3", "offset": 0, "path": "firmware/babel-bms-esp32s3-supermini.bin"}
  ]
}]}
"#;
        let i: Index = serde_json::from_str(json).unwrap();
        assert_eq!(i.releases[0].targets[0].offset, 0);
        assert_eq!(i.releases[0].targets[0].target, "esp32s3-supermini");
        assert_eq!(
            i.releases[0].targets[0].path,
            "firmware/babel-bms-esp32s3-supermini.bin"
        );
    }
}
