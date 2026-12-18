//! One connection to a BMS: connect, find the protocol's characteristics,
//! subscribe, and hand over to the protocol module.

use crate::log::info;
use bms_ble::{BmsKind, Pairing};
use bms_console::{LinkState, PairError};
use bms_core::{BatteryState, FetUpdate};
use defmt::debug;
use embassy_futures::select::{Either, select};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use heapless::Vec;
use trouble_host::prelude::*;

use super::{BleStack, CentralT, Client, DisplayAddr, ant, daly, jbd, jk, set_state, to_address};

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
    let result = match select(client.task(), talk(&client, target, verify_only)).await {
        Either::First(r) => {
            r?;
            Err(LinkError::Ble)
        }
        Either::Second(r) => r,
    };
    conn.disconnect();
    result
}

pub struct Link<'a> {
    write_handle: u16,
    without_response: bool,
    client: &'a Client<'a>,
}

impl Link<'_> {
    pub async fn send(&self, data: &[u8]) -> Result<(), LinkError> {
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
    };
    let mut listener = client.subscribe(notify, false).await?;
    debug!("subscribed");

    match kind {
        BmsKind::Jbd => {
            let mac = target.addr.display();
            let mut unlocked_with = None;
            let r = jbd::run(
                &link,
                &mut listener,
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
        BmsKind::Jk => jk::run(&link, &mut listener, verify_only).await,
        BmsKind::Daly => daly::run(&link, &mut listener, verify_only).await,
        BmsKind::Ant => ant::run(&link, &mut listener, verify_only).await,
    }
}

/// TrouBLE 0.7 delivers notifications of up to 512 bytes.
pub type Listener<'a> = NotificationListener<'a, 512>;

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
