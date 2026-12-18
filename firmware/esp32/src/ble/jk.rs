//! JK (Jikong): one request starts a stream of cell info frames. The FET
//! switches are register writes, sent whenever the app asks.

use bms_jk::{
    Assembler, CMD_CELL_INFO, CMD_DEVICE_INFO, CellInfo, DeviceInfo, FRAME_CELL_INFO,
    FRAME_DEVICE_INFO, FRAME_LEN, Frame, Layout, REG_CHARGING, REG_DISCHARGING, request,
    write_request,
};

use crate::log::{info, warn};
use bms_ble::link::Misses;
use bms_core::BatteryState;
use embassy_futures::select::{Either, select};
use heapless::Vec;

use super::session::{Link, LinkError, Listener, on_data, receive, send_fet_writes};

/// Waits for the next frame of type `kind`.
async fn next_frame(
    listener: &mut Listener<'_>,
    asm: &mut Assembler,
    kind: u8,
    out: &mut [u8; FRAME_LEN],
) -> bool {
    receive(listener, |data| {
        let mut found = false;
        asm.push(data, |f| {
            if f.kind() == kind {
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
    let hint = if next_frame(listener, &mut asm, FRAME_DEVICE_INFO, &mut frame).await {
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

    // Cell info is streamed after one request; repeat it if the stream stalls.
    link.send(&request(CMD_CELL_INFO)).await?;
    let mut layout: Option<Layout> = None;
    let mut state = BatteryState::default();
    let mut misses = Misses::new(verify_only);
    loop {
        let got = match select(
            next_frame(listener, &mut asm, FRAME_CELL_INFO, &mut frame),
            crate::fet::next(),
        )
        .await
        {
            Either::First(got) => got,
            Either::Second(u) => {
                let writes: Vec<[u8; 20], 2> =
                    [(REG_CHARGING, u.charge), (REG_DISCHARGING, u.discharge)]
                        .into_iter()
                        .filter_map(|(reg, on)| on.map(|on| write_request(reg, on as u32)))
                        .collect();
                let frames: Vec<&[u8], 2> = writes.iter().map(|f| &f[..]).collect();
                send_fet_writes(link, &frames).await?;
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
