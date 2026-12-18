//! ANT (2021 and later boards, `7E A1` frames): poll the status.

use bms_ant::{
    Assembler, DeviceInfo, FN_DEVICE_INFO_ANSWER, FN_STATUS_ANSWER, Frame, Status,
    device_info_request, status_request,
};

use crate::log::{info, warn};
use bms_ble::link::Misses;
use bms_core::BatteryState;
use embassy_time::{Instant, Timer};

use super::session::{Link, LinkError, Listener, POLL_INTERVAL, on_data, receive};

/// Waits for a frame of `function` that `parse` accepts.
async fn wait_for<T>(
    listener: &mut Listener<'_>,
    asm: &mut Assembler,
    function: u8,
    mut parse: impl FnMut(Frame<'_>) -> Option<T>,
) -> Option<T> {
    receive(listener, |data| {
        let mut out = None;
        asm.push(data, |f| {
            if out.is_none() && f.function == function {
                out = parse(f);
            }
        });
        out
    })
    .await
}

pub async fn run(
    link: &Link<'_>,
    listener: &mut Listener<'_>,
    verify_only: bool,
) -> Result<bool, LinkError> {
    let mut asm = Assembler::new();

    link.send(&device_info_request()).await?;
    match wait_for(listener, &mut asm, FN_DEVICE_INFO_ANSWER, DeviceInfo::parse).await {
        Some(i) => info!("ANT: hw {} sw {}", i.hardware.as_str(), i.software.as_str()),
        None => warn!("ANT: no device info"),
    }

    let mut state = BatteryState::default();
    let mut misses = Misses::new(verify_only);
    loop {
        let started = Instant::now();
        asm.reset();
        link.send(&status_request()).await?;
        let status = wait_for(listener, &mut asm, FN_STATUS_ANSWER, |f| {
            Status::parse(f)
                .map_err(|e| warn!("ANT: bad status frame: {:?}", e))
                .ok()
        })
        .await;
        match status {
            Some(s) => {
                misses.answered();
                s.apply(&mut state);
                on_data(&state, verify_only);
                if verify_only {
                    return Ok(true);
                }
            }
            None => {
                misses.missed();
                warn!("ANT: no answer ({}/{})", misses.count(), misses.limit());
                if misses.exhausted() {
                    return Err(LinkError::NoData);
                }
            }
        }
        Timer::at(started + POLL_INTERVAL).await;
    }
}
