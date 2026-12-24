//! The on-board web UI's HTTP server (picoserve), on the WiFi hotspot and
//! the home network, one at a time ([`choose_network`]).
//!
//! Only requests from the board's own page are answered
//! (`onboard_web::origin`), so other websites open in a browser on the same
//! network can't reach it. On the home network the page can ask for a
//! password (`onboard_web::login`): every request without a login then gets
//! the login page. The hotspot has the password of its WiFi instead.
//!
//! | Path | What |
//! |---|---|
//! | `GET /ws` | WebSocket: the setup console (`bms-console` lines, one per text message) |
//! | `GET /api/info` | JSON: `{"onboard":true,"version":..,"slot":..,"web":..}`; the app's sign that it runs on the board |
//! | `POST /api/update` | body: the merged firmware image; written to the other app slot and `web` |
//! | `POST /login` | body: the password; sets the login cookie |
//! | `GET /*` | the web app's files from the `web` partition (`onboard_web::bundle`) |
//!
//! Unknown paths redirect to the start page. Without a valid bundle in flash the
//! start page is a small built-in update page (`fallback.html`), so a board
//! with a damaged or missing web app can still be updated over WiFi.

use core::cell::RefCell;
use core::sync::atomic::{AtomicU8, Ordering};

use crate::log::{info, warn};
use embassy_executor::Spawner;
use embassy_futures::select::{Either, select};
use embassy_net::Stack;
use embassy_net::tcp::TcpSocket;
use embassy_sync::blocking_mutex::Mutex as BlockingMutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_sync::signal::Signal;
use embassy_sync::watch::Watch;
use embassy_time::{Duration, Instant, Timer};
use onboard_web::SECTOR;
use onboard_web::bundle::{self, ENTRY_LEN, Entry, HEADER_LEN, Header};
use onboard_web::login::{self, Logins, Outcome};
use onboard_web::origin::Own;
use onboard_web::update::{Action, Updater};
use picoserve::io::{Read, Write};
use picoserve::request::{Path, Request, RequestParts};
use picoserve::response::ws::{Message, SocketRx, SocketTx, WebSocketCallback};
use picoserve::response::{
    Content, IntoResponse, Response, ResponseWriter, StatusCode, WebSocketUpgrade,
};
use picoserve::routing::{
    Layer, Next, PathRouterService, RequestHandlerService, get, post_service,
};
use picoserve::{AppRouter, AppWithStateBuilder, ResponseSent};
use static_cell::StaticCell;

use crate::console::{Session, Sink, VERSION};
use crate::storage::STORAGE;
use crate::wifi::{self, URL};

/// Web server tasks: browsers open a few connections at once.
pub const TASKS: usize = 4;
/// Longest console line the WebSocket takes (`bms_console::MAX_LINE`).
const WS_BUFFER: usize = bms_console::MAX_LINE;
/// The built-in page for a board without a (valid) web app in flash.
const FALLBACK_HTML: &str = include_str!("fallback.html");

/// Asks for the password on the home network.
const LOGIN_HTML: &str = include_str!("login.html");

const UNKNOWN: u8 = 0;
const VALID: u8 = 1;
const INVALID: u8 = 2;
/// Whether the `web` partition holds a bundle whose CRC matches.
static BUNDLE: AtomicU8 = AtomicU8::new(UNKNOWN);

static LOGINS: BlockingMutex<CriticalSectionRawMutex, RefCell<Logins>> =
    BlockingMutex::new(RefCell::new(Logins::new()));

/// Ends every login, after the password changed. A console that is open
/// stays open: it may be the one that changed it.
pub fn log_everyone_out() {
    LOGINS.lock(|l| l.borrow_mut().forget());
}

/// One update at a time; its sector buffer lives here, not on a task stack.
static UPDATE_BUF: Mutex<CriticalSectionRawMutex, [u8; SECTOR]> = Mutex::new([0; SECTOR]);
/// Raised after a successful update: restart into the new firmware.
static RESTART: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// The network the page is served on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Network {
    None,
    Hotspot,
    Home,
}

static NETWORK: Watch<CriticalSectionRawMutex, Network, TASKS> = Watch::new_with(Network::None);

/// Picks the network the page is served on, after something about them
/// changed. The two take turns because buffers for a second set of server
/// tasks (34 KB) don't fit the RAM: the hotspot goes first while a device is
/// on it, else the home network. Open connections stay.
pub fn choose_network() {
    let home = crate::net::serves_page();
    let next = if wifi::on() && (wifi::devices() > 0 || !home) {
        Network::Hotspot
    } else if home {
        Network::Home
    } else {
        Network::None
    };
    NETWORK
        .sender()
        .send_if_modified(|n| n.replace(next) != Some(next));
}

/// Starts the server tasks. `hotspot` is `None` on a start without it.
pub fn start(spawner: &Spawner, home: Stack<'static>, hotspot: Option<Stack<'static>>) {
    static APP: StaticCell<AppRouter<App>> = StaticCell::new();
    let app = APP.init(App.build_app());
    for _ in 0..TASKS {
        spawner.spawn(web_task(home, hotspot, app).unwrap_or_else(crate::spawn_failed));
    }
    spawner.spawn(restart_task().unwrap_or_else(crate::spawn_failed));
}

static CONFIG: picoserve::Config = picoserve::Config::new(picoserve::Timeouts {
    start_read_request: Duration::from_secs(5),
    persistent_start_read_request: Duration::from_secs(1),
    // A firmware upload pauses while a sector is erased and written.
    read_request: Duration::from_secs(10),
    write: Duration::from_secs(5),
})
.keep_connection_alive();

#[embassy_executor::task(pool_size = TASKS)]
async fn web_task(
    home: Stack<'static>,
    hotspot: Option<Stack<'static>>,
    app: &'static AppRouter<App>,
) -> ! {
    let Some(mut network) = NETWORK.receiver() else {
        defmt::panic!("more web tasks than TASKS");
    };
    let mut rx = [0u8; 1536];
    let mut tx = [0u8; 1536];
    let mut http = [0u8; 2048];
    loop {
        let on = network.get().await;
        let stack = match on {
            Network::Home => Some(home),
            Network::Hotspot => hotspot,
            Network::None => None,
        };
        let Some(stack) = stack else {
            network.changed().await;
            continue;
        };
        let mut socket = TcpSocket::new(stack, &mut rx, &mut tx);
        match select(socket.accept(80), network.changed()).await {
            Either::First(Ok(())) => {}
            Either::First(Err(e)) => {
                warn!("web: accept: {:?}", e);
                Timer::after_millis(100).await;
                continue;
            }
            Either::Second(_) => continue,
        }
        // A phone that left without a word frees its task after a while.
        socket.set_keep_alive(Some(Duration::from_secs(30)));
        socket.set_timeout(Some(Duration::from_secs(45)));
        let app = app.shared().with_state(on);
        let server = picoserve::Server::new(&app, &CONFIG, &mut http);
        if let Err(e) = server.serve(socket).await {
            defmt::debug!("web: connection: {}", defmt::Debug2Format(&e));
        }
    }
}

#[embassy_executor::task]
async fn restart_task() {
    RESTART.wait().await;
    info!("update installed, restarting");
    // The browser may wait for the board on its hotspot: come back with it
    // on. The home network needs nothing, the board joins it by itself.
    if wifi::on()
        && let Some(s) = STORAGE.lock().await.as_mut()
    {
        s.arm_hotspot();
    }
    // Let the response reach the browser.
    Timer::after_millis(1000).await;
    esp_hal::system::software_reset()
}

struct App;

impl AppWithStateBuilder for App {
    /// The network a request came from.
    type State = Network;
    type PathRouter = impl picoserve::routing::PathRouter<Network>;

    fn build_app(self) -> picoserve::Router<Self::PathRouter, Network> {
        picoserve::Router::from_service(Assets)
            .route(
                "/ws",
                get(async |upgrade: WebSocketUpgrade| upgrade.on_upgrade(Console)),
            )
            .route("/api/info", get(info_json))
            .route("/api/update", post_service(Update))
            .route("/login", post_service(Login))
            .layer(OwnPage)
    }
}

/// Answers only requests from the board's own page (`onboard_web::origin`),
/// and on the home network from those who gave its password.
struct OwnPage;

impl<P> Layer<Network, P> for OwnPage {
    type NextState = Network;
    type NextPathParameters = P;

    async fn call_layer<
        'a,
        R: Read + 'a,
        N: Next<'a, R, Network, P>,
        W: ResponseWriter<Error = R::Error>,
    >(
        &self,
        next: N,
        state: &Network,
        path_parameters: P,
        request: RequestParts<'_>,
        response_writer: W,
    ) -> Result<ResponseSent, W::Error> {
        let host = crate::net::host();
        let own = Own {
            host: &host,
            ips: [
                wifi::on().then_some(wifi::ADDRESS.octets()),
                crate::net::address(),
            ],
        };
        let header = |name| {
            request
                .headers()
                .get(name)
                .map(|v| v.as_str().unwrap_or(""))
        };
        if !header("Host").is_some_and(|h| own.is_host(h)) {
            let conn = next.into_connection().await?;
            // On the hotspot every name leads here (its DNS): the redirect
            // is what phones need to show the page as a captive portal.
            return if wifi::on() {
                Response::new(StatusCode::FOUND, "")
                    .with_header("Location", URL)
                    .write_to(conn, response_writer)
                    .await
            } else {
                (StatusCode::FORBIDDEN, "not a name of this board\n")
                    .write_to(conn, response_writer)
                    .await
            };
        }
        // Browsers send `Origin` with every WebSocket and POST; a tool that
        // sends none isn't a website.
        if header("Origin").is_some_and(|o| !own.is_origin(o)) {
            let conn = next.into_connection().await?;
            return (StatusCode::FORBIDDEN, "not from this board's page\n")
                .write_to(conn, response_writer)
                .await;
        }
        let logs_in = request.method() == "POST" && request.path().encoded() == "/login";
        if *state == Network::Home
            && !logs_in
            && !crate::net::page_pass().is_empty()
            && !header("Cookie").is_some_and(|c| LOGINS.lock(|l| l.borrow().knows(c)))
        {
            let conn = next.into_connection().await?;
            return Response::new(StatusCode::UNAUTHORIZED, Html(LOGIN_HTML))
                .with_header("Cache-Control", "no-store")
                .write_to(conn, response_writer)
                .await;
        }
        next.run(state, path_parameters, response_writer).await
    }
}

async fn info_json() -> impl IntoResponse {
    let slot = match STORAGE.lock().await.as_mut() {
        Some(s) => s.running_slot().unwrap_or("?"),
        None => "?",
    };
    let web = bundle_valid().await;
    let mut body: heapless::String<128> = heapless::String::new();
    let _ = core::fmt::write(
        &mut body,
        format_args!(
            "{{\"onboard\":true,\"version\":\"{VERSION}\",\"slot\":\"{slot}\",\"web\":{web}}}"
        ),
    );
    Response::new(StatusCode::OK, Json(body)).with_header("Cache-Control", "no-store")
}

/// A JSON body (`Content-Type: application/json`).
struct Json(heapless::String<128>);

impl Content for Json {
    fn content_type(&self) -> &'static str {
        "application/json"
    }

    fn content_length(&self) -> usize {
        self.0.len()
    }

    async fn write_content<W: Write>(self, mut writer: W) -> Result<(), W::Error> {
        writer.write_all(self.0.as_bytes()).await
    }
}

/// An HTML page built into the firmware.
struct Html(&'static str);

impl Content for Html {
    fn content_type(&self) -> &'static str {
        "text/html; charset=utf-8"
    }

    fn content_length(&self) -> usize {
        self.0.len()
    }

    async fn write_content<W: Write>(self, mut writer: W) -> Result<(), W::Error> {
        writer.write_all(self.0.as_bytes()).await
    }
}

// --- the console over a WebSocket ------------------------------------------

struct Console;

impl WebSocketCallback for Console {
    async fn run<R: Read, W: Write<Error = R::Error>>(
        self,
        mut rx: SocketRx<R>,
        mut tx: SocketTx<W>,
    ) -> Result<(), W::Error> {
        info!("web: console opened");
        let mut session = Session::open(Sink::Wifi);
        let mut buf = [0u8; WS_BUFFER];
        let reason = loop {
            let msg = match rx.next_message(&mut buf, session.next_line()).await? {
                Either1::Second(Some(line)) => {
                    tx.send_text(line.trim_end()).await?;
                    continue;
                }
                // A newer browser took over.
                Either1::Second(None) => break Some((1000, "another browser connected")),
                Either1::First(m) => m,
            };
            match msg {
                Ok(Message::Text(text)) => {
                    for line in text.lines() {
                        if !line.trim().is_empty() {
                            session.handle(line);
                        }
                    }
                }
                Ok(Message::Ping(data)) => tx.send_pong(data).await?,
                Ok(Message::Close(_)) => break None,
                Ok(Message::Binary(_) | Message::Pong(_)) => {}
                Err(e) => {
                    session.reject("line too long or not text");
                    break Some((e.code(), "bad message"));
                }
            }
        };
        info!("web: console closed");
        tx.close(reason).await
    }
}

use picoserve::futures::Either as Either1;

// --- the web app's files -----------------------------------------------------

/// Checks the bundle once (CRC over all of it) and remembers the answer.
async fn bundle_valid() -> bool {
    match BUNDLE.load(Ordering::Relaxed) {
        VALID => return true,
        INVALID => return false,
        _ => {}
    }
    let valid = check_bundle().await;
    BUNDLE.store(if valid { VALID } else { INVALID }, Ordering::Relaxed);
    if !valid {
        warn!("web: no valid web app in flash, serving the built-in update page");
    }
    valid
}

async fn check_bundle() -> bool {
    let Some(header) = read_header().await else {
        return false;
    };
    let mut checker = header.checker();
    let mut buf = [0u8; 1024];
    let mut at = HEADER_LEN as u32;
    while checker.remaining() > 0 {
        let n = (checker.remaining() as usize).min(buf.len());
        let Some(chunk) = buf.get_mut(..n) else {
            return false;
        };
        if read_web(at, chunk).await.is_err() {
            return false;
        }
        checker.update(chunk);
        at = at.saturating_add(n as u32);
    }
    checker.ok()
}

async fn read_web(offset: u32, buf: &mut [u8]) -> Result<(), ()> {
    match STORAGE.lock().await.as_mut() {
        Some(s) => s.read_web(offset, buf).map_err(|_| ()),
        None => Err(()),
    }
}

async fn read_header() -> Option<Header> {
    let mut h = [0u8; HEADER_LEN];
    read_web(0, &mut h).await.ok()?;
    Header::parse(&h)
}

async fn find(path: &str) -> Option<Entry> {
    let header = read_header().await?;
    for i in 0..header.count {
        let mut e = [0u8; ENTRY_LEN];
        read_web(header.entry_offset(i)?, &mut e).await.ok()?;
        if let Some(entry) = Entry::parse(&e, header.len)
            && entry.serves(path)
        {
            return Some(entry);
        }
    }
    None
}

/// A file in the `web` partition, streamed from flash.
struct FlashFile(Entry);

impl Content for FlashFile {
    fn content_type(&self) -> &'static str {
        bundle::mime(self.0.path())
    }

    fn content_length(&self) -> usize {
        self.0.len as usize
    }

    async fn write_content<W: Write>(self, mut writer: W) -> Result<(), W::Error> {
        let mut buf = [0u8; 1024];
        let mut at = self.0.offset;
        let end = self.0.offset.saturating_add(self.0.len);
        while at < end {
            let n = ((end - at) as usize).min(buf.len());
            let Some(chunk) = buf.get_mut(..n) else { break };
            // The length is promised in the headers: on a read error send
            // filler rather than hang the browser; the page then fails to load.
            if read_web(at, chunk).await.is_err() {
                chunk.fill(0);
            }
            writer.write_all(chunk).await?;
            at = at.saturating_add(n as u32);
        }
        Ok(())
    }
}

/// Serves the bundle's files; everything else goes to the start page.
struct Assets;

impl PathRouterService<Network> for Assets {
    async fn call_path_router_service<R: Read, W: ResponseWriter<Error = R::Error>>(
        &self,
        _state: &Network,
        _params: (),
        path: Path<'_>,
        request: Request<'_, R>,
        response_writer: W,
    ) -> Result<ResponseSent, W::Error> {
        let path = path.encoded();
        let conn = request.body_connection.finalize().await?;
        let entry = if bundle_valid().await {
            find(path).await
        } else {
            None
        };
        match entry {
            Some(e) if e.gzip() => {
                Response::new(StatusCode::OK, FlashFile(e))
                    .with_header("Content-Encoding", "gzip")
                    .with_header("Cache-Control", "no-cache")
                    .write_to(conn, response_writer)
                    .await
            }
            Some(e) => {
                Response::new(StatusCode::OK, FlashFile(e))
                    .with_header("Cache-Control", "no-cache")
                    .write_to(conn, response_writer)
                    .await
            }
            None if path == "/" || path == "/index.html" => {
                Response::new(StatusCode::OK, Html(FALLBACK_HTML))
                    .with_header("Cache-Control", "no-store")
                    .write_to(conn, response_writer)
                    .await
            }
            // Anything else: the start page.
            None => {
                Response::new(StatusCode::FOUND, "")
                    .with_header("Location", "/")
                    .write_to(conn, response_writer)
                    .await
            }
        }
    }
}

/// Takes the password for the home network in the request body.
struct Login;

impl RequestHandlerService<Network> for Login {
    async fn call_request_handler_service<R: Read, W: ResponseWriter<Error = R::Error>>(
        &self,
        _state: &Network,
        _params: (),
        mut request: Request<'_, R>,
        response_writer: W,
    ) -> Result<ResponseSent, W::Error> {
        // One byte more than a password has: a longer one is a wrong one.
        let mut typed = [0u8; login::MAX_PASS + 1];
        let mut len = 0;
        {
            let mut body = request.body_connection.body().reader();
            while let Some(rest) = typed.get_mut(len..).filter(|r| !r.is_empty()) {
                match body.read(rest).await? {
                    0 => break,
                    n => len += n,
                }
            }
        }
        let conn = request.body_connection.finalize().await?;
        let outcome = LOGINS.lock(|l| {
            l.borrow_mut().log_in(
                typed.get(..len).unwrap_or_default(),
                &crate::net::page_pass(),
                Instant::now().as_millis(),
                || {
                    let mut token = [0; 16];
                    // The radio is on, which makes these numbers truly random.
                    esp_hal::rng::Rng::new().read(&mut token);
                    token
                },
            )
        });
        match outcome {
            Outcome::LoggedIn(cookie) => {
                Response::new(StatusCode::OK, "welcome\n")
                    .with_header("Set-Cookie", cookie.as_str())
                    .write_to(conn, response_writer)
                    .await
            }
            Outcome::Wrong => {
                warn!("web: wrong password for the setup page");
                (StatusCode::FORBIDDEN, "Wrong password.")
                    .write_to(conn, response_writer)
                    .await
            }
            Outcome::Wait => {
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    "Wait a second, then try again.",
                )
                    .write_to(conn, response_writer)
                    .await
            }
        }
    }
}

// --- firmware updates ----------------------------------------------------------

/// Takes the merged firmware image in the request body.
struct Update;

impl RequestHandlerService<Network> for Update {
    async fn call_request_handler_service<R: Read, W: ResponseWriter<Error = R::Error>>(
        &self,
        _state: &Network,
        _params: (),
        mut request: Request<'_, R>,
        response_writer: W,
    ) -> Result<ResponseSent, W::Error> {
        let Ok(mut buf) = UPDATE_BUF.try_lock() else {
            let conn = request.body_connection.finalize().await?;
            return (StatusCode::CONFLICT, "another update is running\n")
                .write_to(conn, response_writer)
                .await;
        };
        info!(
            "web: update, {} bytes",
            request.body_connection.content_length()
        );
        crate::led::set_updating(true);
        let result = {
            let mut reader = request.body_connection.body().reader();
            install(&mut reader, &mut buf).await?
        };
        crate::led::set_updating(false);
        let conn = request.body_connection.finalize().await?;
        match result {
            Ok(()) => {
                RESTART.signal(());
                (StatusCode::OK, "installed, restarting\n")
                    .write_to(conn, response_writer)
                    .await
            }
            Err(msg) => {
                warn!("web: update refused: {}", msg);
                (StatusCode::BAD_REQUEST, msg)
                    .write_to(conn, response_writer)
                    .await
            }
        }
    }
}

/// Reads the image sector by sector and writes what [`Updater`] asks for.
/// The outer error is the connection's; the inner one goes to the browser.
async fn install<R: Read>(
    reader: &mut R,
    buf: &mut [u8; SECTOR],
) -> Result<Result<(), &'static str>, R::Error> {
    let Some(layout) = STORAGE
        .lock()
        .await
        .as_mut()
        .and_then(|s| s.update_layout())
    else {
        return Ok(Err("this board's flash has no room for updates over WiFi"));
    };
    let mut updater = Updater::new(layout);
    let mut offset: u32 = 0;
    let mut wrote_web = false;
    loop {
        // Fill one sector (the last one padded with erased bytes).
        let mut filled = 0;
        while filled < SECTOR {
            let Some(rest) = buf.get_mut(filled..) else {
                break;
            };
            let n = reader.read(rest).await?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        if filled == 0 {
            break;
        }
        if let Some(rest) = buf.get_mut(filled..) {
            rest.fill(0xFF);
        }
        let action = match updater.sector(offset, buf) {
            Ok(a) => a,
            Err(e) => return Ok(Err(e.as_str())),
        };
        let written = match action {
            Action::Skip => Ok(()),
            Action::App(at) => match STORAGE.lock().await.as_mut() {
                Some(s) => s.write_next_app_sector(at, &buf[..]),
                None => Err(crate::storage::FlashError),
            },
            Action::Web(at) => {
                if !wrote_web {
                    wrote_web = true;
                    // The page may change under the server: check it again.
                    BUNDLE.store(UNKNOWN, Ordering::Relaxed);
                }
                match STORAGE.lock().await.as_mut() {
                    Some(s) => s.write_web_sector(at, &buf[..]),
                    None => Err(crate::storage::FlashError),
                }
            }
        };
        if written.is_err() {
            return Ok(Err("writing the flash failed"));
        }
        if filled < SECTOR {
            break;
        }
        offset = offset.saturating_add(SECTOR as u32);
    }
    BUNDLE.store(UNKNOWN, Ordering::Relaxed);
    let summary = match updater.finish() {
        Ok(s) => s,
        Err(e) => return Ok(Err(e.as_str())),
    };
    let switched = match STORAGE.lock().await.as_mut() {
        Some(s) => s.activate_next_app(),
        None => Err(crate::storage::FlashError),
    };
    if switched.is_err() {
        return Ok(Err("switching to the new firmware failed"));
    }
    match summary.web_len {
        Some(web) => info!(
            "web: update written: app {} bytes, web app {} bytes",
            summary.app_len, web
        ),
        None => info!(
            "web: update written: app {} bytes, web app kept",
            summary.app_len
        ),
    }
    Ok(Ok(()))
}
