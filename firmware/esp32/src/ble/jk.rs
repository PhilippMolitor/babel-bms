//! JK (Jikong): one request brings the settings and starts a stream of cell
//! info frames. The FET and balancer switches are register writes, sent
//! whenever the app asks; the balancer's state is only in the settings, so
//! a balancer write asks for them again.

use bms_jk::{
    Assembler, CMD_CELL_INFO, CMD_DEVICE_INFO, CellInfo, DeviceInfo, FRAME_CELL_INFO,
    FRAME_DEVICE_INFO, FRAME_LEN, FRAME_SETTINGS, Frame, Layout, REG_BALANCER, REG_CHARGING,
    REG_DISCHARGING, Settings, request, write_request,
};

use crate::log::{info, warn};
use bms_ble::link::Misses;
use bms_core::BatteryState;
use embassy_futures::select::{Either, select};
use embassy_time::{Duration, Timer};
use heapless::Vec;

use super::session::{Link, LinkError, Listener, on_data, receive, send_fet_writes};

/// Wait after a write before asking for the settings (syssi/esphome-jk-bms
/// waits 500 ms).
const SETTINGS_AFTER_WRITE: Duration = Duration::from_millis(500);

/// Waits for the next frame of one of the types in `kinds`.
async fn next_frame(
    listener: &mut Listener<'_>,
    asm: &mut Assembler,
    kinds: &[u8],
    out: &mut [u8; FRAME_LEN],
) -> bool {
    receive(listener, |data| {
        let mut found = false;
        asm.push(data, |f| {
            // The first match wins; a later one in the same notification waits for the next request.
            if !found && kinds.contains(&f.kind()) {
                out.copy_from_slice(f.raw);
                found = true;
            }
        });
        found.then_some(())
    })
    .await
    .is_some()
}

pub async fn run(
    link: &Link<'_>,
    listener: &mut Listener<'_>,
    verify_only: bool,
) -> Result<bool, LinkError> {
    let mut asm = Assembler::new();
    let mut frame = [0u8; FRAME_LEN];

    // Device info tells the firmware version, a hint for the layout.
    link.send(&request(CMD_DEVICE_INFO)).await?;
    let hint = if next_frame(listener, &mut asm, &[FRAME_DEVICE_INFO], &mut frame).await {
        let info = DeviceInfo::parse(Frame { raw: &frame });
        if let Some(i) = &info {
            info!(
                "JK: {} hw {} sw {} ({})",
                i.model.as_str(),
                i.hardware_version.as_str(),
                i.software_version.as_str(),
                i.name.as_str()
            );
        }
        info.and_then(|i| i.layout_hint())
    } else {
        warn!("JK: no device info, detecting the layout from data");
        None
    };

    // Settings, then cell info streamed after one request; repeat it if the
    // stream stalls.
    link.send(&request(CMD_CELL_INFO)).await?;
    let mut layout: Option<Layout> = None;
    let mut state = BatteryState::default();
    let mut misses = Misses::new(verify_only);
    loop {
        let got = match select(
            next_frame(
                listener,
                &mut asm,
                &[FRAME_CELL_INFO, FRAME_SETTINGS],
                &mut frame,
            ),
            crate::fet::next(),
        )
        .await
        {
            Either::First(got) => got,
            Either::Second(u) => {
                let writes: Vec<[u8; 20], 3> = [
                    (REG_CHARGING, u.charge),
                    (REG_DISCHARGING, u.discharge),
                    (REG_BALANCER, u.balancer),
                ]
                .into_iter()
                .filter_map(|(reg, on)| on.map(|on| write_request(reg, on as u32)))
                .collect();
                let frames: Vec<&[u8], 3> = writes.iter().map(|f| &f[..]).collect();
                send_fet_writes(link, &frames).await?;
                if u.balancer.is_some() {
                    // Fresh settings show whether the BMS took it. It drops a
                    // command that comes while it still handles the write.
                    Timer::after(SETTINGS_AFTER_WRITE).await;
                    link.send(&request(CMD_CELL_INFO)).await?;
                }
                continue;
            }
        };
        if !got {
            misses.missed();
            warn!("JK: no data ({}/{})", misses.count(), misses.limit());
            if misses.exhausted() {
                return Err(LinkError::NoData);
            }
            link.send(&request(CMD_CELL_INFO)).await?;
            continue;
        }
        let f = Frame { raw: &frame };
        if let Some(settings) = Settings::parse(f) {
            info!("JK: balancer switch {}", settings.balancer_on);
            settings.apply(&mut state);
            continue;
        }
        if layout.is_none() {
            layout = Layout::detect(f, hint);
            match layout {
                Some(l) => info!("JK: frame layout {:?}", l),
                None => {
                    warn!("JK: cell data looks implausible, skipping frame");
                    continue;
                }
            }
        }
        let Some(cells) = layout.and_then(|l| CellInfo::parse(f, l)) else {
            continue;
        };
        cells.apply(&mut state);
        misses.answered();
        on_data(&state, verify_only);
        if verify_only {
            return Ok(true);
        }
    }
}
