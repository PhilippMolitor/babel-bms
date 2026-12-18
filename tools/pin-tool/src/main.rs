//! bms-hid firmware setup, in the browser.
//!
//! Picks a firmware build from the GitHub Releases mirrored next to this page
//! (or a `.uf2` the user uploads), rewrites its settings block (BMS PINs and
//! which BMS to pair with) and offers the result as a download. Nothing is
//! compiled and nothing leaves the browser; see `crates/bms-config` for the
//! block format.

mod ble;

use bms_config::{Config, Error as ConfigError};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

/// Written by the Pages workflow from the GitHub Releases.
const INDEX_URL: &str = "firmware/index.json";

#[derive(Debug, Clone, Deserialize, PartialEq)]
struct Index {
    repo: String,
    releases: Vec<Release>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
struct Release {
    tag: String,
    name: String,
    published_at: String,
    prerelease: bool,
    url: String,
    targets: Vec<TargetEntry>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
struct TargetEntry {
    target: String,
    description: String,
    /// Whether this build has a settings block (Bluetooth builds do).
    settings: bool,
    /// Path of the mirrored `.uf2`, relative to this page.
    path: String,
}

/// The firmware being edited.
#[derive(Debug, Clone, PartialEq)]
struct Image {
    bytes: Vec<u8>,
    /// Shown to the user, e.g. "v0.2.0 / nrf52840-s140v6".
    label: String,
    /// Download name without extension.
    stem: String,
    flash_addr: u32,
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

async fn read_file(file: web_sys::File) -> Result<Vec<u8>, String> {
    let buf = JsFuture::from(file.array_buffer()).await.map_err(js_err)?;
    Ok(js_sys::Uint8Array::new(&buf).to_vec())
}

fn download(name: &str, bytes: &[u8]) -> Result<(), String> {
    let array = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
    let opts = web_sys::BlobPropertyBag::new();
    opts.set_type("application/octet-stream");
    let blob =
        web_sys::Blob::new_with_u8_array_sequence_and_options(&array, &opts).map_err(js_err)?;
    let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(js_err)?;
    let document = web_sys::window()
        .and_then(|w| w.document())
        .ok_or("no document")?;
    let a: web_sys::HtmlAnchorElement = document
        .create_element("a")
        .map_err(js_err)?
        .dyn_into()
        .map_err(|_| "not an anchor")?;
    a.set_href(&url);
    a.set_download(name);
    a.click();
    let _ = web_sys::Url::revoke_object_url(&url);
    Ok(())
}

fn format_mac(m: [u8; 6]) -> String {
    m.iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

fn kind_value(k: Option<u8>) -> &'static str {
    match k {
        Some(1) => "jbd",
        Some(2) => "jk",
        _ => "any",
    }
}

/// The form's fields.
#[derive(Clone, Copy)]
struct Fields {
    pins: [RwSignal<String>; 3],
    name: RwSignal<String>,
    kind: RwSignal<String>,
    mac: RwSignal<String>,
    /// Name of the device picked over Web Bluetooth (empty: none).
    picked: RwSignal<String>,
}

impl Fields {
    fn load(&self, c: &Config) {
        for (i, s) in self.pins.iter().enumerate() {
            s.set(c.pins.get(i).map(|p| p.to_string()).unwrap_or_default());
        }
        self.name.set(c.filter.name.to_string());
        self.kind.set(kind_value(c.filter.kind).into());
        self.mac
            .set(c.filter.mac.map(format_mac).unwrap_or_default());
    }

    fn pins(&self) -> Vec<String> {
        self.pins
            .iter()
            .map(|s| s.get().trim().to_string())
            .filter(|p| !p.is_empty())
            .collect()
    }

    fn mac(&self) -> Result<Option<[u8; 6]>, String> {
        let m = self.mac.get();
        if m.trim().is_empty() {
            return Ok(None);
        }
        bms_config::parse_mac(&m)
            .map(Some)
            .ok_or_else(|| "The address must look like A4:C1:37:12:34:56.".into())
    }

    fn config(&self) -> Result<Config, String> {
        let mut c = Config::default();
        for p in self.pins() {
            c.add_pin(&p).map_err(|e| format!("PIN {p:?}: {e}"))?;
        }
        c.set_name(self.name.get().trim())
            .map_err(|e: ConfigError| e.to_string())?;
        c.filter.kind = match self.kind.get().as_str() {
            "jbd" => Some(1),
            "jk" => Some(2),
            _ => None,
        };
        c.filter.mac = self.mac()?;
        Ok(c)
    }
}

#[component]
fn App() -> impl IntoView {
    let index = RwSignal::new(None::<Result<Index, String>>);
    spawn_local(async move {
        let r = fetch_bytes(INDEX_URL)
            .await
            .and_then(|b| serde_json::from_slice::<Index>(&b).map_err(|e| e.to_string()));
        index.set(Some(r));
    });

    let release = RwSignal::new(String::new());
    let target = RwSignal::new(String::new());
    let image = RwSignal::new(None::<Image>);
    let error = RwSignal::new(String::new());
    let notice = RwSignal::new(String::new());
    let fields = Fields {
        pins: [(); 3].map(|_| RwSignal::new(String::new())),
        name: RwSignal::new(String::new()),
        kind: RwSignal::new("any".to_string()),
        mac: RwSignal::new(String::new()),
        picked: RwSignal::new(String::new()),
    };

    // Default selection: newest release, first target with a settings block.
    Effect::new(move || {
        if let Some(Ok(idx)) = index.get()
            && release.get_untracked().is_empty()
            && let Some(r) = idx.releases.first()
        {
            release.set(r.tag.clone());
        }
    });
    let releases = move || match index.get() {
        Some(Ok(i)) => i.releases,
        _ => Vec::new(),
    };
    let current_release = move || releases().into_iter().find(|r| r.tag == release.get());
    let targets = move || {
        current_release()
            .map(|r| r.targets.into_iter().filter(|t| t.settings).collect())
            .unwrap_or_else(Vec::<TargetEntry>::new)
    };
    Effect::new(move || {
        let ts = targets();
        if !ts.iter().any(|t| t.target == target.get_untracked())
            && let Some(t) = ts.first()
        {
            target.set(t.target.clone());
        }
    });

    let use_image =
        move |bytes: Vec<u8>, label: String, stem: String| match bms_config::find_in_uf2(&bytes) {
            Ok((loc, config)) => {
                fields.load(&config);
                image.set(Some(Image {
                    bytes,
                    label,
                    stem,
                    flash_addr: loc.flash_addr,
                }));
                error.set(String::new());
            }
            Err(e) => {
                image.set(None);
                error.set(e.to_string());
            }
        };

    let load_release = move |_| {
        let Some(r) = current_release() else { return };
        let Some(t) = r.targets.iter().find(|t| t.target == target.get()).cloned() else {
            return;
        };
        notice.set(format!("Loading {} / {}…", r.tag, t.target));
        error.set(String::new());
        spawn_local(async move {
            match fetch_bytes(&t.path).await {
                Ok(bytes) => use_image(
                    bytes,
                    format!("{} / {}", r.tag, t.target),
                    format!("bms-hid-{}-{}", t.target, r.tag),
                ),
                Err(e) => error.set(e),
            }
            notice.set(String::new());
        });
    };

    let upload = move |ev: leptos::ev::Event| {
        let input: web_sys::HtmlInputElement = event_target(&ev);
        let Some(file) = input.files().and_then(|f| f.get(0)) else {
            return;
        };
        let name = file.name();
        spawn_local(async move {
            match read_file(file).await {
                Ok(bytes) => {
                    let stem = name.trim_end_matches(".uf2").to_string();
                    use_image(bytes, name, stem)
                }
                Err(e) => error.set(e),
            }
        });
    };

    let save = move |_| {
        let Some(img) = image.get() else { return };
        let result = fields.config().and_then(|c| {
            let mut bytes = img.bytes.clone();
            bms_config::patch_uf2(&mut bytes, &c).map_err(|e| e.to_string())?;
            download(&format!("{}-configured.uf2", img.stem), &bytes)
        });
        match result {
            Ok(()) => {
                error.set(String::new());
                notice.set(
                    "Downloaded. Double-tap reset on the board and copy the file onto its USB drive."
                        .into(),
                );
            }
            Err(e) => error.set(e),
        }
    };

    view! {
        <main>
            <h1>"bms-hid firmware setup"</h1>
            <p class="lead">
                "Put your BMS's Bluetooth PIN into a firmware file, and optionally tie it to your BMS. "
                "Everything happens in this browser tab: nothing is compiled or uploaded."
            </p>

            <section>
                <h2>"1. Firmware"</h2>
                {move || match index.get() {
                    None => view! { <p>"Loading the list of releases…"</p> }.into_any(),
                    Some(Err(e)) => view! {
                        <p class="error">"Couldn't load the release list: " {e}</p>
                    }.into_any(),
                    Some(Ok(i)) if i.releases.is_empty() => view! {
                        <p>"No releases yet. Upload a .uf2 built with " <code>"cargo xtask uf2"</code> " below."</p>
                    }.into_any(),
                    Some(Ok(i)) => {
                        let repo = i.repo.clone();
                        view! {
                            <div class="row">
                                <label>
                                    "Version "
                                    <select
                                        prop:value=move || release.get()
                                        on:change=move |ev| release.set(event_target_value(&ev))
                                    >
                                        {i.releases.iter().map(|r| {
                                            let label = format!(
                                                "{}{}{}",
                                                if r.name.is_empty() { &r.tag } else { &r.name },
                                                if r.prerelease { " (pre-release)" } else { "" },
                                                r.published_at.get(..10).map(|d| format!(", {d}")).unwrap_or_default(),
                                            );
                                            view! { <option value=r.tag.clone()>{label}</option> }
                                        }).collect_view()}
                                    </select>
                                </label>
                                <label>
                                    "Board "
                                    <select
                                        prop:value=move || target.get()
                                        on:change=move |ev| target.set(event_target_value(&ev))
                                    >
                                        {move || targets().into_iter().map(|t| {
                                            view! { <option value=t.target.clone() title=t.description.clone()>{t.target.clone()}</option> }
                                        }).collect_view()}
                                    </select>
                                </label>
                                <button on:click=load_release>"Load"</button>
                            </div>
                            <p class="hint">
                                {move || targets().into_iter().find(|t| t.target == target.get()).map(|t| format!("{}.", t.description))}
                                " Check INFO_UF2.TXT on the board's USB drive for the SoftDevice version. "
                                {move || current_release().map(|r| view! { <a href=r.url target="_blank">"Release notes"</a> })}
                                " · "
                                <a href=format!("https://github.com/{repo}") target="_blank">"Source"</a>
                            </p>
                        }.into_any()
                    }
                }}
                <p>
                    "Or use your own file: "
                    <input type="file" accept=".uf2" on:change=upload />
                </p>
                {move || image.get().map(|i| view! {
                    <p class="ok">
                        "Loaded " {i.label} " (settings at 0x" {format!("{:X}", i.flash_addr)} ")."
                    </p>
                })}
            </section>

            <Show when=move || image.get().is_some()>
                <section>
                    <h2>"2. PINs"</h2>
                    <p class="hint">
                        "Up to 3 PINs to try if the BMS is password protected, in this order. "
                        "JBD PINs have 6 characters; the factory PINs 123456, 123123 and 000000 are always tried after yours. "
                        "JK BMSes need no PIN to read data."
                    </p>
                    <div class="row">
                        {fields.pins.iter().enumerate().map(|(i, s)| {
                            let s = *s;
                            view! {
                                <input
                                    class="pin"
                                    placeholder=format!("PIN {}", i + 1)
                                    maxlength="16"
                                    autocomplete="off"
                                    prop:value=move || s.get()
                                    on:input=move |ev| s.set(event_target_value(&ev))
                                />
                            }
                        }).collect_view()}
                    </div>
                </section>

                <section>
                    <h2>"3. Your BMS (optional)"</h2>
                    <p class="hint">
                        "Leave empty to pair with the nearest JBD or JK BMS on first start. "
                        "Fill in to pair only with yours."
                    </p>
                    <ble::Picker fields=fields />
                    <div class="grid">
                        <label>"Type"
                            <select
                                prop:value=move || fields.kind.get()
                                on:change=move |ev| fields.kind.set(event_target_value(&ev))
                            >
                                <option value="any">"Any"</option>
                                <option value="jbd">"JBD / Xiaoxiang"</option>
                                <option value="jk">"JK"</option>
                            </select>
                        </label>
                        <label>"Bluetooth name"
                            <input
                                maxlength="32"
                                placeholder="any"
                                prop:value=move || fields.name.get()
                                on:input=move |ev| fields.name.set(event_target_value(&ev))
                            />
                        </label>
                        <label>"Bluetooth address"
                            <input
                                placeholder="any, e.g. A4:C1:37:12:34:56"
                                prop:value=move || fields.mac.get()
                                on:input=move |ev| fields.mac.set(event_target_value(&ev))
                            />
                        </label>
                    </div>
                    <p class="hint">
                        "Browsers don't reveal Bluetooth addresses. The Xiaoxiang and JK apps show it in the device list."
                    </p>
                    <ble::PinTest fields=fields />
                </section>

                <section>
                    <h2>"4. Download"</h2>
                    <button class="primary" on:click=save>"Download configured .uf2"</button>
                </section>
            </Show>

            {move || (!notice.get().is_empty()).then(|| view! { <p class="notice">{notice.get()}</p> })}
            {move || (!error.get().is_empty()).then(|| view! { <p class="error">{error.get()}</p> })}
        </main>
    }
}
