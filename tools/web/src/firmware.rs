//! Firmware updates: the release list, and installing over USB or WiFi.

use bms_console::Command;
use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;
use wasm_bindgen::prelude::*;

use crate::board::{fetch_bytes, flash_image, js_err, pick_rom_port, send, serial_available};
use crate::state::{Conn, Ui};
use crate::usb;
use crate::view::icon;

/// Written by `cargo xtask dist` for each release; the Pages build serves the
/// latest release's copy (`.github/workflows/pages.yml`).
pub(crate) const INDEX_URL: &str = "firmware/index.json";
/// Where the setup site lives: the release list in on-board mode, when the
/// phone or laptop also has internet. The Pages and release builds set
/// `BABEL_BMS_PAGES_URL` to the site's address as GitHub Pages reports it (a
/// custom domain included); other builds use the default.
pub(crate) const PAGES_URL: &str = match option_env!("BABEL_BMS_PAGES_URL") {
    Some(url) => url,
    None => "https://babel-bms.molitor.dev/",
};

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub(crate) struct Index {
    pub(crate) releases: Vec<Release>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub(crate) struct Release {
    pub(crate) tag: String,
    #[serde(default)]
    pub(crate) prerelease: bool,
    #[serde(default)]
    pub(crate) published_at: String,
    pub(crate) url: String,
    pub(crate) targets: Vec<TargetEntry>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub(crate) struct TargetEntry {
    /// The board, such as `esp32s3-supermini`.
    pub(crate) target: String,
    #[serde(default)]
    pub(crate) description: String,
    /// Path of the image, relative to this page.
    pub(crate) path: String,
    /// Flash address the image goes to.
    #[serde(default)]
    pub(crate) offset: u32,
}

/// The SuperMini, the only board before firmware named its board in `HELLO`.
const LEGACY_BOARD: &str = "esp32s3-supermini";

/// The board a `HELLO` names; firmware from before the field ran only on
/// the SuperMini.
pub(crate) fn board_or_legacy(board: &str) -> &str {
    if board.is_empty() {
        LEGACY_BOARD
    } else {
        board
    }
}

/// A board's name for people; unknown ids (a newer release) show as they are.
pub(crate) fn board_label(target: &str) -> &str {
    match target {
        "esp32s3-supermini" => "ESP32-S3 SuperMini",
        "esp32s3-devkitc" => "ESP32-S3-DevKitC-1",
        "esp32c3-supermini" => "ESP32-C3 SuperMini",
        other => other,
    }
}

/// The board a connected firmware runs on, if any.
pub(crate) fn connected_board(conn: &Conn) -> Option<String> {
    match conn {
        Conn::Connected { board, .. } => Some(board.clone()),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum FwUi {
    Idle,
    /// The board was sent to its ROM download mode; pick that port next.
    WaitPort,
    Busy(String),
    Done(String),
    Failed(String),
}

/// The release list: next to the page on Pages, from Pages on the board.
pub(crate) fn index_url(onboard: bool) -> String {
    if onboard {
        format!("{PAGES_URL}{INDEX_URL}")
    } else {
        INDEX_URL.into()
    }
}

/// The release the page offers first: the newest that isn't a pre-release.
pub(crate) fn default_release(releases: &[Release]) -> Option<&Release> {
    releases.iter().find(|r| !r.prerelease).or(releases.first())
}

#[component]
pub(crate) fn Firmware(ui: Ui, index: RwSignal<Option<Result<Index, String>>>) -> impl IntoView {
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
    // The connected board's own build first, else keep the pick, else the first.
    Effect::new(move || {
        let Some(r) = release() else { return };
        let here = connected_board(&ui.conn.get());
        let pick = here
            .and_then(|h| r.targets.iter().find(|t| t.target == h))
            .or_else(|| r.targets.iter().find(|t| t.target == board.get_untracked()))
            .or_else(|| r.targets.first());
        if let Some(t) = pick
            && t.target != board.get_untracked()
        {
            board.set(t.target.clone());
        }
    });
    let other_board = move || {
        connected_board(&ui.conn.get()).filter(|h| !board.get().is_empty() && *h != board.get())
    };

    let to_download_mode = move |_| {
        state.set(FwUi::WaitPort);
        send(Command::Bootloader);
    };

    // all: list every serial port, not only the known download-mode ones.
    let install = move |all: bool| {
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
            let filters = if all {
                "[]".to_string()
            } else {
                usb::filters_json(&usb::DOWNLOAD)
            };
            let port = match pick_rom_port(&filters).await {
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
                ui.message(format!("esptool: {}", l.trim_end()));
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
                                        <option value=t.target.clone() title=t.description.clone()>{board_label(&t.target).to_string()}</option>
                                    }).collect_view())}
                                </select>
                                {move || other_board().map(|h| view! {
                                    <span class="hint">{format!("The connected board is an {}.", board_label(&h))}</span>
                                })}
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
                            <p class="status busy">{icon("info")}"The board restarted into its download mode. Click Install, then pick it once more (“USB JTAG/serial debug unit” on most computers)."</p>
                            // Firmware up to v0.0.14 leaves an ESP32-S3's USB port
                            // off here, so no port shows up at all.
                            <p class="hint">"Not in the list? Unplug the board, hold BOOT while you plug it back in, release it, then click Install again. Your settings stay on the board."</p>
                        })}
                        <div class="actions">
                            <button class="btn primary" on:click=move |_| install(false) disabled=move || matches!(state.get(), FwUi::Busy(_))>
                                {icon("download")}"Install"
                            </button>
                            {move || (state.get() == FwUi::Idle).then(|| view! {
                                <span class="hint">
                                    "If the board is new or doesn't answer, hold BOOT while you plug it in, release it, "
                                    "then click Install and pick “USB JTAG/serial debug unit” (or “ESP32-S3”)."
                                </span>
                            })}
                        </div>
                        {move || (!matches!(state.get(), FwUi::Busy(_))).then(|| view! {
                            <p class="hint">
                                "If the board isn't in the list, "
                                <button class="link-btn" on:click=move |_| install(true)>"show every serial port"</button>
                                " and pick the one that appeared when you plugged it in."
                            </p>
                        })}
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

    #[test]
    fn firmware_without_a_board_name_is_a_supermini() {
        assert_eq!(board_or_legacy(""), "esp32s3-supermini");
        assert_eq!(board_or_legacy("esp32s3-devkitc"), "esp32s3-devkitc");
        assert_eq!(board_label("esp32s3-devkitc"), "ESP32-S3-DevKitC-1");
        assert_eq!(board_label("esp32s3-new"), "esp32s3-new");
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
            board_label(&i.releases[0].targets[0].target),
            "ESP32-S3 SuperMini"
        );
        assert_eq!(
            i.releases[0].targets[0].path,
            "firmware/babel-bms-esp32s3-supermini.bin"
        );
    }
}
