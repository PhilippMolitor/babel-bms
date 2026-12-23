//! BabelBMS setup, in the browser (Chrome or Edge).
//!
//! - Talks to the board over a line protocol (`crates/bms-console`): the
//!   board scans for BMSes over Bluetooth, pairs with the chosen one and its
//!   PIN (or reads the BMS over a wired UART), streams live data, and
//!   switches its features on with the pins chosen here.
//! - Two ways in, same page:
//!   - from GitHub Pages, over the board's USB serial port (Web Serial).
//!     Installs firmware from the latest GitHub Release, served next to this
//!     page: the board restarts into the ESP32-S3 ROM download mode and
//!     esptool-js writes the image (`src/platform.js`).
//!   - served by the board on its WiFi hotspot (on-board mode), over a
//!     WebSocket. Installs firmware by uploading the same image to the board
//!     (`src/onboard.rs`).
//!
//! Modules: `board` (the link, `src/platform.js`), `state` (what the page
//! knows, updated from replies), `view` (labels, colours, icons, formats),
//! `settings` (the tabs under the battery section), `setup` (the features and
//! their panels), `header` (the pack at a glance in the top bar), `pinmap`
//! (choosing pins on a drawing of the board), `usb`
//! (the USB IDs the port picker lists), and `number` (number fields), and one per panel: `live`, `pairing`,
//! `link` (UART), `computer`, `can`, `relay`, `onboard`, `firmware`, `logs`,
//! `display` (with `editor`, the layout editor, and `screen`, which keeps the
//! layout in step with the board).
//!
//! Only with the `site` feature, which the public site is built with and the
//! board's own copy isn't: `landing` (what BabelBMS is for) and `demo` (a
//! simulated board, opened with `?demo`).

mod board;
mod can;
mod computer;
#[cfg(feature = "site")]
mod demo;
mod display;
mod editor;
mod fets;
mod firmware;
mod header;
#[cfg(feature = "site")]
mod landing;
mod link;
mod live;
mod logs;
mod number;
mod onboard;
mod pairing;
mod pinmap;
mod relay;
mod screen;
mod settings;
mod setup;
mod state;
mod usb;
mod view;

use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::board::{BOARD, fetch_bytes, is_demo, onboard_info, serial_available};
use crate::firmware::{Index, index_url};
use crate::header::{PackGlance, UpdateLink};
use crate::live::LiveData;
use crate::screen::Screen;
use crate::settings::{Settings, Tab};
use crate::state::{Conn, PairUi, Ui, now};
use crate::view::{github_mark, icon, logo};

/// Where the source lives; `build.rs` names the repository the page was built from.
const REPO_URL: &str = env!("BABEL_BMS_REPO_URL");

fn main() {
    console_error_panic_hook::set_once();
    mount_to_body(App);
}

#[component]
fn App() -> impl IntoView {
    let ui = Ui {
        conn: RwSignal::new(Conn::Disconnected),
        caps: RwSignal::new(None),
        pins: RwSignal::new(None),
        tab: RwSignal::new(Tab::Bms),
        open: RwSignal::new(None),
        answers: RwSignal::new(0),
        status: RwSignal::new(None),
        devices: RwSignal::new(Vec::new()),
        scanning: RwSignal::new(false),
        pair: RwSignal::new(PairUi::None),
        data: RwSignal::new(None),
        read_at: RwSignal::new(None),
        clock: RwSignal::new(now()),
        can: RwSignal::new(None),
        wifi: RwSignal::new(None),
        link: RwSignal::new(None),
        hid: RwSignal::new(None),
        relay: RwSignal::new(None),
        screen: Screen::new(),
        restarting: RwSignal::new(false),
        error: RwSignal::new(String::new()),
        log: RwSignal::new(Vec::new()),
        logs: RwSignal::new(Vec::new()),
        onboard: RwSignal::new(false),
    };
    if let Ok(tick) = set_interval_with_handle(move || ui.clock.set(now()), Duration::from_secs(1))
    {
        on_cleanup(move || tick.clear());
    }
    let index = RwSignal::new(None::<Result<Index, String>>);
    spawn_local(async move {
        let onboard = onboard_info().await.is_string();
        ui.onboard.set(onboard);
        // The board that served the page, the demo's, or, silently, one this
        // page was allowed to use before.
        if onboard || is_demo() || serial_available() {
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

    // Also while it restarts for a setting: the page stays as it is.
    let connected = move || ui.caps.with(Option::is_some);
    let wired = move || ui.link.get().map(|l| l.wired);
    #[cfg(feature = "site")]
    let (notice, landing) = {
        let shown = Memo::new(move |_| {
            !is_demo() && !onboard() && !connected() && ui.conn.get() != Conn::Silent
        });
        (
            is_demo().then(|| view! { <demo::Notice ui=ui /> }),
            view! { <Show when=move || shown.get()><landing::Landing /></Show> },
        )
    };
    #[cfg(not(feature = "site"))]
    let (notice, landing) = ((), ());
    view! {
        <header class="topbar">
            <div class="topbar-inner">
                <a class="brand" href="./">{logo()}"BabelBMS"</a>
                <PackGlance ui=ui />
                <div class="topbar-right">
                    <UpdateLink ui=ui index=index />
                    {move || match ui.conn.get() {
                        _ if ui.restarting.get() => view! {
                            <span class="conn"><i class="dot busy"></i>"Restarting…"</span>
                        }.into_any(),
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
                        Conn::Connected { version, .. } => view! {
                            <span class="conn">
                                <i class="dot good"></i>
                                <span class="conn-board">{if is_demo() { "Demo board " } else { "Board " }} {version}</span>
                                <span class="conn-sub">
                                    {move || wired().map(|w| if w { "wired UART" } else { "Bluetooth" })}
                                    {move || onboard().then_some(", over WiFi")}
                                </span>
                            </span>
                            {move || (!onboard() && !is_demo()).then(|| view! {
                                <button class="btn quiet" on:click=disconnect>"Disconnect"</button>
                            })}
                        }.into_any(),
                    }}
                    <a class="source" href=REPO_URL target="_blank" rel="noopener"
                        title="BabelBMS on GitHub" aria-label="BabelBMS on GitHub">
                        {github_mark()}
                    </a>
                </div>
            </div>
        </header>

        <main class="page">
            {notice}
            {move || (!ui.error.get().is_empty()).then(|| view! {
                <div class="alert bad" role="alert">
                    {icon("alert")}
                    <p>{ui.error.get()}</p>
                    <button class="btn quiet" on:click=move |_| ui.error.set(String::new())>"Dismiss"</button>
                </div>
            })}

            {landing}
            {move || match ui.conn.get() {
                _ if connected() => ().into_any(),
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
                            "Its USB port opened, but nothing on it replied. "
                            "Install the latest firmware below, then connect again."
                        </p>
                    </div>
                }.into_any(),
                // The demo's board answers at once.
                _ if is_demo() => ().into_any(),
                c => {
                    let busy = c == Conn::Connecting;
                    view! {
                        <div class="intro" id="connect">
                            <h2>"Connect your board"</h2>
                            <p>
                                "Plug the BabelBMS board into this computer with a USB data cable. "
                                "From here you pair it with your BMS, choose what the board does with the data, watch the pack and update the firmware."
                            </p>
                            {if serial_available() {
                                view! {
                                    <button class="btn primary" on:click=connect disabled=busy>
                                        {icon("plug")}
                                        {if busy { "Connecting…" } else { "Connect board" }}
                                    </button>
                                    <p class="hint">"In the browser's list, pick “BabelBMS Battery”. A new board needs its firmware first, see below."</p>
                                }.into_any()
                            } else {
                                view! {
                                    <p class="status warn">{icon("info")}"This browser can't reach USB devices. Open this page in Chrome or Edge on a computer."</p>
                                }.into_any()
                            }}
                            <p class="hint">
                                "To use a phone instead, press the board's RESET button three times in a row "
                                "and join its WiFi “BabelBMS-…”. The board then serves this page itself."
                            </p>
                        </div>
                    }.into_any()
                }
            }}

            <Show when=connected>
                <LiveData ui=ui />
            </Show>
            <Settings ui=ui index=index onboard=Signal::derive(onboard) />
        </main>

        <footer class="footer">
            <BuildInfo />
        </footer>
    }
}

/// The page's version, commit and commit date, dim in the footer, so a bug
/// report can say which build it is about.
#[component]
fn BuildInfo() -> impl IntoView {
    let version = env!("BABEL_BMS_WEB_VERSION");
    let commit = env!("BABEL_BMS_WEB_COMMIT");
    let date = env!("BABEL_BMS_WEB_DATE");
    let short = commit.get(..7).unwrap_or(commit);
    view! {
        <span class="build" title="Version of this page">
            {version}
            {(!short.is_empty() && !version.contains(short)).then(|| view! {
                " · "
                <a href=format!("{REPO_URL}/commit/{commit}") target="_blank" rel="noopener">{short}</a>
            })}
            {(!date.is_empty()).then(|| format!(" · {date}"))}
        </span>
    }
}
