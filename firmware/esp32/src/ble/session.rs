//! One connection to a BMS: connect, find the protocol's characteristics,
//! subscribe, and hand over to the protocol module.

use crate::log::{info, warn};
use bms_ble::{BmsKind, Pairing};
use bms_console::{LinkState, PairError};
use bms_core::{BatteryState, FetUpdate};
use defmt::debug;
use embassy_futures::select::{Either, Either3, select, select3};
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_time::{Duration, Instant, Timer, with_timeout};
use heapless::Vec;
use trouble_host::prelude::*;

use super::{
    BleStack, CentralT, Client, DisplayAddr, ant, daly, jbd, jk, relay, set_state, to_address,
};

/// How long to try connecting to one device.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Time between two polls (JBD, Daly, ANT).
pub const POLL_INTERVAL: Duration = Duration::from_secs(1);
/// Wait for one response (JBD, Daly, ANT) or one streamed frame (JK).
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, defmt::Format)]
pub enum LinkError {
    ConnectTimeout,
    Ble,
    NoService,
    NoCharacteristic,
    NoData,
    /// Password protected, and none of the PINs worked.
    Locked,
}

impl From<LinkError> for PairError {
    fn from(e: LinkError) -> Self {
        match e {
            LinkError::ConnectTimeout => PairError::Connect,
            LinkError::NoService | LinkError::NoCharacteristic => PairError::NotABms,
            LinkError::NoData => PairError::NoData,
            LinkError::Locked => PairError::WrongPin,
            LinkError::Ble => PairError::Failed,
        }
    }
}

impl<E> From<BleHostError<E>> for LinkError {
    fn from(_: BleHostError<E>) -> Self {
        LinkError::Ble
    }
}

/// Connects to `target` and streams data until the link fails.
///
/// With `verify_only`, returns `Ok(true)` as soon as the first valid reading
/// arrived (used during discovery) and disconnects.
pub async fn run_session(
    stack: &'static BleStack,
    central: &mut CentralT,
    target: &mut Pairing,
    verify_only: bool,
) -> Result<bool, LinkError> {
    let addr = [to_address(target.addr)];
    let connect = ConnectConfig {
        connect_params: Default::default(),
        scan_config: ScanConfig {
            filter_accept_list: &addr,
            ..Default::default()
        },
    };
    let conn = match with_timeout(CONNECT_TIMEOUT, central.connect(&connect)).await {
        Ok(c) => c?,
        Err(_) => return Err(LinkError::ConnectTimeout),
    };
    info!("connected to {}", DisplayAddr(target.addr));

    let client = Client::new(stack, &conn).await?;
    // The BMS's events come first, so a dropped link logs its reason.
    let events = bms_events(stack, &conn);
    let result = match select3(events, client.task(), talk(&client, target, verify_only)).await {
        Either3::First(r) => r,
        Either3::Second(r) => {
            r?;
            Err(LinkError::Ble)
        }
        Either3::Third(r) => r,
    };
    conn.disconnect();
    result
}

/// Answers the BMS's requests on the link until it goes down.
///
/// A JK asks for a 15-20 ms connection interval right after connecting and
/// hangs up 30 s later ("unacceptable connection parameters") unless it is
/// answered. The answer must carry the request's identifier, which TrouBLE
/// 0.7.0 got wrong (`vendor/trouble-host/PATCHED.md`).
async fn bms_events(
    stack: &'static BleStack,
    conn: &Connection<'static, DefaultPacketPool>,
) -> Result<bool, LinkError> {
    loop {
        match conn.next().await {
            ConnectionEvent::Disconnected { reason } => {
                info!("BMS disconnected: {:?}", reason);
                return Err(LinkError::Ble);
            }
            ConnectionEvent::RequestConnectionParams(req) => {
                let p = req.params();
                debug!(
                    "BMS asks for a {}-{} ms interval",
                    p.min_connection_interval.as_millis(),
                    p.max_connection_interval.as_millis()
                );
                if req.accept(None, stack).await.is_err() {
                    warn!("the BMS's connection parameters failed");
                }
            }
            _ => {}
        }
    }
}

pub struct Link<'a> {
    write_handle: u16,
    without_response: bool,
    client: &'a Client<'a>,
    /// One write at a time: the board's own and a phone app's (relayed)
    /// share the client, which can't have two requests in flight.
    busy: Mutex<NoopRawMutex, ()>,
}

impl Link<'_> {
    /// Sends one of the board's own requests, after any from a phone app
    /// had time to be answered.
    pub async fn send(&self, data: &[u8]) -> Result<(), LinkError> {
        relay::quiet().await;
        self.write(data).await
    }

    async fn write(&self, data: &[u8]) -> Result<(), LinkError> {
        let _one = self.busy.lock().await;
        if self.without_response {
            self.client
                .write_handle_without_response(self.write_handle, data)
                .await?;
        } else {
            self.client.write_handle(self.write_handle, data).await?;
        }
        Ok(())
    }
}

/// Finds the protocol characteristics, subscribes and runs the protocol.
async fn talk(
    client: &Client<'_>,
    target: &mut Pairing,
    verify_only: bool,
) -> Result<bool, LinkError> {
    let kind = target.kind;
    let services = client
        .services_by_uuid(&Uuid::new_short(kind.service_uuid()))
        .await?;
    let service = services.first().ok_or(LinkError::NoService)?.clone();
    let chars: Vec<Characteristic<[u8]>, 8> = client.characteristics(&service).await?;

    // JK modules may have two characteristics with the same UUID, one for
    // notifications and one for writes, so pick them by their properties.
    let notify = chars
        .iter()
        .find(|c| {
            c.uuid == Uuid::new_short(kind.notify_uuid())
                && c.props.any(&[CharacteristicProp::Notify])
                && c.cccd_handle.is_some()
        })
        .ok_or(LinkError::NoCharacteristic)?;
    let write = chars
        .iter()
        .find(|c| {
            c.uuid == Uuid::new_short(kind.write_uuid())
                && c.props.any(&[
                    CharacteristicProp::Write,
                    CharacteristicProp::WriteWithoutResponse,
                ])
        })
        .ok_or(LinkError::NoCharacteristic)?;
    let link = Link {
        without_response: write.props.any(&[CharacteristicProp::WriteWithoutResponse]),
        write_handle: write.handle,
        client,
        busy: Mutex::new(()),
    };
    let mut listener = Listener {
        inner: client.subscribe(notify, false).await?,
        kind,
        relay: !verify_only,
    };
    debug!("subscribed");

    // While the board reads the BMS for real (not just trying it), a phone
    // app can reach it through the stand-in (`relay.rs`).
    let _up = (!verify_only).then(|| relay::LinkUp::new(kind, target.pin.clone()));
    let relay_writes = async {
        if verify_only {
            core::future::pending::<()>().await;
        }
        loop {
            let p = relay::TO_BMS.receive().await;
            link.write(&p).await?;
        }
        // Gives the block its type; the loop only ends with an error.
        #[allow(unreachable_code, reason = "the loop above never breaks")]
        Ok::<bool, LinkError>(false)
    };
    let protocol = protocol(&link, &mut listener, target, verify_only);
    match select(protocol, relay_writes).await {
        Either::First(r) | Either::Second(r) => r,
    }
}

/// Speaks the BMS's protocol until the link fails (or, with
/// `verify_only`, until the first valid reading).
async fn protocol(
    link: &Link<'_>,
    listener: &mut Listener<'_>,
    target: &mut Pairing,
    verify_only: bool,
) -> Result<bool, LinkError> {
    match target.kind {
        BmsKind::Jbd => {
            let mac = target.addr.display();
            let mut unlocked_with = None;
            let r = jbd::run(
                link,
                listener,
                mac,
                target.pin.as_ref(),
                &mut unlocked_with,
                verify_only,
            )
            .await;
            // Some(None): no password needed, so don't keep one.
            if let Some(pin) = unlocked_with {
                target.pin = pin;
            }
            r
        }
        BmsKind::Jk => jk::run(link, listener, verify_only).await,
        BmsKind::Daly => daly::run(link, listener, verify_only).await,
        BmsKind::Ant => ant::run(link, listener, verify_only).await,
    }
}

/// The BMS's notifications. Each one also goes to a phone app connected to
/// the stand-in, if any (`relay.rs`).
pub struct Listener<'a> {
    /// TrouBLE 0.7 delivers notifications of up to 512 bytes.
    inner: NotificationListener<'a, 512>,
    kind: BmsKind,
    relay: bool,
}

impl Listener<'_> {
    pub async fn next(&mut self) -> Notification<512> {
        let n = self.inner.next().await;
        if self.relay {
            relay::from_bms(self.kind, n.as_ref());
        }
        n
    }
}

pub fn on_data(state: &BatteryState, verify_only: bool) {
    info!(
        "BMS: {} mV, {} mA, {}%, {} cells",
        state.voltage_mv,
        state.current_ma,
        state.soc_percent,
        state.cell_mv.len()
    );
    if !verify_only {
        set_state(LinkState::Connected);
        crate::publish(state);
    }
}

/// Pause between two writes of one FET request, so the BMS module takes
/// each before the next.
pub const WRITE_GAP: Duration = Duration::from_millis(200);

/// Waits until `deadline` (the next poll), or until the app asks to switch
/// the FETs.
pub async fn wait_or_fet(deadline: Instant) -> Option<FetUpdate> {
    match select(Timer::at(deadline), crate::fet::next()).await {
        Either::First(()) => None,
        Either::Second(u) => Some(u),
    }
}

/// Sends the frames of one FET request, a pause apart, and tells the app.
pub async fn send_fet_writes(link: &Link<'_>, frames: &[&[u8]]) -> Result<(), LinkError> {
    for (i, f) in frames.iter().enumerate() {
        if i > 0 {
            Timer::after(WRITE_GAP).await;
        }
        if let Err(e) = link.send(f).await {
            crate::fet::done(false);
            return Err(e);
        }
    }
    crate::fet::done(true);
    Ok(())
}

/// Feeds notifications to `take` until it returns a value, for at most one
/// response time. `None` when the BMS stayed silent that long.
pub async fn receive<T>(
    listener: &mut Listener<'_>,
    mut take: impl FnMut(&[u8]) -> Option<T>,
) -> Option<T> {
    let wait = async {
        loop {
            let n = listener.next().await;
            if let Some(v) = take(n.as_ref()) {
                return v;
            }
        }
    };
    with_timeout(RESPONSE_TIMEOUT, wait).await.ok()
}
