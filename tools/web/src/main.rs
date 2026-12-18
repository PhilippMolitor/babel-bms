//! bms-hid setup, in the browser (Chrome or Edge).
//!
//! - Talks to the board over its USB serial port (Web Serial) with the
//!   protocol in `crates/bms-console`: the board scans for BMSes over
//!   Bluetooth, pairs with the chosen one and its PIN, and streams live data.
//! - Installs firmware from the GitHub Releases mirrored next to this page by
//!   writing it straight onto the board's UF2 drive (File System Access API).

use std::cell::RefCell;

use bms_ble::BmsKind;
use bms_console::{Command, DisplayAddr, LinkState, PairError, Reply, Status};
use bms_core::BatteryState;
use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

/// Written by the Pages workflow from the GitHub Releases.
const INDEX_URL: &str = "firmware/index.json";
/// Name of the file written onto the UF2 drive.
const DRIVE_FILE: &str = "FIRMWARE.UF2";

#[wasm_bindgen(module = "/src/platform.js")]
extern "C" {
    #[wasm_bindgen(js_name = serialAvailable)]
    fn serial_available() -> bool;
    #[wasm_bindgen(js_name = driveAvailable)]
    fn drive_available() -> bool;

    type Board;
    #[wasm_bindgen(constructor)]
    fn new(on_line: &Closure<dyn FnMut(String)>, on_close: &Closure<dyn FnMut()>) -> Board;
    #[wasm_bindgen(method, catch)]
    async fn open(this: &Board, reuse: bool) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(method, catch)]
    async fn send(this: &Board, line: &str) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(method)]
    async fn close(this: &Board);

    #[wasm_bindgen(js_name = pickDrive, catch)]
    async fn pick_drive() -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = writeFirmware, catch)]
    async fn write_firmware(
        dir: &JsValue,
        name: &str,
        bytes: &js_sys::Uint8Array,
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
    target: String,
    /// Path of the mirrored `.uf2`, relative to this page.
    path: String,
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

/// The SoftDevice major version from INFO_UF2.TXT ("SoftDevice: S140 version 6.1.1").
fn softdevice_major(info: &str) -> Option<u32> {
    let rest = &info[info.find("S140")? + 4..];
    let rest = rest.trim_start().trim_start_matches("version").trim_start();
    rest.split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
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
            <h1>"bms-hid setup"</h1>
            <p class="lead">
                "Connect the board with USB to pair it with your BMS, check the live data and update its firmware. "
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
                            <span class="hint">" Pick “BMS Battery” in the list."</span>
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

#[derive(Debug, Clone, PartialEq)]
enum FwUi {
    Idle,
    /// The board was sent to its bootloader; pick its drive next.
    WaitDrive,
    Busy(String),
    Done(String),
    Failed(String),
}

#[component]
fn Firmware(ui: Ui, index: RwSignal<Option<Result<Index, String>>>) -> impl IntoView {
    let state = RwSignal::new(FwUi::Idle);
    let tag = RwSignal::new(String::new());
    let uart = RwSignal::new(false);

    let releases = move || match index.get() {
        Some(Ok(i)) => i.releases,
        _ => Vec::new(),
    };
    Effect::new(move || {
        if tag.get_untracked().is_empty()
            && let Some(r) = releases()
                .into_iter()
                .find(|r| !r.prerelease)
                .or(releases().into_iter().next())
        {
            tag.set(r.tag);
        }
    });
    Effect::new(move || {
        if let Conn::Connected { link, .. } = ui.conn.get() {
            uart.set(link == "uart");
        }
    });

    let to_bootloader = move |_| {
        state.set(FwUi::WaitDrive);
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
        let uart = uart.get_untracked();
        spawn_local(async move {
            let picked = match pick_drive().await {
                Ok(v) => v,
                Err(e) => {
                    let msg = js_err(e);
                    if !msg.contains("aborted") {
                        state.set(FwUi::Failed(msg));
                    }
                    return;
                }
            };
            let get = |k: &str| {
                js_sys::Reflect::get(&picked, &JsValue::from_str(k)).unwrap_or(JsValue::UNDEFINED)
            };
            let dir = get("dir");
            let info = get("info").as_string().unwrap_or_default();
            let Some(sd) = softdevice_major(&info) else {
                state.set(FwUi::Failed(
                    "INFO_UF2.TXT names no S140 SoftDevice; this bootloader layout isn't supported.".into(),
                ));
                return;
            };
            let target = format!("nrf52840-s140v{sd}{}", if uart { "-uart" } else { "" });
            let Some(entry) = release.targets.iter().find(|t| t.target == target) else {
                state.set(FwUi::Failed(format!(
                    "{} has no build for {target} (bootloader with S140 v{sd}).",
                    release.tag
                )));
                return;
            };
            state.set(FwUi::Busy(format!(
                "Downloading {} for {target}…",
                release.tag
            )));
            let bytes = match fetch_bytes(&entry.path).await {
                Ok(b) => b,
                Err(e) => return state.set(FwUi::Failed(e)),
            };
            state.set(FwUi::Busy(
                "Writing to the board… keep it plugged in.".into(),
            ));
            let array = js_sys::Uint8Array::from(bytes.as_slice());
            match write_firmware(&dir, DRIVE_FILE, &array).await {
                Ok(_) => {
                    state.set(FwUi::Done(format!(
                        "Firmware {} written. The board restarts by itself; reconnecting…",
                        release.tag
                    )));
                    // Give it time to boot, then pick the port up again.
                    for _ in 0..10 {
                        TimeoutFuture::new(1500).await;
                        if ui.connect(true).await.is_ok() {
                            break;
                        }
                    }
                }
                Err(e) => state.set(FwUi::Failed(format!("Writing failed: {}", js_err(e)))),
            }
        });
    };

    let latest = move || {
        releases()
            .into_iter()
            .find(|r| !r.prerelease)
            .map(|r| r.tag)
    };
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
                            <input type="checkbox" prop:checked=move || uart.get() on:change=move |ev| uart.set(event_target_checked(&ev)) />
                            " Wired UART build"
                        </label>
                        <a href=move || releases().into_iter().find(|r| r.tag == tag.get()).map(|r| r.url).unwrap_or_default() target="_blank">"Release notes"</a>
                        " · "
                        <a href=format!("https://github.com/{}", i.repo) target="_blank">"Source"</a>
                    </div>
                }.into_any(),
            }}
            {move || if !drive_available() {
                view! { <p class="error">"Installing needs Chrome or Edge on a computer (it writes to the board's USB drive)."</p> }.into_any()
            } else if matches!(ui.conn.get(), Conn::Connected { .. } | Conn::Silent) && state.get() == FwUi::Idle {
                view! {
                    <p>
                        <button on:click=to_bootloader disabled=move || ui.conn.get() == Conn::Silent>"Update this board…"</button>
                        <span class="hint">" The board restarts as a USB drive; then you pick that drive."</span>
                    </p>
                    <Show when=move || ui.conn.get() == Conn::Silent>
                        <p class="hint">"This firmware can't be switched to update mode from here: double-tap the board's reset button, then use “Choose the board's drive”."</p>
                        <button on:click=install>"Choose the board's drive…"</button>
                    </Show>
                }.into_any()
            } else {
                view! {
                    {move || (state.get() == FwUi::WaitDrive).then(|| view! {
                        <p class="notice">"The board is restarting as a USB drive (NICENANO, NRF52BOOT or similar). Pick that drive:"</p>
                    })}
                    {move || (state.get() == FwUi::Idle).then(|| view! {
                        <p class="hint">"New board or no USB setup yet: double-tap its reset button so it shows up as a USB drive, then:"</p>
                    })}
                    <button class="primary" on:click=install>"Choose the board's drive and install…"</button>
                    <p class="hint">"The right build for the board's bootloader is picked from its INFO_UF2.TXT."</p>
                }.into_any()
            }}
            {move || match state.get() {
                FwUi::Busy(m) => view! { <p class="notice">{m}</p> }.into_any(),
                FwUi::Done(m) => view! { <p class="ok">{m}</p> }.into_any(),
                FwUi::Failed(m) => view! { <p class="error">{m}</p> }.into_any(),
                FwUi::Idle | FwUi::WaitDrive => ().into_any(),
            }}
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn softdevice_from_info() {
        let info = "UF2 Bootloader 0.6.0 lib/nrfx (v2.0.0)\nModel: nice!nano\nBoard-ID: nRF52840-nicenano\nSoftDevice: S140 version 6.1.1\nDate: Jun 19 2021\n";
        assert_eq!(softdevice_major(info), Some(6));
        assert_eq!(softdevice_major("SoftDevice: S140 version 7.3.0"), Some(7));
        assert_eq!(softdevice_major("SoftDevice: not found"), None);
    }
}
