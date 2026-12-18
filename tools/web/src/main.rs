//! BabelBMS setup, in the browser (Chrome or Edge).
//!
//! - Talks to the board over a line protocol (`crates/bms-console`), today
//!   over its USB serial port (Web Serial): the board scans for BMSes over
//!   Bluetooth, pairs with the chosen one and its PIN, streams live data and
//!   takes the VESC CAN settings.
//! - Installs firmware from the GitHub Releases mirrored next to this page:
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

/// Written by the Pages workflow from the GitHub Releases.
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
    /// Path of the mirrored image, relative to this page.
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
        LinkState::Idle => "Not paired",
        LinkState::Discovering => "Looking for a BMS",
        LinkState::Scanning => "Scanning",
        LinkState::Pairing => "Pairing",
        LinkState::Connecting => "Connecting to the BMS",
        LinkState::Connected => "Connected",
        LinkState::Locked => "Password protected",
        LinkState::Uart => "Wired UART",
    }
}

/// How a state reads at a glance: the colour of its dot or badge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    Good,
    Busy,
    Warn,
    Bad,
    Muted,
}

impl Tone {
    fn class(self) -> &'static str {
        match self {
            Tone::Good => "good",
            Tone::Busy => "busy",
            Tone::Warn => "warn",
            Tone::Bad => "bad",
            Tone::Muted => "muted",
        }
    }
}

fn state_tone(s: LinkState) -> Tone {
    match s {
        LinkState::Connected | LinkState::Uart => Tone::Good,
        LinkState::Discovering
        | LinkState::Scanning
        | LinkState::Pairing
        | LinkState::Connecting => Tone::Busy,
        LinkState::Locked => Tone::Warn,
        LinkState::Idle => Tone::Muted,
    }
}

/// Line icons (24 × 24, stroked), drawn inline so the page needs no assets.
fn icon(name: &'static str) -> impl IntoView {
    let d = match name {
        "plug" => "M12 22v-5M9 8V2M15 8V2M18 8v5a6 6 0 0 1-12 0V8z",
        "bluetooth" => "m7 7 10 10-5 5V2l5 5L7 17",
        "battery" => {
            "M5 7h11a2 2 0 0 1 2 2v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V9a2 2 0 0 1 2-2zM22 11v2"
        }
        "bolt" => "M13 2 4 14h8l-1 8 9-12h-8z",
        "chip" => {
            "M7 4h10a3 3 0 0 1 3 3v10a3 3 0 0 1-3 3H7a3 3 0 0 1-3-3V7a3 3 0 0 1 3-3zM10 10h4v4h-4zM9 1v3M15 1v3M9 20v3M15 20v3M20 9h3M20 15h3M1 9h3M1 15h3"
        }
        "bus" => "M2 9h20M2 15h20M7 9V4M17 9V4M12 15v5M5 4h4M15 4h4M10 20h4",
        "thermo" => "M14 14.76V4a2 2 0 0 0-4 0v10.76a4 4 0 1 0 4 0z",
        "download" => "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4M7 10l5 5 5-5M12 15V3",
        "check" => "M20 6 9 17l-5-5",
        "alert" => {
            "M12 9v4M12 17h.01M10.3 3.9 1.8 18a2 2 0 0 0 1.7 3h17a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0z"
        }
        "search" => "m21 21-4.3-4.3M11 19a8 8 0 1 0 0-16 8 8 0 0 0 0 16z",
        "terminal" => "m4 17 6-6-6-6M12 19h8",
        "external" => {
            "M15 3h6v6M10 14 21 3M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"
        }
        "lock" => {
            "M6 11h12a1 1 0 0 1 1 1v8a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1v-8a1 1 0 0 1 1-1zM8 11V7a4 4 0 0 1 8 0v4"
        }
        "unlink" => {
            "M18.8 13.4 21 11.2a5 5 0 0 0-7.1-7.1l-2.2 2.2M5.2 10.6 3 12.8a5 5 0 0 0 7.1 7.1l2.2-2.2M8 2v3M2 8h3M16 22v-3M22 16h-3"
        }
        "info" => "M12 22a10 10 0 1 0 0-20 10 10 0 0 0 0 20zM12 16v-4M12 8h.01",
        _ => "",
    };
    view! {
        <svg class="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"
            stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
            <path d=d />
        </svg>
    }
}

/// The BabelBMS mark: a battery whose charge is a speech bubble's tail.
fn logo() -> impl IntoView {
    view! {
        <svg class="logo" viewBox="0 0 32 32" aria-hidden="true">
            <defs>
                <linearGradient id="lg" x1="0" y1="0" x2="1" y2="1">
                    <stop offset="0" stop-color="#34d399" />
                    <stop offset="1" stop-color="#0ea5e9" />
                </linearGradient>
            </defs>
            <rect width="32" height="32" rx="8" fill="url(#lg)" />
            <path d="M9 10h12a2 2 0 0 1 2 2v6a2 2 0 0 1-2 2h-7l-4 3v-3H9a2 2 0 0 1-2-2v-6a2 2 0 0 1 2-2z"
                fill="none" stroke="#fff" stroke-width="2" stroke-linejoin="round" />
            <path d="M25 13.5v3" stroke="#fff" stroke-width="2" stroke-linecap="round" />
            <path d="M16 11.5 13 15.5h3l-1 3 3-4h-3z" fill="#fff" />
        </svg>
    }
}

/// Signal strength as 1 to 4 bars.
fn signal_bars(rssi: i8) -> usize {
    match rssi {
        r if r >= -60 => 4,
        r if r >= -70 => 3,
        r if r >= -80 => 2,
        _ => 1,
    }
}

/// Time to empty while discharging, or to full while charging, from the
/// BMS's own capacity and current. `None` while idle or beyond 99 h.
fn time_left(s: &BatteryState) -> Option<(bool, u32)> {
    let ma = s.current_ma.unsigned_abs();
    if ma == 0 {
        return None;
    }
    let (to_full, mah) = if s.is_charging() {
        (true, s.full_charge_mah.saturating_sub(s.remaining_mah))
    } else if s.is_discharging() {
        (false, s.remaining_mah)
    } else {
        return None;
    };
    let minutes = u64::from(mah) * 60 / u64::from(ma);
    (minutes <= 99 * 60).then_some((to_full, minutes as u32))
}

fn fmt_minutes(m: u32) -> String {
    match (m / 60, m % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m:02} min"),
    }
}

fn soc_tone(soc: u8) -> Tone {
    match soc {
        0..=15 => Tone::Bad,
        16..=30 => Tone::Warn,
        _ => Tone::Good,
    }
}

/// Cell spread, in mV, that still counts as balanced or acceptable.
fn spread_tone(delta_mv: u16) -> Tone {
    match delta_mv {
        0..=20 => Tone::Good,
        21..=60 => Tone::Warn,
        _ => Tone::Bad,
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
    let repo = move || match index.get() {
        Some(Ok(i)) if !i.repo.is_empty() => Some(format!("https://github.com/{}", i.repo)),
        _ => None,
    };

    view! {
        <header class="topbar">
            <div class="topbar-inner">
                <a class="brand" href="./">
                    {logo()}
                    <span class="brand-name">"Babel"<b>"BMS"</b></span>
                </a>
                <div class="topbar-right">
                    {move || match ui.conn.get() {
                        Conn::Disconnected => view! {
                            <span class="pill"><i class="dot muted"></i>"No board"</span>
                            <button class="btn primary sm" on:click=connect disabled=!serial_available()>
                                {icon("plug")}"Connect"
                            </button>
                        }.into_any(),
                        Conn::Connecting => view! {
                            <span class="pill"><i class="dot busy"></i>"Connecting…"</span>
                        }.into_any(),
                        Conn::Silent => view! {
                            <span class="pill"><i class="dot warn"></i>"Board not answering"</span>
                            <button class="btn ghost sm" on:click=disconnect>"Disconnect"</button>
                        }.into_any(),
                        Conn::Connected { version, link } => view! {
                            <span class="pill">
                                <i class="dot good"></i>
                                "Board connected"
                                <span class="pill-sub">
                                    {version} " · " {if link == "ble" { "Bluetooth" } else { "wired UART" }}
                                </span>
                            </span>
                            <button class="btn ghost sm" on:click=disconnect>"Disconnect"</button>
                        }.into_any(),
                    }}
                </div>
            </div>
        </header>

        <main class="page">
            {(!serial_available()).then(|| view! {
                <div class="banner bad">
                    {icon("alert")}
                    <div>
                        <b>"This browser can't reach USB devices."</b>
                        " Open this page in Chrome or Edge on a computer to set up a board."
                    </div>
                </div>
            })}
            {move || (!ui.error.get().is_empty()).then(|| view! {
                <div class="banner bad" role="alert">
                    {icon("alert")}
                    <div>{ui.error.get()}</div>
                    <button class="btn ghost sm" on:click=move |_| ui.error.set(String::new())>"Dismiss"</button>
                </div>
            })}

            {move || match ui.conn.get() {
                Conn::Connected { .. } => ().into_any(),
                Conn::Silent => view! {
                    <section class="hero">
                        <div class="hero-icon warn">{icon("alert")}</div>
                        <h1>"The board doesn't answer"</h1>
                        <p class="lead">
                            "Its USB port opened, but the firmware didn't reply. It is probably older than the setup feature. "
                            "Install the latest firmware below, then connect again."
                        </p>
                    </section>
                }.into_any(),
                c => {
                    let busy = c == Conn::Connecting;
                    view! {
                    <section class="hero">
                        <div class="hero-icon">{icon("plug")}</div>
                        <h1>"Set up your BabelBMS"</h1>
                        <p class="lead">
                            "Plug the board into this computer with USB to pair it with your battery, "
                            "connect it to a VESC, watch live pack data and keep its firmware up to date."
                        </p>
                        <button class="btn primary lg" on:click=connect
                            disabled=!serial_available() || busy>
                            {icon("plug")}
                            {if busy { "Connecting…" } else { "Connect board" }}
                        </button>
                        <ol class="steps">
                            <li><span>"1"</span>"Plug the board in with a USB data cable."</li>
                            <li><span>"2"</span>"Click Connect and pick “BabelBMS Battery”."</li>
                            <li><span>"3"</span>"Pair your BMS. The board remembers it."</li>
                        </ol>
                    </section>
                }.into_any()
                }
            }}

            <Show when=connected>
                <LiveData ui=ui />
                <div class="cols">
                    <Show when=ble>
                        <Pairing ui=ui />
                    </Show>
                    <CanPanel ui=ui />
                </div>
            </Show>
            <Firmware ui=ui index=index />

            <details class="card log-card">
                <summary>{icon("terminal")}"Board messages"<span class="count">{move || ui.log.get().len()}</span></summary>
                <pre class="log">{move || {
                    let l = ui.log.get();
                    if l.is_empty() { "Nothing yet.".to_string() } else { l.join("\n") }
                }}</pre>
            </details>
        </main>

        <footer class="footer">
            <span>"BabelBMS · open-source firmware for JBD and JK battery management systems"</span>
            {move || repo().map(|r| view! { <a href=r target="_blank" rel="noopener">"Source on GitHub"</a> })}
        </footer>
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
            "Connecting to {} and checking that it answers. This can take up to 45 seconds.",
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
    let paired = move || ui.status.get().and_then(|s| s.paired);

    view! {
        <section class="card">
            <div class="card-head">
                <div class="card-icon">{icon("bluetooth")}</div>
                <div>
                    <h2>"Battery pairing"</h2>
                    <p class="sub">"The board connects to your BMS over Bluetooth."</p>
                </div>
            </div>

            {move || match paired() {
                Some((kind, addr)) => view! {
                    <div class="paired-box">
                        <div class="paired-main">
                            <span class="badge">{kind_label(kind)}</span>
                            <span class="mono">{DisplayAddr(addr).to_string()}</span>
                            {ui.status.get().is_some_and(|s| s.pin).then(|| view! {
                                <span class="tag">{icon("lock")}"PIN saved"</span>
                            })}
                        </div>
                        <button class="btn ghost sm" on:click=forget>{icon("unlink")}"Forget"</button>
                    </div>
                }.into_any(),
                None => view! {
                    <div class="paired-box empty">
                        <span>"No BMS paired yet. Scan to find yours."</span>
                    </div>
                }.into_any(),
            }}

            <div class="scan-row">
                <button class="btn primary" on:click=scan disabled=move || ui.scanning.get()>
                    {move || if ui.scanning.get() {
                        view! { <span class="spinner"></span>"Scanning…" }.into_any()
                    } else {
                        view! { {icon("search")}"Scan for BMSes" }.into_any()
                    }}
                </button>
                <label class="field inline">
                    <span>"JBD PIN"</span>
                    <input
                        class="pin"
                        maxlength="16"
                        autocomplete="off"
                        placeholder="optional"
                        prop:value=move || pin.get()
                        on:input=move |ev| pin.set(event_target_value(&ev))
                    />
                </label>
            </div>
            <p class="hint">
                "Close the Xiaoxiang or JK phone app first: a BMS takes one Bluetooth connection at a time. "
                "Without a PIN the board tries the factory PINs 123456, 123123 and 000000. JK needs none."
            </p>

            {move || {
                let list = ui.devices.get();
                (!list.is_empty()).then(|| view! {
                    <ul class="devices">
                        {list.into_iter().map(|d| {
                            let is_paired = paired().map(|(_, a)| a) == Some(d.addr);
                            let bars = signal_bars(d.rssi);
                            let dev = d.clone();
                            view! {
                                <li class="device" class:paired=is_paired>
                                    <span class="bars" title=format!("{} dBm", d.rssi)>
                                        {(1..=4).map(|i| view! { <i class:on=i <= bars></i> }).collect_view()}
                                    </span>
                                    <div class="device-main">
                                        <b>{if d.name.is_empty() { "Unnamed BMS".to_string() } else { d.name.clone() }}</b>
                                        <span class="mono sub">{DisplayAddr(d.addr).to_string()}</span>
                                    </div>
                                    <span class="badge">{kind_label(d.kind)}</span>
                                    <button
                                        class="btn sm"
                                        class:primary=!is_paired
                                        disabled=move || matches!(ui.pair.get(), PairUi::Busy(_))
                                        on:click=move |_| pair_with(dev.clone())
                                    >{if is_paired { "Pair again" } else { "Pair" }}</button>
                                </li>
                            }
                        }).collect_view()}
                    </ul>
                })
            }}
            {move || (!ui.scanning.get() && ui.devices.get().is_empty() && ui.log.get().iter().any(|l| l.starts_with("SCAN count=0"))).then(|| view! {
                <div class="note warn">{icon("info")}"No JBD or JK BMS found. Is it awake (some sleep until current flows) and in range?"</div>
            })}
            {move || match ui.pair.get() {
                PairUi::None => ().into_any(),
                PairUi::Busy(m) => view! { <div class="note busy"><span class="spinner"></span>{m}</div> }.into_any(),
                PairUi::Done(m) => view! { <div class="note good">{icon("check")}{m}</div> }.into_any(),
                PairUi::Failed(m) => view! { <div class="note bad">{icon("alert")}{m}</div> }.into_any(),
            }}
        </section>
    }
}

fn fmt_milli(v: i64, unit: &str) -> String {
    format!("{:.2} {unit}", v as f64 / 1000.0)
}

/// The charge ring: an SVG arc filled to the state of charge.
fn soc_ring(soc: u8, caption: &'static str) -> impl IntoView {
    const R: f64 = 52.0;
    let circ = 2.0 * std::f64::consts::PI * R;
    let filled = circ * f64::from(soc.min(100)) / 100.0;
    view! {
        <div class=format!("ring {}", soc_tone(soc).class())>
            <svg viewBox="0 0 120 120" aria-hidden="true">
                <circle class="ring-track" cx="60" cy="60" r=R />
                <circle class="ring-fill" cx="60" cy="60" r=R
                    stroke-dasharray=format!("{filled:.1} {circ:.1}") />
            </svg>
            <div class="ring-text">
                <b>{soc}<small>"%"</small></b>
                <span>{caption}</span>
            </div>
        </div>
    }
}

#[component]
fn LiveData(ui: Ui) -> impl IntoView {
    let link = move || ui.status.get().map(|s| s.state);
    view! {
        <section class="card live">
            <div class="card-head">
                <div class="card-icon">{icon("battery")}</div>
                <div>
                    <h2>"Battery"</h2>
                    <p class="sub">"Live from the BMS"</p>
                </div>
                {move || link().map(|s| view! {
                    <span class="pill head-pill"><i class=format!("dot {}", state_tone(s).class())></i>{state_label(s)}</span>
                })}
            </div>
            {move || match ui.data.get() {
                None => view! {
                    <div class="empty-state">
                        {match link() {
                            Some(LinkState::Idle) => "Pair a BMS to see its live data here.",
                            Some(LinkState::Locked) => "The BMS is password protected. Pair it again with its PIN.",
                            _ => "Waiting for the first reading from the BMS…",
                        }}
                    </div>
                }.into_any(),
                Some(s) => {
                    let watts = s.voltage_mv as f64 * s.current_ma as f64 / 1e6;
                    let min = s.cell_mv.iter().min().copied();
                    let max = s.cell_mv.iter().max().copied();
                    let (caption, flow) = if s.is_charging() {
                        ("Charging", "in")
                    } else if s.is_discharging() {
                        ("Discharging", "out")
                    } else {
                        ("Idle", "idle")
                    };
                    let left = time_left(&s);
                    let left_label = if left.is_some_and(|(to_full, _)| to_full) { "Time to full" } else { "Time left" };
                    view! {
                        <div class="live-top">
                            {soc_ring(s.soc_percent, caption)}
                            <div class="stats">
                                <div class="stat"><span>"Voltage"</span><b>{fmt_milli(s.voltage_mv as i64, "V")}</b></div>
                                <div class="stat"><span>"Current"</span>
                                    <b class=format!("flow {flow}")>{fmt_milli(s.current_ma as i64, "A")}</b></div>
                                <div class="stat"><span>"Power"</span><b>{format!("{:.0} W", watts.abs())}</b></div>
                                <div class="stat"><span>"Remaining"</span>
                                    <b>{format!("{:.1}", s.remaining_mah as f64 / 1000.0)}<small>{format!(" / {:.1} Ah", s.full_charge_mah as f64 / 1000.0)}</small></b></div>
                                <div class="stat"><span>{left_label}</span><b>{left.map(|(_, m)| fmt_minutes(m)).unwrap_or_else(|| "–".into())}</b></div>
                                <div class="stat"><span>"Cycles"</span><b>{s.cycle_count}</b></div>
                            </div>
                        </div>
                        <div class="chips">
                            <span class=format!("chip {}", if s.charge_fet_on { "good" } else { "bad" })>
                                <i class="dot"></i>"Charging " {if s.charge_fet_on { "allowed" } else { "blocked" }}
                            </span>
                            <span class=format!("chip {}", if s.discharge_fet_on { "good" } else { "bad" })>
                                <i class="dot"></i>"Discharging " {if s.discharge_fet_on { "allowed" } else { "blocked" }}
                            </span>
                            {s.faults.any().then(|| view! { <span class="chip bad">{icon("alert")}"Protection active"</span> })}
                            {s.temperatures.iter().map(|t| view! {
                                <span class="chip">{icon("thermo")}{format!("{:.1} °C", t.0 as f64 / 10.0)}</span>
                            }).collect_view()}
                        </div>
                        {min.zip(max).map(|(lo, hi)| {
                            let delta = hi - lo;
                            // Bars span a window a little wider than the spread, so
                            // a balanced pack shows level bars, not noise blown up.
                            let floor = f64::from(lo) - f64::from(delta.max(20));
                            let span = (f64::from(hi) - floor).max(1.0);
                            view! {
                                <div class="cells-head">
                                    <h3>{format!("{} cells", s.cell_mv.len())}</h3>
                                    <span class="sub">{format!("{:.3}–{:.3} V", f64::from(lo) / 1000.0, f64::from(hi) / 1000.0)}</span>
                                    <span class=format!("badge {}", spread_tone(delta).class())>{format!("Δ {delta} mV")}</span>
                                </div>
                                <div class="cells">
                                    {s.cell_mv.iter().enumerate().map(|(i, mv)| {
                                        let h = 12.0 + 88.0 * (f64::from(*mv) - floor) / span;
                                        let edge = if *mv == hi && delta > 0 { "hi" } else if *mv == lo && delta > 0 { "lo" } else { "" };
                                        view! {
                                            <div class=format!("cell {edge}") title=format!("Cell {}: {mv} mV", i + 1)>
                                                <div class="cell-bar"><div style=format!("height:{h:.0}%")></div></div>
                                                <b>{format!("{:.3}", f64::from(*mv) / 1000.0)}</b>
                                                <span>{i + 1}</span>
                                            </div>
                                        }
                                    }).collect_view()}
                                </div>
                            }
                        })}
                    }.into_any()
                }
            }}
        </section>
    }
}

fn bus_state(b: CanBus) -> (Tone, &'static str, &'static str) {
    match b {
        CanBus::Off => (Tone::Muted, "Off", "BMS data isn't sent on CAN."),
        CanBus::Waiting => (
            Tone::Busy,
            "Waiting",
            "Sending starts once the BMS delivers data.",
        ),
        CanBus::Ok => (Tone::Good, "Sending", "The bus acknowledges every frame."),
        CanBus::NoAck => (
            Tone::Warn,
            "No acknowledgement",
            "Nobody answers: check the wiring, the 120 Ω termination and the bitrate.",
        ),
        CanBus::BusOff => (
            Tone::Bad,
            "Bus off",
            "Too many bus errors, recovering: check the wiring and the bitrate.",
        ),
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
        <section class="card">
            <div class="card-head">
                <div class="card-icon">{icon("bus")}</div>
                <div>
                    <h2>"VESC connection"</h2>
                    <p class="sub">"Appear on the CAN bus as a VESC BMS."</p>
                </div>
            </div>
            {move || match (draft.get(), ui.can.get()) {
                (Some(d), Some(c)) => {
                    let (tone, title, detail) = bus_state(c.bus);
                    view! {
                        <div class=format!("bus-state {}", tone.class())>
                            <i class="dot"></i>
                            <div>
                                <b>{title}</b>
                                {(c.vescs > 0).then(|| view! {
                                    <span class="tag">{format!("{} VESC{} on the bus", c.vescs, if c.vescs == 1 { "" } else { "s" })}</span>
                                })}
                                <p>{detail}</p>
                            </div>
                        </div>
                        {c.id_conflict.then(|| view! {
                            <div class="note bad">{icon("alert")}"Another device on the bus uses node ID " {c.settings.node_id} ". Pick a different one."</div>
                        })}
                        <label class="switch-row">
                            <div>
                                <b>"Send BMS data on CAN"</b>
                                <p class="sub">"The VESC sees cell voltages, current, temperatures and charge, and can limit current by them."</p>
                            </div>
                            <input
                                type="checkbox"
                                class="switch"
                                prop:checked=d.enabled
                                on:change=move |ev| { let on = event_target_checked(&ev); edit(&|s| s.enabled = on) }
                            />
                        </label>
                        <div class="fields">
                            <label class="field">
                                <span>"Node ID"</span>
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
                            <label class="field">
                                <span>"Bitrate"</span>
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
                            <label class="field">
                                <span>"Updates per second"</span>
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
                        <p class="hint">
                            "VESC Tool uses 500 kbit/s unless you changed it, and the node ID must differ from every VESC on the bus. "
                            "Wiring: an SN65HVD230 with CTX on GPIO4 and CRX on GPIO5."
                        </p>
                        <div class="actions" class:dirty=changed>
                            <span class="sub">{move || if changed() { "Unsaved changes" } else { "Saved on the board" }}</span>
                            <button class="btn ghost" on:click=revert disabled=move || !changed()>"Undo"</button>
                            <button class="btn primary" on:click=save disabled=move || !changed() || saving.get()>
                                {move || if saving.get() { "Saving…" } else { "Save" }}
                            </button>
                        </div>
                    }.into_any()
                }
                _ => view! { <div class="empty-state"><span class="spinner"></span>"Reading the CAN settings…"</div> }.into_any(),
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
    // Share of the image written, 0..=1, while writing.
    let progress = RwSignal::new(None::<f64>);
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
            progress.set(None);
            state.set(FwUi::Busy(format!("Downloading {}…", release.tag)));
            let bytes = match fetch_bytes(&entry.path).await {
                Ok(b) => b,
                Err(e) => return state.set(FwUi::Failed(e)),
            };
            state.set(FwUi::Busy("Connecting to the chip…".into()));
            let on_progress = Closure::<dyn FnMut(f64, f64)>::new(move |done: f64, total: f64| {
                let share = if total > 0.0 { done / total } else { 0.0 };
                progress.set(Some(share.clamp(0.0, 1.0)));
                state.set(FwUi::Busy(format!(
                    "Writing {:.0} %. Keep the board plugged in.",
                    share * 100.0
                )));
            });
            let on_log = Closure::<dyn FnMut(String)>::new(move |l: String| {
                ui.log
                    .update(|log| log.push(format!("esptool: {}", l.trim_end())));
            });
            let array = js_sys::Uint8Array::from(bytes.as_slice());
            let result = flash_image(&port, &array, entry.offset, &on_progress, &on_log).await;
            progress.set(None);
            match result {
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
        <section class="card">
            <div class="card-head">
                <div class="card-icon">{icon("chip")}</div>
                <div>
                    <h2>"Firmware"</h2>
                    <p class="sub">"Install or update over USB. Pairing and settings stay on the board."</p>
                </div>
                {move || match (board_version(), latest()) {
                    (Some(b), Some(l)) if b == l => view! { <span class="badge good head-pill">{icon("check")}"Up to date"</span> }.into_any(),
                    (Some(_), Some(_)) => view! { <span class="badge warn head-pill">"Update available"</span> }.into_any(),
                    _ => ().into_any(),
                }}
            </div>
            {move || match index.get() {
                None => view! { <div class="empty-state"><span class="spinner"></span>"Loading releases…"</div> }.into_any(),
                Some(Err(e)) => view! { <div class="note bad">{icon("alert")}"Couldn't load the release list: " {e}</div> }.into_any(),
                Some(Ok(i)) if i.releases.is_empty() => view! {
                    <div class="empty-state">"No firmware released yet. Check back after the first release."</div>
                }.into_any(),
                Some(Ok(i)) => view! {
                    <div class="versions">
                        <div class="stat"><span>"On the board"</span><b>{move || board_version().unwrap_or_else(|| "–".into())}</b></div>
                        <div class="stat"><span>"Latest release"</span><b>{move || latest().unwrap_or_else(|| "–".into())}</b></div>
                    </div>
                    <div class="fields">
                        <label class="field">
                            <span>"Version"</span>
                            <select prop:value=move || tag.get() on:change=move |ev| tag.set(event_target_value(&ev))>
                                {i.releases.iter().map(|r| view! {
                                    <option value=r.tag.clone()>
                                        {format!("{}{}{}", r.tag, if r.prerelease { " (pre-release)" } else { "" },
                                            r.published_at.get(..10).map(|d| format!(", {d}")).unwrap_or_default())}
                                    </option>
                                }).collect_view()}
                            </select>
                        </label>
                        <label class="field">
                            <span>"Board"</span>
                            <select prop:value=move || board.get() on:change=move |ev| board.set(event_target_value(&ev))>
                                {move || release().map(|r| r.targets.into_iter().map(|t| view! {
                                    <option value=t.target.clone() title=t.description.clone()>{t.target.clone()}</option>
                                }).collect_view())}
                            </select>
                        </label>
                    </div>
                    <a class="link" href=move || release().map(|r| r.url).unwrap_or_default() target="_blank" rel="noopener">
                        "Release notes" {icon("external")}
                    </a>
                }.into_any(),
            }}
            {move || if !serial_available() {
                view! { <div class="note bad">{icon("alert")}"Installing needs Chrome or Edge on a computer."</div> }.into_any()
            } else if matches!(ui.conn.get(), Conn::Connected { .. }) && state.get() == FwUi::Idle {
                view! {
                    <div class="actions">
                        <span class="sub">"The board restarts into its download mode; then you pick it once more."</span>
                        <button class="btn primary" on:click=to_download_mode>{icon("download")}"Update this board"</button>
                    </div>
                }.into_any()
            } else {
                view! {
                    {move || (state.get() == FwUi::WaitPort).then(|| view! {
                        <div class="note busy">{icon("info")}"The board restarted into its download mode. Click Install, then pick “USB JTAG/serial debug unit”."</div>
                    })}
                    {move || (state.get() == FwUi::Idle).then(|| view! {
                        <p class="hint">
                            "New board, or it doesn't answer? Hold its BOOT button while you plug it in (or press RESET while holding BOOT), "
                            "release BOOT, then click Install and pick “USB JTAG/serial debug unit”."
                        </p>
                    })}
                    <div class="actions">
                        <button class="btn primary" on:click=install disabled=move || matches!(state.get(), FwUi::Busy(_))>
                            {icon("download")}"Install"
                        </button>
                    </div>
                }.into_any()
            }}
            {move || progress.get().map(|p| view! {
                <div class="progress"><div style=format!("width:{:.1}%", p * 100.0)></div></div>
            })}
            {move || match state.get() {
                FwUi::Busy(m) => view! { <div class="note busy"><span class="spinner"></span>{m}</div> }.into_any(),
                FwUi::Done(m) => view! { <div class="note good">{icon("check")}{m}</div> }.into_any(),
                FwUi::Failed(m) => view! { <div class="note bad">{icon("alert")}{m}</div> }.into_any(),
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

    fn state(ma: i32, rem: u32, full: u32) -> BatteryState {
        BatteryState {
            current_ma: ma,
            remaining_mah: rem,
            full_charge_mah: full,
            ..BatteryState::default()
        }
    }

    #[test]
    fn estimates_time_to_empty_and_full() {
        // 50 Ah left at 10 A out: 5 h.
        assert_eq!(
            time_left(&state(-10_000, 50_000, 100_000)),
            Some((false, 300))
        );
        // 25 Ah to go at 20 A in: 75 min.
        assert_eq!(time_left(&state(20_000, 75_000, 100_000)), Some((true, 75)));
        // Idle, sensor noise and absurdly long estimates show nothing.
        assert_eq!(time_left(&state(0, 50_000, 100_000)), None);
        assert_eq!(time_left(&state(-40, 50_000, 100_000)), None);
        assert_eq!(time_left(&state(-100, 100_000, 100_000)), None);
        // Remaining above full (a BMS glitch) doesn't underflow.
        assert_eq!(time_left(&state(5_000, 120_000, 100_000)), Some((true, 0)));
        assert_eq!(fmt_minutes(75), "1 h 15 min");
        assert_eq!(fmt_minutes(120), "2 h");
        assert_eq!(fmt_minutes(9), "9 min");
    }

    #[test]
    fn reads_a_mirrored_index() {
        let json = r#"{"repo":"o/babel-bms","releases":[{"tag":"v0.2.0","url":"u","targets":[
            {"target":"esp32s3-supermini","path":"firmware/v0.2.0/babel-bms-esp32s3-supermini.bin","offset":0}]}]}"#;
        let i: Index = serde_json::from_str(json).unwrap();
        assert_eq!(i.releases[0].targets[0].offset, 0);
        assert_eq!(i.releases[0].targets[0].target, "esp32s3-supermini");
    }
}
