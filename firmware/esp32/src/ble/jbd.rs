//! JBD / Xiaoxiang: poll basic info and cell voltages; unlock with a PIN
//! first if the module is password protected. Between polls, switch the
//! FETs when the app asks.

use bms_jbd::auth::{self, DEFAULT_PINS, Outcome, PIN_LEN, Step, Unlock};
use bms_jbd::{BasicInfo, MosControl, Reassembler, Register, parse_cell_voltages, read_request};

use crate::log::{error, info, warn};
use bms_ble::Pin;
use bms_ble::link::{Misses, pin_order};
use bms_core::BatteryState;
use embassy_time::{Duration, Instant, with_timeout};
use heapless::Vec;

use super::session::{
    Link, LinkError, Listener, POLL_INTERVAL, on_data, receive, send_fet_writes, wait_or_fet,
};

/// One step of the unlock handshake.
const AUTH_TIMEOUT: Duration = Duration::from_secs(2);

/// Tries the PINs on a BMS that ignores reads.
///
/// `Ok(true)`: unlocked, or the BMS says it has no password; reads should
/// work now. `Ok(false)`: the module doesn't know the unlock commands
/// (older firmware). `unlocked_with` becomes `Some(Some(pin))` with the
/// working PIN, or `Some(None)` when no PIN is needed.
async fn unlock(
    link: &Link<'_>,
    listener: &mut Listener<'_>,
    mac: [u8; 6],
    saved_pin: Option<&Pin>,
    unlocked_with: &mut Option<Option<Pin>>,
) -> Result<bool, LinkError> {
    let mut answered = false;
    for (i, pin) in pin_order::<8>(saved_pin, &DEFAULT_PINS).iter().enumerate() {
        let Ok(bytes) = <[u8; PIN_LEN]>::try_from(pin.as_bytes()) else {
            info!("JBD: PIN #{} is not 6 characters, skipping", i + 1);
            continue;
        };
        let (mut attempt, first) = Unlock::start(mac, bytes);
        link.send(&first).await?;
        let run = async {
            loop {
                let n = listener.next().await;
                let Some(reply) = auth::parse(n.as_ref()) else {
                    continue;
                };
                match attempt.on_reply(reply) {
                    Step::Send(f) => link.send(&f).await?,
                    Step::Done(o) => return Ok::<Outcome, LinkError>(o),
                    Step::Ignore => {}
                }
            }
        };
        match with_timeout(AUTH_TIMEOUT * 4, run).await {
            Err(_) if !answered => {
                info!("JBD: no answer to the unlock request, not a locked module");
                *unlocked_with = Some(None);
                return Ok(false);
            }
            Err(_) => warn!("JBD: unlock timed out"),
            Ok(Err(e)) => return Err(e),
            Ok(Ok(outcome)) => {
                answered = true;
                match outcome {
                    Outcome::NoPassword => {
                        info!("JBD: no password set");
                        *unlocked_with = Some(None);
                        return Ok(true);
                    }
                    Outcome::Unlocked => {
                        info!("JBD: unlocked with PIN #{}", i + 1);
                        *unlocked_with = Some(Some(pin.clone()));
                        return Ok(true);
                    }
                    Outcome::WrongPin => info!("JBD: PIN #{} rejected", i + 1),
                    Outcome::Failed => warn!("JBD: unexpected answer while unlocking"),
                }
            }
        }
    }
    error!("JBD: the BMS is password protected and none of the PINs worked");
    error!("JBD: enter the PIN in the setup web app (USB)");
    Err(LinkError::Locked)
}

/// Sends a read request and waits for the matching response.
async fn request(
    link: &Link<'_>,
    listener: &mut Listener<'_>,
    reasm: &mut Reassembler<128>,
    reg: Register,
) -> Result<Option<Vec<u8, 128>>, LinkError> {
    reasm.reset();
    link.send(&read_request(reg)).await?;
    Ok(receive(listener, |data| {
        let mut found = None;
        reasm.push(data, |f| {
            if f.register == reg as u8 {
                found = Vec::from_slice(f.data).ok();
            }
        });
        found
    })
    .await)
}

pub async fn run(
    link: &Link<'_>,
    listener: &mut Listener<'_>,
    mac: [u8; 6],
    saved_pin: Option<&Pin>,
    unlocked_with: &mut Option<Option<Pin>>,
    verify_only: bool,
) -> Result<bool, LinkError> {
    let mut reasm = Reassembler::<128>::new();
    let mut state = BatteryState::default();
    let mut misses = Misses::new(verify_only);
    let mut first = true;
    let mut mos = MosControl::new();

    // A locked module ignores reads silently. With a saved PIN we know it
    // is locked; otherwise unlock once reads go unanswered.
    let mut unlock_tried = saved_pin.is_some();
    if unlock_tried {
        unlock(link, listener, mac, saved_pin, unlocked_with).await?;
    }

    loop {
        let started = Instant::now();
        let basic = request(link, listener, &mut reasm, Register::BasicInfo).await?;
        let basic = basic.and_then(|d| BasicInfo::parse(&d).ok());
        let cells = match basic {
            Some(_) => request(link, listener, &mut reasm, Register::CellVoltages).await?,
            None => None,
        };
        match (basic, cells.and_then(|d| parse_cell_voltages(&d).ok())) {
            (Some(b), Some(cells)) => {
                if first {
                    info!(
                        "JBD: {} cells, {} mAh, {} NTCs, firmware 0x{:02X}",
                        b.cell_count,
                        b.nominal_mah,
                        b.temperatures.len(),
                        b.software_version
                    );
                    if let Some(hw) =
                        request(link, listener, &mut reasm, Register::HardwareVersion).await?
                    {
                        info!(
                            "JBD model: {}",
                            bms_jbd::parse_hardware_version::<32>(&hw).as_str()
                        );
                    }
                    first = false;
                }
                b.apply(&mut state);
                state.cell_mv = cells;
                misses.answered();
                on_data(&state, verify_only);
                if verify_only {
                    return Ok(true);
                }
            }
            _ => {
                misses.missed();
                warn!("JBD: no answer ({}/{})", misses.count(), misses.limit());
                if !unlock_tried && misses.count() >= 2 {
                    unlock_tried = true;
                    if unlock(link, listener, mac, saved_pin, unlocked_with).await? {
                        misses.answered();
                        continue;
                    }
                }
                if misses.exhausted() {
                    return Err(LinkError::NoData);
                }
            }
        }
        if let Some(u) = wait_or_fet(started + POLL_INTERVAL).await {
            // Polls right after, so the app sees the result.
            send_fet_writes(link, &[&mos.request(u, &state)]).await?;
        }
    }
}
