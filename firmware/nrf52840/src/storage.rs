//! Remembers the paired BMS in the last flash page before the bootloader.
//!
//! The Adafruit UF2 bootloader starts at `0xF4000` and only rewrites the pages
//! contained in a `.uf2` file, so the pairing survives firmware updates.
//! `memory.template.x` ends the application region at [`PAIRING_PAGE`].

use bms_ble::Pairing;
use defmt::{info, warn};
use nrf_mpsl::Flash;

/// Start of the 4 KiB page that holds the pairing record.
pub const PAIRING_PAGE: u32 = 0xF3000;
const PAGE_SIZE: u32 = 4096;

pub fn load(flash: &mut Flash<'_>) -> Option<Pairing> {
    let mut buf = [0u8; Pairing::LEN];
    if let Err(e) = flash.read(PAIRING_PAGE, &mut buf) {
        warn!("flash read failed: {}", e);
        return None;
    }
    Pairing::from_bytes(&buf)
}

pub async fn save(flash: &mut Flash<'_>, pairing: &Pairing) {
    if load(flash).as_ref() == Some(pairing) {
        return;
    }
    if let Err(e) = flash.erase(PAIRING_PAGE, PAIRING_PAGE + PAGE_SIZE).await {
        warn!("flash erase failed: {}", e);
        return;
    }
    match flash.write(PAIRING_PAGE, &pairing.to_bytes()).await {
        Ok(()) => info!("pairing saved"),
        Err(e) => warn!("flash write failed: {}", e),
    }
}

pub async fn forget(flash: &mut Flash<'_>) {
    if load(flash).is_none() {
        return;
    }
    match flash.erase(PAIRING_PAGE, PAIRING_PAGE + PAGE_SIZE).await {
        Ok(()) => info!("pairing forgotten"),
        Err(e) => warn!("flash erase failed: {}", e),
    }
}
