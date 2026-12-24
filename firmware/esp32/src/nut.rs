//! The network UPS: NAS systems and computers on the home network ask the
//! board for the pack as they would ask a server of Network UPS Tools
//! (`nut-server`).
//!
//! Off until it is switched on in the setup app (`NUT` command).

use core::cell::RefCell;

use bms_console::{NutSettings, NutStatus, NutUpdate, Reply};
use embassy_futures::join::join_array;
use embassy_futures::select::{Either, select};
use embassy_net::Stack;
use embassy_net::tcp::{Error, TcpSocket};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::mutex::Mutex as AsyncMutex;
use embassy_time::{Duration, Timer, with_timeout};
use nut_server::{Answer, IDLE_SECS, LineBuffer, PORT, Power, Session, Ups};

use crate::log::{info, warn};
use crate::net::Home;
use crate::storage::STORAGE;
use crate::{console, current, net};

/// Clients at a time: a NAS keeps its connection, Home Assistant comes and
/// goes.
pub const SOCKETS: usize = 2;
const IDLE: Duration = Duration::from_secs(IDLE_SECS);
/// A client that takes nothing for this long is dropped: the others wait.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

struct Shared {
    settings: NutSettings,
    power: Power,
    clients: u8,
    /// Clients logged in, to be told when to shut down.
    logins: u8,
}

static SHARED: Mutex<CriticalSectionRawMutex, RefCell<Shared>> = Mutex::new(RefCell::new(Shared {
    settings: NutSettings::DEFAULT,
    power: Power::new(),
    clients: 0,
    logins: 0,
}));
/// The answer being sent. One for all clients, to save RAM.
static ANSWER: AsyncMutex<CriticalSectionRawMutex, Answer> = AsyncMutex::new(Answer::EMPTY);
static UPDATES: Channel<CriticalSectionRawMutex, NutUpdate, 2> = Channel::new();

fn shared<R>(f: impl FnOnce(&mut Shared) -> R) -> R {
    SHARED.lock(|s| f(&mut s.borrow_mut()))
}

fn status() -> NutStatus {
    shared(|s| NutStatus {
        levels: s.settings.levels,
        user: s.settings.login.user.clone(),
        secured: s.settings.login.is_needed(),
        reachable: net::address().is_some(),
        clients: s.clients,
    })
}

/// A `NUT` command from the setup app; `Err` when the queue is full.
pub fn command(update: NutUpdate) -> Result<(), ()> {
    if update.is_empty() {
        console::reply(Reply::Nut(status()));
        return Ok(());
    }
    UPDATES.try_send(update).map_err(|_| ())
}

#[embassy_executor::task]
pub async fn nut_task(mut home: Home) -> ! {
    if let Some(st) = STORAGE.lock().await.as_mut() {
        let saved = st.load_nut();
        shared(|s| s.settings = saved);
    }
    loop {
        let serving = async {
            if !shared(|s| s.settings.levels.enabled) {
                core::future::pending::<()>().await;
            }
            let ip = home.joined().await;
            info!("network UPS on port {}", PORT);
            let stack = home.stack;
            let clients = join_array([(); SOCKETS].map(|()| serve(stack)));
            select(clients, home.left(ip)).await;
        };
        // A change drops the connections; clients come back by themselves.
        let next = select(serving, UPDATES.receive()).await;
        shared(|s| (s.clients, s.logins) = (0, 0));
        if let Either::Second(update) = next {
            change(&update).await;
        }
    }
}

async fn change(update: &NutUpdate) {
    let next = match update.apply(&shared(|s| s.settings.clone())) {
        Ok(next) => next,
        Err(why) => return console::reply(Reply::error(why)),
    };
    let saved = match STORAGE.lock().await.as_mut() {
        Some(st) => st.save_nut(&next),
        None => false,
    };
    if !saved {
        return console::reply(Reply::error("saving the UPS settings failed"));
    }
    shared(|s| s.settings = next);
    console::reply(Reply::Nut(status()));
}

/// Serves one client after the other.
async fn serve(stack: Stack<'static>) {
    let mut rx = [0u8; 128];
    let mut tx = [0u8; 256];
    loop {
        let mut socket = TcpSocket::new(stack, &mut rx, &mut tx);
        if let Err(e) = socket.accept(PORT).await {
            warn!("network UPS: {:?}", e);
            Timer::after_secs(1).await;
            continue;
        }
        shared(|s| s.clients = s.clients.saturating_add(1));
        let mut session = Session::new();
        // A client that hangs up, or says nothing for long, is done.
        let _ = talk(&mut socket, &mut session).await;
        socket.close();
        let _ = with_timeout(Duration::from_secs(2), socket.flush()).await;
        shared(|s| {
            s.clients = s.clients.saturating_sub(1);
            s.logins = s.logins.saturating_sub(session.is_logged_in() as u8);
        });
    }
}

async fn talk(socket: &mut TcpSocket<'_>, session: &mut Session) -> Result<(), Error> {
    let mut lines = LineBuffer::new();
    let mut buf = [0u8; 64];
    loop {
        let n = with_timeout(IDLE, socket.read(&mut buf))
            .await
            .map_err(|_| Error::ConnectionReset)??;
        if n == 0 {
            return Ok(());
        }
        for &byte in buf.iter().take(n) {
            if !lines.push(byte) {
                continue;
            }
            let line = lines.take();
            let mut a = ANSWER.lock().await;
            *a = answer(session, &line);
            let mut left = a.text.as_bytes();
            while !left.is_empty() {
                let sent = with_timeout(WRITE_TIMEOUT, socket.write(left))
                    .await
                    .map_err(|_| Error::ConnectionReset)??;
                left = left.get(sent..).unwrap_or_default();
            }
            if a.close {
                return Ok(());
            }
        }
    }
}

fn answer(session: &mut Session, line: &[u8]) -> Answer {
    let battery = current();
    let serial = net::host();
    shared(|s| {
        let on_battery = battery
            .as_ref()
            .is_some_and(|b| s.power.on_battery(b, &s.settings.levels));
        let ups = battery.as_ref().map(|battery| Ups {
            battery,
            on_battery,
            levels: &s.settings.levels,
            serial: &serial,
        });
        let before = session.is_logged_in();
        let a = session.answer(line, ups.as_ref(), &s.settings.login, s.logins.into());
        if session.is_logged_in() && !before {
            s.logins = s.logins.saturating_add(1);
        }
        a
    })
}
