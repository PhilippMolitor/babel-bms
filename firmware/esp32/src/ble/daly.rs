//! Daly: Modbus-style register reads, in the D2 or the 0x81 variant, and
//! register writes for the FET switches.

use bms_daly::{
    Assembler, Block, D2_RATED_CAPACITY, D2_STATUS, P81_CELLS, P81_RATED_CAPACITY, P81_STATUS,
    Status, Switch, Variant, parse_rated_d2, parse_rated_p81, read_request, switch_request,
};

use crate::log::{info, warn};
use bms_ble::link::Misses;
use bms_core::BatteryState;
use embassy_time::Instant;
use heapless::Vec;

use super::session::{
    Link, LinkError, Listener, POLL_INTERVAL, on_data, receive, send_fet_writes, wait_or_fet,
};

type Regs = Vec<u8, 256>;

/// Reads one block of registers.
async fn read(
    link: &Link<'_>,
    listener: &mut Listener<'_>,
    asm: &mut Assembler,
    variant: Variant,
    block: Block,
) -> Result<Option<Regs>, LinkError> {
    asm.reset();
    link.send(&read_request(variant, block)).await?;
    let want = block.count as usize * 2;
    Ok(receive(listener, |data| {
        let mut found = None;
        asm.push(variant, data, |d| {
            if d.len() == want {
                found = Regs::from_slice(d).ok();
            }
        });
        found
    })
    .await)
}

/// Reads and decodes the live data once.
async fn poll(
    link: &Link<'_>,
    listener: &mut Listener<'_>,
    asm: &mut Assembler,
    variant: Variant,
) -> Result<Option<Status>, LinkError> {
    let parsed = match variant {
        Variant::D2 => match read(link, listener, asm, variant, D2_STATUS).await? {
            Some(d) => Status::parse_d2(&d),
            None => return Ok(None),
        },
        Variant::P81 => {
            let Some(cells) = read(link, listener, asm, variant, P81_CELLS).await? else {
                return Ok(None);
            };
            let Some(status) = read(link, listener, asm, variant, P81_STATUS).await? else {
                return Ok(None);
            };
            Status::parse_p81(&cells, &status)
        }
    };
    match parsed {
        Ok(s) => Ok(Some(s)),
        Err(e) => {
            warn!("Daly: bad data: {:?}", e);
            Ok(None)
        }
    }
}

pub async fn run(
    link: &Link<'_>,
    listener: &mut Listener<'_>,
    verify_only: bool,
) -> Result<bool, LinkError> {
    let mut asm = Assembler::new();

    // The BMS answers only the variant it speaks.
    let mut found = None;
    for v in [Variant::D2, Variant::P81] {
        if let Some(s) = poll(link, listener, &mut asm, v).await? {
            found = Some((v, s));
            break;
        }
    }
    let Some((variant, first)) = found else {
        warn!("Daly: no answer to either protocol variant");
        return Err(LinkError::NoData);
    };
    info!("Daly: protocol variant {:?}", variant);

    let rated = match variant {
        Variant::D2 => read(link, listener, &mut asm, variant, D2_RATED_CAPACITY)
            .await?
            .and_then(|d| parse_rated_d2(&d)),
        Variant::P81 => read(link, listener, &mut asm, variant, P81_RATED_CAPACITY)
            .await?
            .and_then(|d| parse_rated_p81(&d)),
    };
    match rated {
        Some(mah) => info!("Daly: rated capacity {} mAh", mah),
        None => warn!("Daly: no rated capacity, deriving it from remaining capacity and SoC"),
    }

    let mut state = BatteryState::default();
    let mut next = Some(first);
    let mut misses = Misses::new(verify_only);
    loop {
        let started = Instant::now();
        let status = match next.take() {
            Some(s) => Some(s),
            None => poll(link, listener, &mut asm, variant).await?,
        };
        match status {
            Some(s) => {
                misses.answered();
                s.apply(rated, &mut state);
                on_data(&state, verify_only);
                if verify_only {
                    return Ok(true);
                }
            }
            None => {
                misses.missed();
                warn!("Daly: no answer ({}/{})", misses.count(), misses.limit());
                if misses.exhausted() {
                    return Err(LinkError::NoData);
                }
            }
        }
        if let Some(u) = wait_or_fet(started + POLL_INTERVAL).await {
            let writes: Vec<[u8; 8], 2> =
                [(Switch::Charge, u.charge), (Switch::Discharge, u.discharge)]
                    .into_iter()
                    .filter_map(|(s, on)| on.map(|on| switch_request(variant, s, on)))
                    .collect();
            let frames: Vec<&[u8], 2> = writes.iter().map(|f| &f[..]).collect();
            send_fet_writes(link, &frames).await?;
        }
    }
}
