//! A button that copies a text.

use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::prelude::*;

use crate::view::icon;

#[wasm_bindgen(module = "/src/platform.js")]
extern "C" {
    #[wasm_bindgen(js_name = copyText)]
    async fn copy_text(text: &str) -> JsValue;
}

/// How long the button says how it went.
const SAID_MS: u32 = 2000;

#[component]
pub(crate) fn Copy(#[prop(into)] text: Signal<String>) -> impl IntoView {
    let said = RwSignal::new(None::<bool>);
    let copy = move |_| {
        spawn_local(async move {
            let ok = copy_text(&text.get_untracked()).await.as_bool();
            said.set(Some(ok == Some(true)));
            TimeoutFuture::new(SAID_MS).await;
            // The panel may be closed by now.
            let _ = said.try_set(None);
        });
    };
    view! {
        <button type="button" class="btn quiet copy" on:click=copy>
            {move || if said.get() == Some(true) { icon("check") } else { icon("copy") }}
            <span role="status">{move || match said.get() {
                None => "Copy",
                Some(true) => "Copied",
                Some(false) => "Select it and copy it by hand",
            }}</span>
        </button>
    }
}
