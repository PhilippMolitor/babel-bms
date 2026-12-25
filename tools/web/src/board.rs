//! The link to the board (`src/platform.js`): USB serial or WebSocket.

use std::cell::RefCell;

use bms_console::Command;
use leptos::task::spawn_local;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

#[wasm_bindgen(module = "/src/platform.js")]
extern "C" {
    #[wasm_bindgen(js_name = serialAvailable)]
    pub(crate) fn serial_available() -> bool;

    /// The link to the board (USB serial or WebSocket), one text line per message.
    pub(crate) type Board;
    #[wasm_bindgen(js_name = makeLink)]
    pub(crate) fn make_link(
        onboard: bool,
        on_line: &Closure<dyn FnMut(String)>,
        on_close: &Closure<dyn FnMut()>,
        app_filters: &str,
        download_filters: &str,
        shared_filters: &str,
    ) -> Board;
    #[wasm_bindgen(method, catch)]
    pub(crate) async fn open(this: &Board, reuse: bool) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(method, catch)]
    pub(crate) async fn send(this: &Board, line: &str) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(method)]
    pub(crate) async fn close(this: &Board);

    /// The board's `/api/info` (JSON) when it serves this page, else null.
    #[wasm_bindgen(js_name = onboardInfo)]
    pub(crate) async fn onboard_info() -> JsValue;

    /// The bytes of a file picked on the page.
    #[wasm_bindgen(js_name = readFile, catch)]
    pub(crate) async fn read_file(file: &web_sys::File) -> Result<JsValue, JsValue>;
    /// Hands the browser a text to download as a file.
    #[wasm_bindgen(js_name = saveFile)]
    pub(crate) fn save_file(name: &str, text: &str);

    #[wasm_bindgen(js_name = pickRomPort, catch)]
    pub(crate) async fn pick_rom_port(filters: &str) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = flashImage, catch)]
    pub(crate) async fn flash_image(
        port: &JsValue,
        bytes: &js_sys::Uint8Array,
        offset: u32,
        on_progress: &Closure<dyn FnMut(f64, f64)>,
        on_log: &Closure<dyn FnMut(String)>,
    ) -> Result<JsValue, JsValue>;
}

/// Whether the page runs on the demo's board (`demo`), which only the public
/// site's build has.
pub(crate) fn is_demo() -> bool {
    #[cfg(feature = "site")]
    return crate::demo::on();
    #[cfg(not(feature = "site"))]
    false
}

thread_local! {
    pub(crate) static BOARD: RefCell<Option<Board>> = const { RefCell::new(None) };
}

pub(crate) fn js_err(e: JsValue) -> String {
    e.as_string()
        .or_else(|| {
            e.dyn_ref::<js_sys::Error>()
                .map(|e| String::from(e.message()))
        })
        .unwrap_or_else(|| format!("{e:?}"))
}

/// Fetches `url`, always asking the server whether it changed: the firmware
/// list and images keep their names from release to release, and GitHub
/// Pages lets a browser reuse them for 10 minutes, so a page loaded after a
/// release could otherwise offer the previous one (or install its image).
pub(crate) async fn fetch_bytes(url: &str) -> Result<Vec<u8>, String> {
    let window = web_sys::window().ok_or("no window")?;
    let init = web_sys::RequestInit::new();
    init.set_cache(web_sys::RequestCache::NoCache);
    let resp: web_sys::Response = JsFuture::from(window.fetch_with_str_and_init(url, &init))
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

pub(crate) fn send(cmd: Command) {
    let line = cmd.to_line();
    #[cfg(feature = "site")]
    if is_demo() {
        return crate::demo::send(line.to_string());
    }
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
