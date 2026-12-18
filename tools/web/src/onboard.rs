//! Firmware updates in on-board mode: the board serves this page on its
//! WiFi hotspot and takes the new firmware over WiFi.
//!
//! The upload is the same image the USB install writes (one file per board,
//! from the GitHub Releases). The board writes the app into its other app
//! slot and the web app into its `web` partition, checks both, then restarts
//! into the new firmware (`crates/onboard-web/src/update.rs`).
//!
//! The image comes from the release list on the Pages site when this phone
//! or laptop also has internet, or from a file picked on the device.

use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::prelude::*;

use crate::{Conn, FwUi, Index, PAGES_URL, Ui, default_release, fetch_bytes, icon, js_err};

#[wasm_bindgen(module = "/src/platform.js")]
extern "C" {
    #[wasm_bindgen(js_name = uploadFirmware, catch)]
    async fn upload_firmware(
        bytes: &js_sys::Uint8Array,
        on_progress: &Closure<dyn FnMut(f64, f64)>,
    ) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = readFile, catch)]
    async fn read_file(file: &web_sys::File) -> Result<JsValue, JsValue>;
}

/// The board this page runs on; on-board mode has no board picker.
const BOARD: &str = "esp32s3-supermini";

/// Uploads `bytes` and follows the board through its restart.
async fn install(
    ui: Ui,
    state: RwSignal<FwUi>,
    progress: RwSignal<Option<f64>>,
    what: String,
    bytes: Vec<u8>,
) {
    state.set(FwUi::Busy(format!("Sending {what} to the board…")));
    let on_progress = Closure::<dyn FnMut(f64, f64)>::new(move |sent: f64, total: f64| {
        let share = if total > 0.0 { sent / total } else { 0.0 };
        progress.set(Some(share));
        let msg = if share >= 1.0 {
            "Checking and writing… keep this page open.".to_string()
        } else {
            format!("Sending… {:.0} %. Keep this page open.", share * 100.0)
        };
        state.set(FwUi::Busy(msg));
    });
    let array = js_sys::Uint8Array::from(bytes.as_slice());
    let result = upload_firmware(&array, &on_progress).await;
    progress.set(None);
    match result {
        Ok(_) => {
            state.set(FwUi::Done(format!(
                "{what} installed. The board restarts and turns its WiFi back on; reconnecting…"
            )));
            // The board needs a few seconds, and the phone may have to rejoin.
            for _ in 0..20 {
                gloo_timers::future::TimeoutFuture::new(3000).await;
                if ui.connect(true).await.is_ok() {
                    state.set(FwUi::Done(format!("{what} installed.")));
                    return;
                }
            }
            state.set(FwUi::Done(format!(
                "{what} installed. Join the board's WiFi again and reload this page."
            )));
        }
        Err(e) => state.set(FwUi::Failed(format!(
            "The board didn't take it: {}",
            js_err(e)
        ))),
    }
}

#[component]
pub fn Firmware(ui: Ui, index: RwSignal<Option<Result<Index, String>>>) -> impl IntoView {
    let state = RwSignal::new(FwUi::Idle);
    // Share of the image sent, 0..=1, while uploading.
    let progress = RwSignal::new(None::<f64>);
    let tag = RwSignal::new(String::new());
    let file = RwSignal::new(None::<web_sys::File>);

    let releases = move || match index.get() {
        Some(Ok(i)) => i.releases,
        _ => Vec::new(),
    };
    Effect::new(move || {
        if tag.get_untracked().is_empty()
            && let Some(r) = default_release(&releases())
        {
            tag.set(r.tag.clone());
        }
    });
    let busy = move || matches!(state.get(), FwUi::Busy(_));

    let install_release = move |_| {
        let Some(release) = releases()
            .into_iter()
            .find(|r| r.tag == tag.get_untracked())
        else {
            return state.set(FwUi::Failed("Pick a version first.".into()));
        };
        let Some(entry) = release.targets.iter().find(|t| t.target == BOARD).cloned() else {
            return state.set(FwUi::Failed(format!(
                "{} has no build for this board.",
                release.tag
            )));
        };
        spawn_local(async move {
            state.set(FwUi::Busy(format!("Downloading {}…", release.tag)));
            match fetch_bytes(&format!("{PAGES_URL}{}", entry.path)).await {
                Ok(bytes) => install(ui, state, progress, release.tag, bytes).await,
                Err(e) => state.set(FwUi::Failed(format!("Downloading failed: {e}"))),
            }
        });
    };

    let install_file = move |_| {
        let Some(f) = file.get_untracked() else {
            return state.set(FwUi::Failed("Pick the firmware file first.".into()));
        };
        spawn_local(async move {
            let name = f.name();
            match read_file(&f).await {
                Ok(v) => {
                    let bytes = js_sys::Uint8Array::new(&v).to_vec();
                    install(ui, state, progress, name, bytes).await;
                }
                Err(e) => state.set(FwUi::Failed(js_err(e))),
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
                <p>"Installs over WiFi. Pairing and settings stay on the board."</p>
            </div>
            <div class="section-body">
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
                {move || match index.get() {
                    Some(Ok(i)) if !i.releases.is_empty() => view! {
                        <div class="fields">
                            <label class="field">
                                <span>"Version"</span>
                                <select prop:value=move || tag.get() on:change=move |ev| tag.set(event_target_value(&ev))>
                                    {i.releases.iter().map(|r| view! {
                                        <option value=r.tag.clone()>
                                            {format!("{}{}", r.tag, if r.prerelease { " (pre-release)" } else { "" })}
                                        </option>
                                    }).collect_view()}
                                </select>
                            </label>
                        </div>
                        <div class="actions">
                            <button class="btn primary" on:click=install_release disabled=busy>
                                {icon("download")}"Install"
                            </button>
                        </div>
                    }.into_any(),
                    Some(_) => view! {
                        <p class="hint">
                            "No internet here for the release list. Download "
                            <code>{format!("babel-bms-{BOARD}.bin")}</code>
                            " from the releases on another network first, then pick it below."
                        </p>
                    }.into_any(),
                    None => view! {
                        <div class="skeleton" aria-label="Loading releases"><i style="width:50%"></i></div>
                    }.into_any(),
                }}
                <div class="fields">
                    <label class="field">
                        <span>"Firmware file"</span>
                        <input
                            type="file"
                            accept=".bin"
                            on:change=move |ev| {
                                let input: web_sys::HtmlInputElement = event_target(&ev);
                                file.set(input.files().and_then(|l| l.get(0)));
                            }
                        />
                    </label>
                </div>
                <div class="actions">
                    <button class="btn" on:click=install_file disabled=move || busy() || file.get().is_none()>
                        {icon("download")}"Install file"
                    </button>
                    <span class="hint">"The board keeps its old firmware if the file is damaged or for another board."</span>
                </div>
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
