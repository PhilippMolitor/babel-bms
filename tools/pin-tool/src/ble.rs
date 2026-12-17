//! "Pick my BMS" and "Test PINs" over Web Bluetooth.

use std::cell::RefCell;

use bms_jbd::auth::{self, Outcome, PIN_LEN, Step, Unlock};
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::prelude::*;

use crate::{Fields, js_err};

#[wasm_bindgen(module = "/src/bluetooth.js")]
extern "C" {
    #[wasm_bindgen(js_name = bluetoothAvailable)]
    fn bluetooth_available() -> bool;

    #[wasm_bindgen(js_name = pickBms, catch)]
    async fn pick_bms() -> Result<JsValue, JsValue>;

    type JbdLink;

    #[wasm_bindgen(constructor)]
    fn new() -> JbdLink;

    #[wasm_bindgen(method, catch)]
    async fn open(this: &JbdLink, device: &JsValue) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(method, catch)]
    async fn send(this: &JbdLink, bytes: &js_sys::Uint8Array) -> Result<JsValue, JsValue>;

    /// The next notification, or `null` after the timeout.
    #[wasm_bindgen(method)]
    async fn next(this: &JbdLink, timeout_ms: u32) -> JsValue;

    #[wasm_bindgen(method)]
    fn close(this: &JbdLink);
}

thread_local! {
    /// The `BluetoothDevice` picked in the chooser.
    static DEVICE: RefCell<Option<JsValue>> = const { RefCell::new(None) };
}

fn get(v: &JsValue, key: &str) -> JsValue {
    js_sys::Reflect::get(v, &JsValue::from_str(key)).unwrap_or(JsValue::UNDEFINED)
}

#[component]
pub fn Picker(fields: Fields) -> impl IntoView {
    let error = RwSignal::new(String::new());
    let pick = move |_| {
        error.set(String::new());
        spawn_local(async move {
            match pick_bms().await {
                Ok(v) => {
                    let name = get(&v, "name").as_string().unwrap_or_default();
                    let kind = get(&v, "kind").as_f64().unwrap_or(0.0) as u8;
                    DEVICE.with(|d| *d.borrow_mut() = Some(get(&v, "device")));
                    fields.name.set(name.clone());
                    fields.kind.set(
                        match kind {
                            1 => "jbd",
                            2 => "jk",
                            _ => "any",
                        }
                        .into(),
                    );
                    fields.picked.set(if name.is_empty() {
                        "(no name)".into()
                    } else {
                        name
                    });
                    if kind == 0 {
                        error.set("This device has neither the JBD nor the JK service.".into());
                    }
                }
                // Closing the chooser is not an error worth showing.
                Err(e) if js_err(e.clone()).contains("cancelled") => {}
                Err(e) => error.set(js_err(e)),
            }
        });
    };
    view! {
        {if bluetooth_available() {
            view! {
                <p>
                    <button on:click=pick>"Pick my BMS…"</button>
                    {move || (!fields.picked.get().is_empty()).then(|| view! {
                        <span class="ok">" Picked " {fields.picked.get()} "."</span>
                    })}
                </p>
            }.into_any()
        } else {
            view! {
                <p class="hint">
                    "Open this page in Chrome or Edge to pick your BMS over Bluetooth, or type its name below."
                </p>
            }.into_any()
        }}
        {move || (!error.get().is_empty()).then(|| view! { <p class="error">{error.get()}</p> })}
    }
}

/// Runs one unlock attempt; `None` if the BMS stopped answering.
async fn attempt(
    link: &JbdLink,
    mac: [u8; 6],
    pin: [u8; PIN_LEN],
) -> Result<Option<Outcome>, String> {
    let (mut unlock, first) = Unlock::start(mac, pin);
    link.send(&js_sys::Uint8Array::from(first.as_slice()))
        .await
        .map_err(js_err)?;
    loop {
        let v = link.next(3000).await;
        if v.is_null() || v.is_undefined() {
            return Ok(None);
        }
        let bytes = js_sys::Uint8Array::new(&v).to_vec();
        let Some(reply) = auth::parse(&bytes) else {
            continue;
        };
        match unlock.on_reply(reply) {
            Step::Send(f) => {
                link.send(&js_sys::Uint8Array::from(f.as_slice()))
                    .await
                    .map_err(js_err)?;
            }
            Step::Done(o) => return Ok(Some(o)),
            Step::Ignore => {}
        }
    }
}

async fn test_pins(
    device: JsValue,
    mac: [u8; 6],
    pins: Vec<String>,
) -> Result<Vec<String>, String> {
    let link = JbdLink::new();
    link.open(&device).await.map_err(js_err)?;
    let mut lines = Vec::new();
    for pin in pins {
        let Ok(bytes) = <[u8; PIN_LEN]>::try_from(pin.as_bytes()) else {
            lines.push(format!("{pin}: skipped, JBD PINs have 6 characters"));
            continue;
        };
        match attempt(&link, mac, bytes).await {
            Err(e) => {
                link.close();
                return Err(e);
            }
            Ok(None) => {
                lines.push(format!(
                    "{pin}: no answer. Older JBD modules have no password; check the address otherwise."
                ));
                break;
            }
            Ok(Some(Outcome::NoPassword)) => {
                lines.push("This BMS has no password: no PIN needed.".into());
                break;
            }
            Ok(Some(Outcome::Unlocked)) => {
                lines.push(format!("{pin}: works ✔"));
                break;
            }
            Ok(Some(Outcome::WrongPin)) => lines.push(format!("{pin}: rejected")),
            Ok(Some(Outcome::Failed)) => lines.push(format!("{pin}: unexpected answer")),
        }
    }
    link.close();
    Ok(lines)
}

#[component]
pub fn PinTest(fields: Fields) -> impl IntoView {
    let result = RwSignal::new(Vec::<String>::new());
    let busy = RwSignal::new(false);
    let ready = move || fields.picked.get() != "" && fields.kind.get() == "jbd";
    let run = move |_| {
        let Some(device) = DEVICE.with(|d| d.borrow().clone()) else {
            return;
        };
        let mac = match fields.mac() {
            Ok(Some(m)) => m,
            Ok(None) => {
                result.set(vec![
                    "Enter the Bluetooth address first: JBD encrypts the PIN with it.".into(),
                ]);
                return;
            }
            Err(e) => {
                result.set(vec![e]);
                return;
            }
        };
        let mut pins = fields.pins();
        if pins.is_empty() {
            pins = auth::DEFAULT_PINS.iter().map(|p| p.to_string()).collect();
        }
        busy.set(true);
        result.set(vec!["Connecting…".into()]);
        spawn_local(async move {
            match test_pins(device, mac, pins).await {
                Ok(lines) => result.set(lines),
                Err(e) => result.set(vec![format!("Failed: {e}")]),
            }
            busy.set(false);
        });
    };
    view! {
        <Show when=ready>
            <p>
                <button on:click=run disabled=move || busy.get()>"Test PINs on my BMS"</button>
                <span class="hint">" Needs the Bluetooth address. Close the Xiaoxiang app first: a BMS takes one connection at a time."</span>
            </p>
            <ul>
                {move || result.get().into_iter().map(|l| view! { <li>{l}</li> }).collect_view()}
            </ul>
        </Show>
    }
}
