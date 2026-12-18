//! BabelBMS setup, in the browser (Chrome or Edge).
//!
//! - Talks to the board over a line protocol (`crates/bms-console`): the
//!   board scans for BMSes over Bluetooth, pairs with the chosen one and its
//!   PIN, streams live data and takes the VESC CAN settings.
//! - Two ways in, same page:
//!   - from GitHub Pages, over the board's USB serial port (Web Serial).
//!     Installs firmware from the latest GitHub Release, served next to this
//!     page: the board restarts into the ESP32-S3 ROM download mode and
//!     esptool-js writes the image (`src/platform.js`).
//!   - served by the board on its WiFi hotspot (on-board mode), over a
//!     WebSocket. Installs firmware by uploading the same image to the board
//!     (`src/onboard.rs`).

use std::cell::RefCell;

use bms_ble::BmsKind;
use bms_console::{
    CanBus, CanSettings, CanStatus, CanUpdate, Command, DisplayAddr, LinkState, PairError, Reply,
    Status, WifiStatus, WifiUpdate,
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
/// Where the setup site lives: the release list in on-board mode, when the
/// phone or laptop also has internet. The Pages and release builds set
/// `BABEL_BMS_PAGES_URL` to the site's address as GitHub Pages reports it (a
/// custom domain included); other builds use the default.
const PAGES_URL: &str = match option_env!("BABEL_BMS_PAGES_URL") {
    Some(url) => url,
    None => "https://babel-bms.molitor.dev/",
};

mod onboard;

#[wasm_bindgen(module = "/src/platform.js")]
extern "C" {
    #[wasm_bindgen(js_name = serialAvailable)]
    fn serial_available() -> bool;

    /// The link to the board (USB serial or WebSocket), one text line per message.
    type Board;
    #[wasm_bindgen(js_name = makeLink)]
    fn make_link(
        onboard: bool,
        on_line: &Closure<dyn FnMut(String)>,
        on_close: &Closure<dyn FnMut()>,
    ) -> Board;
    #[wasm_bindgen(method, catch)]
    async fn open(this: &Board, reuse: bool) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(method, catch)]
    async fn send(this: &Board, line: &str) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(method)]
    async fn close(this: &Board);

    /// The board's `/api/info` (JSON) when it serves this page, else null.
    #[wasm_bindgen(js_name = onboardInfo)]
    async fn onboard_info() -> JsValue;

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
    wifi: RwSignal<Option<WifiStatus>>,
    error: RwSignal<String>,
    log: RwSignal<Vec<String>>,
    /// The board serves this page over its WiFi hotspot.
    onboard: RwSignal<bool>,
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
            Reply::Wifi(w) => self.wifi.set(Some(w)),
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
            ui.wifi.set(None);
            ui.scanning.set(false);
        });
        let board = make_link(self.onboard.get_untracked(), &on_line, &on_close);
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
        send(Command::Wifi(WifiUpdate::default()));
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
        BmsKind::Daly => "Daly",
        BmsKind::Ant => "ANT",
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
        "x" => "M18 6 6 18M6 6l12 12",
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

/// The BabelBMS mark: a battery cell, drawn in the current text colour.
fn logo() -> impl IntoView {
    view! {
        <svg class="logo" viewBox="0 0 24 24" aria-hidden="true">
            <rect x="3" y="6" width="16" height="12" rx="2.5" fill="none" stroke="currentColor" stroke-width="2" />
            <path d="M21.5 10.5v3" stroke="currentColor" stroke-width="2" stroke-linecap="round" />
            <rect x="6" y="9" width="4" height="6" rx="1" fill="currentColor" />
            <rect x="11.5" y="9" width="4" height="6" rx="1" fill="currentColor" opacity="0.45" />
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

/// The cell chart plots each cell's deviation from the pack's mean cell
/// voltage. Returns the mean in mV and the half-height of the axis in mV:
/// the smallest round step that holds the largest deviation, at least 10 mV
/// so a balanced pack reads as level instead of magnifying noise.
fn cell_axis(cells: &[u16]) -> Option<(f64, u16)> {
    if cells.is_empty() {
        return None;
    }
    let mean = cells.iter().map(|&c| f64::from(c)).sum::<f64>() / cells.len() as f64;
    let worst = cells
        .iter()
        .map(|&c| (f64::from(c) - mean).abs())
        .fold(0.0, f64::max);
    let half = [10, 20, 50, 100, 200, 500, 1000, 2000, 5000]
        .into_iter()
        .find(|&s| f64::from(s) >= worst)
        .unwrap_or(5000);
    Some((mean, half))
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
        wifi: RwSignal::new(None),
        error: RwSignal::new(String::new()),
        log: RwSignal::new(Vec::new()),
        onboard: RwSignal::new(false),
    };
    let index = RwSignal::new(None::<Result<Index, String>>);
    spawn_local(async move {
        let onboard = onboard_info().await.is_string();
        ui.onboard.set(onboard);
        if onboard {
            // The board that served the page is the one to talk to.
            let _ = ui.connect(true).await;
        } else if serial_available() {
            // Reconnect silently to a board this page was allowed to use before.
            let _ = ui.connect(true).await;
        }
        let r = fetch_bytes(&index_url(onboard))
            .await
            .and_then(|b| serde_json::from_slice::<Index>(&b).map_err(|e| e.to_string()));
        index.set(Some(r));
    });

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

    let reconnect = move |_| {
        spawn_local(async move {
            if let Err(e) = ui.connect(true).await {
                ui.error.set(e);
            }
        });
    };
    let onboard = move || ui.onboard.get();

    let connected = move || matches!(ui.conn.get(), Conn::Connected { .. });
    let ble = move || matches!(ui.conn.get(), Conn::Connected { link, .. } if link == "ble");
    let repo = move || match index.get() {
        Some(Ok(i)) if !i.repo.is_empty() => Some(format!("https://github.com/{}", i.repo)),
        _ => None,
    };

    view! {
        <header class="topbar">
            <div class="topbar-inner">
                <a class="brand" href="./">{logo()}"BabelBMS"</a>
                <div class="topbar-right">
                    {move || match ui.conn.get() {
                        Conn::Disconnected => view! {
                            <span class="conn"><i class="dot muted"></i>"No board"</span>
                        }.into_any(),
                        Conn::Connecting => view! {
                            <span class="conn"><i class="dot busy"></i>"Connecting…"</span>
                        }.into_any(),
                        Conn::Silent => view! {
                            <span class="conn"><i class="dot warn"></i>"Board not answering"</span>
                            <button class="btn quiet" on:click=disconnect>"Disconnect"</button>
                        }.into_any(),
                        Conn::Connected { version, link } => view! {
                            <span class="conn">
                                <i class="dot good"></i>
                                <span>"Board " {version}</span>
                                <span class="conn-sub">
                                    {if link == "ble" { "Bluetooth" } else { "wired UART" }}
                                    {move || onboard().then_some(", over WiFi")}
                                </span>
                            </span>
                            {move || (!onboard()).then(|| view! {
                                <button class="btn quiet" on:click=disconnect>"Disconnect"</button>
                            })}
                        }.into_any(),
                    }}
                </div>
            </div>
        </header>

        <main class="page">
            {move || (!serial_available() && !onboard()).then(|| view! {
                <div class="alert bad">
                    {icon("alert")}
                    <p><b>"This browser can't reach USB devices."</b>
                    " Open this page in Chrome or Edge on a computer to set up a board."</p>
                </div>
            })}
            {move || (!ui.error.get().is_empty()).then(|| view! {
                <div class="alert bad" role="alert">
                    {icon("alert")}
                    <p>{ui.error.get()}</p>
                    <button class="btn quiet" on:click=move |_| ui.error.set(String::new())>"Dismiss"</button>
                </div>
            })}

            {move || match ui.conn.get() {
                Conn::Connected { .. } => ().into_any(),
                c if onboard() => {
                    let busy = c == Conn::Connecting;
                    view! {
                        <div class="intro">
                            <h1>"Connecting to the board"</h1>
                            <p>"This page comes from the board itself, over its WiFi. If it doesn't connect, check that this device is still on the board's network “BabelBMS-…”."</p>
                            <button class="btn primary" on:click=reconnect disabled=busy>
                                {icon("plug")}
                                {if busy { "Connecting…" } else { "Reconnect" }}
                            </button>
                        </div>
                    }.into_any()
                }
                Conn::Silent => view! {
                    <div class="intro">
                        <h1>"The board doesn't answer"</h1>
                        <p>
                            "Its USB port opened, but the firmware didn't reply. It is probably older than the setup feature. "
                            "Install the latest firmware below, then connect again."
                        </p>
                    </div>
                }.into_any(),
                c => {
                    let busy = c == Conn::Connecting;
                    view! {
                        <div class="intro">
                            <h1>"Connect your board"</h1>
                            <p>
                                "Plug the BabelBMS board into this computer with a USB data cable. "
                                "From here you pair it with your BMS, set up the VESC link, watch the pack and update the firmware."
                            </p>
                            <button class="btn primary" on:click=connect disabled=!serial_available() || busy>
                                {icon("plug")}
                                {if busy { "Connecting…" } else { "Connect board" }}
                            </button>
                            <p class="hint">"The browser lists USB devices: pick “BabelBMS Battery”."</p>
                            <p class="hint">
                                "No computer at hand? Press the board's RESET button three times in a row, "
                                "then join its WiFi “BabelBMS-…” with a phone: the board serves this page itself."
                            </p>
                        </div>
                    }.into_any()
                }
            }}

            <Show when=connected>
                <LiveData ui=ui />
                <Show when=ble>
                    <Pairing ui=ui />
                </Show>
                <CanPanel ui=ui />
                <onboard::Hotspot ui=ui />
            </Show>
            {move || if onboard() {
                view! { <onboard::Firmware ui=ui index=index /> }.into_any()
            } else {
                view! { <Firmware ui=ui index=index /> }.into_any()
            }}

            <details class="log">
                <summary>"Board messages" <span class="count">{move || ui.log.get().len()}</span></summary>
                <pre>{move || {
                    let l = ui.log.get();
                    if l.is_empty() { "Nothing yet.".to_string() } else { l.join("\n") }
                }}</pre>
            </details>
        </main>

        <footer class="footer">
            <span>"BabelBMS: JBD, JK, Daly and ANT battery data for your computer and your VESC."</span>
            {move || repo().map(|r| view! { <a href=r target="_blank" rel="noopener">"Source"</a> })}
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
        let pin = if p.is_empty() || !d.kind.uses_pin() {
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
        <section class="section">
            <div class="section-head">
                <h2>"Bluetooth pairing"</h2>
                <p>"The board reads one BMS. Close the BMS phone app first: a BMS takes one Bluetooth connection at a time."</p>
            </div>
            <div class="section-body">
                <div class="row">
                    <span class="row-label">"Paired with"</span>
                    {move || match paired() {
                        Some((kind, addr)) => view! {
                            <span class="row-value">
                                {kind_label(kind)} " " <span class="num">{DisplayAddr(addr).to_string()}</span>
                                {ui.status.get().is_some_and(|s| s.pin).then_some(", PIN saved")}
                            </span>
                            <button class="btn quiet" on:click=forget>"Forget"</button>
                        }.into_any(),
                        None => view! { <span class="row-value muted-text">"Nothing yet"</span> }.into_any(),
                    }}
                </div>

                <div class="toolbar">
                    <button class="btn" on:click=scan disabled=move || ui.scanning.get()>
                        {move || if ui.scanning.get() {
                            view! { <span class="spinner"></span>"Scanning…" }.into_any()
                        } else {
                            view! { {icon("search")}"Scan for BMSes" }.into_any()
                        }}
                    </button>
                    <label class="field inline">
                        <span>"JBD PIN"</span>
                        <input
                            class="pin num"
                            maxlength="16"
                            autocomplete="off"
                            placeholder="factory PINs"
                            prop:value=move || pin.get()
                            on:input=move |ev| pin.set(event_target_value(&ev))
                        />
                    </label>
                </div>
                <p class="hint">"Leave the PIN empty and the board tries 123456, 123123 and 000000. JK, Daly and ANT need none."</p>

                {move || {
                    let list = ui.devices.get();
                    (!list.is_empty()).then(|| view! {
                        <table class="table">
                            <thead><tr><th>"Name"</th><th>"Type"</th><th>"Signal"</th><th class="hide-sm">"Address"</th><th></th></tr></thead>
                            <tbody>
                                {list.into_iter().map(|d| {
                                    let is_paired = paired().map(|(_, a)| a) == Some(d.addr);
                                    let bars = signal_bars(d.rssi);
                                    let dev = d.clone();
                                    view! {
                                        <tr class:current=is_paired>
                                            <td>{if d.name.is_empty() { "Unnamed".to_string() } else { d.name.clone() }}</td>
                                            <td>{kind_label(d.kind)}</td>
                                            <td>
                                                <span class="bars" aria-hidden="true">
                                                    {(1..=4).map(|i| view! { <i class:on=i <= bars></i> }).collect_view()}
                                                </span>
                                                <span class="num muted-text">{format!(" {} dBm", d.rssi)}</span>
                                            </td>
                                            <td class="num hide-sm">{DisplayAddr(d.addr).to_string()}</td>
                                            <td class="cell-action">
                                                <button
                                                    class="btn"
                                                    disabled=move || matches!(ui.pair.get(), PairUi::Busy(_))
                                                    on:click=move |_| pair_with(dev.clone())
                                                >{if is_paired { "Pair again" } else { "Pair" }}</button>
                                            </td>
                                        </tr>
                                    }
                                }).collect_view()}
                            </tbody>
                        </table>
                    })
                }}
                {move || (!ui.scanning.get() && ui.devices.get().is_empty() && ui.log.get().iter().any(|l| l.starts_with("SCAN count=0"))).then(|| view! {
                    <p class="status warn">{icon("info")}"No supported BMS found. Is it awake (some sleep until current flows) and in range?"</p>
                })}
                {move || match ui.pair.get() {
                    PairUi::None => ().into_any(),
                    PairUi::Busy(m) => view! { <p class="status busy"><span class="spinner"></span>{m}</p> }.into_any(),
                    PairUi::Done(m) => view! { <p class="status good">{icon("check")}{m}</p> }.into_any(),
                    PairUi::Failed(m) => view! { <p class="status bad">{icon("alert")}{m}</p> }.into_any(),
                }}
            </div>
        </section>
    }
}

fn fmt_milli(v: i64, unit: &str) -> String {
    format!("{:.2} {unit}", v as f64 / 1000.0)
}

/// Every cell in one chart: a column per cell, up or down from the pack's
/// mean, with the lowest and highest labelled. Hover shows each cell's
/// voltage; the table below the chart lists them all.
fn cell_chart(cells: &[u16]) -> impl IntoView + use<> {
    let Some((mean, half)) = cell_axis(cells) else {
        return ().into_any();
    };
    let lo = cells.iter().copied().min().unwrap_or_default();
    let hi = cells.iter().copied().max().unwrap_or_default();
    let delta = hi - lo;
    let lo_at = cells.iter().position(|&c| c == lo).unwrap_or_default();
    let hi_at = cells.iter().position(|&c| c == hi).unwrap_or_default();
    // Share of the plot's half-height a deviation covers, clamped to the plot.
    let pct = |mv: u16| ((f64::from(mv) - mean) / f64::from(half) * 50.0).clamp(-50.0, 50.0);
    let ticks = [
        i32::from(half),
        i32::from(half) / 2,
        0,
        -i32::from(half) / 2,
        -i32::from(half),
    ];
    let tone = spread_tone(delta);
    view! {
        <div class="cells">
            <div class="cells-head">
                <h3>"Cells"</h3>
                <p class="cells-summary">
                    <span>{cells.len()} " in series"</span>
                    <span>"mean " <b class="num">{format!("{:.3} V", mean / 1000.0)}</b></span>
                    <span>"spread " <b class=format!("num spread {}", tone.class())>{format!("{delta} mV")}</b></span>
                </p>
            </div>
            <div class="chart" role="img"
                aria-label=format!("{} cells from {:.3} V to {:.3} V, spread {delta} mV", cells.len(), f64::from(lo) / 1000.0, f64::from(hi) / 1000.0)>
                <div class="chart-axis" aria-hidden="true">
                    {ticks.iter().map(|t| view! {
                        <span style=format!("top:{}%", 50.0 - f64::from(*t) / f64::from(half) * 50.0)>
                            {if *t == 0 { "mean".to_string() } else if *t == i32::from(half) { format!("{t:+} mV") } else { format!("{t:+}") }}
                        </span>
                    }).collect_view()}
                </div>
                <div class="chart-plot">
                    {ticks.iter().map(|t| view! {
                        <i class="grid" class:zero=*t == 0 style=format!("top:{}%", 50.0 - f64::from(*t) / f64::from(half) * 50.0)></i>
                    }).collect_view()}
                    <div class="cols" style=format!("--n:{}", cells.len())>
                        {cells.iter().enumerate().map(|(i, &mv)| {
                            let p = pct(mv);
                            let (top, height) = if p >= 0.0 { (50.0 - p, p) } else { (50.0, -p) };
                            let label = (i == lo_at || i == hi_at) && delta > 0;
                            view! {
                                <div class="col" tabindex="0" title=format!("Cell {}: {:.3} V ({:+.0} mV)", i + 1, f64::from(mv) / 1000.0, f64::from(mv) - mean)>
                                    <i class="bar" class:down=p < 0.0 style=format!("top:{top:.2}%;height:max({height:.2}%, 1px)")></i>
                                    {label.then(|| view! {
                                        <span class="bar-label" class:below=p < 0.0
                                            style={if p >= 0.0 { format!("bottom:{:.2}%", 50.0 + p) } else { format!("top:{:.2}%", 50.0 - p) }}>
                                            {format!("{:.3}", f64::from(mv) / 1000.0)}
                                        </span>
                                    })}
                                </div>
                            }
                        }).collect_view()}
                    </div>
                </div>
                <div class="chart-x" class:dense={cells.len() > 12} aria-hidden="true" style=format!("--n:{}", cells.len())>
                    {(1..=cells.len()).map(|i| view! { <span>{i}</span> }).collect_view()}
                </div>
            </div>
            <details class="cells-table">
                <summary>"Show as a table"</summary>
                <table class="table compact">
                    <thead><tr><th>"Cell"</th><th>"Voltage"</th><th>"From mean"</th></tr></thead>
                    <tbody>
                        {cells.iter().enumerate().map(|(i, &mv)| view! {
                            <tr>
                                <td class="num">{i + 1}</td>
                                <td class="num">{format!("{:.3} V", f64::from(mv) / 1000.0)}</td>
                                <td class="num">{format!("{:+.0} mV", f64::from(mv) - mean)}</td>
                            </tr>
                        }).collect_view()}
                    </tbody>
                </table>
            </details>
        </div>
    }
    .into_any()
}

#[component]
fn LiveData(ui: Ui) -> impl IntoView {
    let link = move || ui.status.get().map(|s| s.state);
    let paired = move || ui.status.get().and_then(|s| s.paired);
    view! {
        <section class="panel">
            <div class="panel-head">
                <h2>"Battery"</h2>
                {move || link().map(|s| view! {
                    <span class="conn">
                        <i class=format!("dot {}", state_tone(s).class())></i>
                        {state_label(s)}
                        {paired().map(|(kind, addr)| view! {
                            <span class="conn-sub">{kind_label(kind)} " " <span class="num">{DisplayAddr(addr).to_string()}</span></span>
                        })}
                    </span>
                })}
            </div>
            {move || match ui.data.get() {
                None => match link() {
                    Some(LinkState::Idle) => view! {
                        <p class="empty">"No BMS paired. Scan below and pick yours; its live data then shows here."</p>
                    }.into_any(),
                    Some(LinkState::Locked) => view! {
                        <p class="empty">"The BMS is password protected. Pair it again below with its PIN."</p>
                    }.into_any(),
                    _ => view! {
                        <div class="skeleton" aria-label="Waiting for the BMS">
                            <i style="width:9rem;height:3.5rem"></i>
                            <i style="width:100%;height:6px"></i>
                            <i style="width:70%"></i>
                            <i style="width:100%;height:9rem"></i>
                        </div>
                    }.into_any(),
                },
                Some(s) => {
                    let watts = s.voltage_mv as f64 * s.current_ma as f64 / 1e6;
                    let state = if s.is_charging() {
                        "Charging"
                    } else if s.is_discharging() {
                        "Discharging"
                    } else {
                        "Idle"
                    };
                    let left = time_left(&s).map(|(to_full, m)| {
                        format!("{} {}", fmt_minutes(m), if to_full { "to full" } else { "left" })
                    });
                    let temps = s.temperatures.iter().map(|t| format!("{:.1}", t.0 as f64 / 10.0)).collect::<Vec<_>>();
                    view! {
                        <div class="charge">
                            <div class="charge-figure">
                                <b>{s.soc_percent}<small>"%"</small></b>
                                <span>{state}{left.map(|l| format!(", {l}"))}</span>
                            </div>
                            <div class=format!("meter {}", soc_tone(s.soc_percent).class())
                                role="meter" aria-valuemin="0" aria-valuemax="100" aria-valuenow=s.soc_percent>
                                <i style=format!("width:{}%", s.soc_percent.min(100))></i>
                            </div>
                        </div>
                        <dl class="readings">
                            <div><dt>"Voltage"</dt><dd class="num">{fmt_milli(s.voltage_mv as i64, "V")}</dd></div>
                            <div><dt>"Current"</dt><dd class="num">{fmt_milli(s.current_ma as i64, "A")}</dd></div>
                            <div><dt>"Power"</dt><dd class="num">{format!("{:.0} W", watts.abs())}</dd></div>
                            <div><dt>"Capacity"</dt><dd class="num">{format!("{:.1} of {:.1} Ah", s.remaining_mah as f64 / 1000.0, s.full_charge_mah as f64 / 1000.0)}</dd></div>
                            <div><dt>"Temperature"</dt><dd class="num">{if temps.is_empty() { "–".to_string() } else { format!("{}\u{a0}°C", temps.join(" · ")) }}</dd></div>
                            <div><dt>"Cycles"</dt><dd class="num">{s.cycle_count}</dd></div>
                        </dl>
                        <p class="switches">
                            <span class={if s.charge_fet_on { "good" } else { "bad" }}>
                                {icon(if s.charge_fet_on { "check" } else { "x" })}
                                {if s.charge_fet_on { "Charging allowed" } else { "Charging blocked" }}
                            </span>
                            <span class={if s.discharge_fet_on { "good" } else { "bad" }}>
                                {icon(if s.discharge_fet_on { "check" } else { "x" })}
                                {if s.discharge_fet_on { "Discharging allowed" } else { "Discharging blocked" }}
                            </span>
                            {s.faults.any().then(|| view! { <span class="bad">{icon("alert")}"Protection active"</span> })}
                        </p>
                        {cell_chart(&s.cell_mv)}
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
        <section class="section">
            <div class="section-head">
                <h2>"VESC over CAN"</h2>
                <p>"The board joins the VESC's CAN bus as a VESC BMS, so the controller sees the pack and can limit current by it. Wire an SN65HVD230: CTX to GPIO4, CRX to GPIO5."</p>
            </div>
            <div class="section-body">
                {move || match (draft.get(), ui.can.get()) {
                    (Some(d), Some(c)) => {
                        let (tone, title, detail) = bus_state(c.bus);
                        view! {
                            <div class="row">
                                <span class="row-label">"Bus"</span>
                                <span class="row-value">
                                    <span class=format!("state {}", tone.class())><i class="dot"></i>{title}</span>
                                    <span class="muted-text">" " {detail}</span>
                                    {(c.vescs > 0).then(|| view! {
                                        <span class="muted-text">{format!(" {} VESC{} heard.", c.vescs, if c.vescs == 1 { "" } else { "s" })}</span>
                                    })}
                                </span>
                            </div>
                            {c.id_conflict.then(|| view! {
                                <p class="status bad">{icon("alert")}"Another device on the bus uses node ID " {c.settings.node_id} ". Pick a different one."</p>
                            })}
                            <label class="check">
                                <input
                                    type="checkbox"
                                    class="switch"
                                    prop:checked=d.enabled
                                    on:change=move |ev| { let on = event_target_checked(&ev); edit(&|s| s.enabled = on) }
                                />
                                "Send BMS data on CAN"
                            </label>
                            <div class="fields">
                                <label class="field">
                                    <span>"Node ID"</span>
                                    <input
                                        type="number"
                                        class="num"
                                        min="0"
                                        max="254"
                                        prop:value=d.node_id.to_string()
                                        on:change=move |ev| {
                                            if let Ok(id) = event_target_value(&ev).parse::<u8>() {
                                                edit(&|s| s.node_id = id.min(254));
                                            }
                                        }
                                    />
                                    <small>"Unique on the bus"</small>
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
                                    <small>"VESC Tool default: 500"</small>
                                </label>
                                <label class="field">
                                    <span>"Updates per second"</span>
                                    <input
                                        type="number"
                                        class="num"
                                        min="1"
                                        max=CanSettings::MAX_RATE_HZ.to_string()
                                        prop:value=d.rate_hz.to_string()
                                        on:change=move |ev| {
                                            if let Ok(hz) = event_target_value(&ev).parse::<u8>() {
                                                edit(&|s| s.rate_hz = hz.clamp(1, CanSettings::MAX_RATE_HZ));
                                            }
                                        }
                                    />
                                    <small>{format!("1 to {}", CanSettings::MAX_RATE_HZ)}</small>
                                </label>
                            </div>
                            <div class="actions">
                                <button class="btn primary" on:click=save disabled=move || !changed() || saving.get()>
                                    {move || if saving.get() { "Saving…" } else { "Save" }}
                                </button>
                                <button class="btn quiet" on:click=revert disabled=move || !changed()>"Undo changes"</button>
                                {move || changed().then(|| view! { <span class="unsaved">"Unsaved changes"</span> })}
                            </div>
                        }.into_any()
                    }
                    _ => view! {
                        <div class="skeleton" aria-label="Reading the CAN settings">
                            <i style="width:60%"></i><i style="width:40%"></i><i style="width:100%;height:2.4rem"></i>
                        </div>
                    }.into_any(),
                }}
            </div>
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

/// The release list: next to the page on Pages, from Pages on the board.
fn index_url(onboard: bool) -> String {
    if onboard {
        format!("{PAGES_URL}{INDEX_URL}")
    } else {
        INDEX_URL.into()
    }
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
        <section class="section">
            <div class="section-head">
                <h2>"Firmware"</h2>
                <p>"Installs over USB. Pairing and settings stay on the board."</p>
            </div>
            <div class="section-body">
                {move || match index.get() {
                    None => view! {
                        <div class="skeleton" aria-label="Loading releases"><i style="width:50%"></i><i style="width:100%;height:2.4rem"></i></div>
                    }.into_any(),
                    Some(Err(e)) => view! { <p class="status bad">{icon("alert")}"Couldn't load the release list: " {e}</p> }.into_any(),
                    Some(Ok(i)) if i.releases.is_empty() => view! {
                        <p class="empty">"No firmware released yet. A board you build yourself installs with "<code>"cargo xtask flash"</code>"."</p>
                    }.into_any(),
                    Some(Ok(i)) => view! {
                        {move || board_version().map(|b| view! {
                            <div class="row">
                                <span class="row-label">"On the board"</span>
                                <span class="row-value num">{b.clone()}</span>
                                {match latest() {
                                    Some(l) if l == b => view! { <span class="state good">{icon("check")}"Latest"</span> }.into_any(),
                                    Some(l) => view! { <span class="state warn">{format!("{l} available")}</span> }.into_any(),
                                    None => ().into_any(),
                                }}
                            </div>
                        })}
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
                                <a class="small-link" href=move || release().map(|r| r.url).unwrap_or_default() target="_blank" rel="noopener">
                                    "Release notes" {icon("external")}
                                </a>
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
                    }.into_any(),
                }}
                {move || if !serial_available() {
                    view! { <p class="status bad">{icon("alert")}"Installing needs Chrome or Edge on a computer."</p> }.into_any()
                } else if matches!(ui.conn.get(), Conn::Connected { .. }) && state.get() == FwUi::Idle {
                    view! {
                        <div class="actions">
                            <button class="btn primary" on:click=to_download_mode>{icon("download")}"Update this board"</button>
                            <span class="hint">"The board restarts into its download mode, then you pick it once more."</span>
                        </div>
                    }.into_any()
                } else {
                    view! {
                        {move || (state.get() == FwUi::WaitPort).then(|| view! {
                            <p class="status busy">{icon("info")}"The board restarted into its download mode. Click Install, then pick “USB JTAG/serial debug unit”."</p>
                        })}
                        <div class="actions">
                            <button class="btn primary" on:click=install disabled=move || matches!(state.get(), FwUi::Busy(_))>
                                {icon("download")}"Install"
                            </button>
                            {move || (state.get() == FwUi::Idle).then(|| view! {
                                <span class="hint">
                                    "New board, or it doesn't answer? Hold BOOT while you plug it in, release it, "
                                    "then click Install and pick “USB JTAG/serial debug unit”."
                                </span>
                            })}
                        </div>
                    }.into_any()
                }}
                {move || progress.get().map(|p| view! {
                    <div class="meter good progress" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow=format!("{:.0}", p * 100.0)>
                        <i style=format!("width:{:.1}%", p * 100.0)></i>
                    </div>
                })}
                {move || match state.get() {
                    FwUi::Busy(m) => view! { <p class="status busy"><span class="spinner"></span>{m}</p> }.into_any(),
                    FwUi::Done(m) => view! { <p class="status good">{icon("check")}{m}</p> }.into_any(),
                    FwUi::Failed(m) => view! { <p class="status bad">{icon("alert")}{m}</p> }.into_any(),
                    FwUi::Idle | FwUi::WaitPort => ().into_any(),
                }}
            </div>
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
    fn scales_the_cell_chart_to_a_round_step() {
        assert_eq!(cell_axis(&[]), None);
        // Balanced: 3 mV around the mean still gets the 10 mV floor.
        assert_eq!(cell_axis(&[3300, 3306]), Some((3303.0, 10)));
        // 28 mV spread around 3312 mV: worst deviation 14 mV, so 20 mV.
        let (mean, half) = cell_axis(&[3298, 3326, 3312]).unwrap();
        assert!((mean - 3312.0).abs() < 1e-9);
        assert_eq!(half, 20);
        // A dead cell far off the rest.
        assert_eq!(cell_axis(&[3300, 3300, 3300, 2500]).unwrap().1, 1000);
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
