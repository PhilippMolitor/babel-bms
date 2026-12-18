//! Settings in flash: the paired BMS and the CAN settings.
//!
//! They live in the `nvs` data partition (`partitions.csv`: 64 KiB at the end
//! of flash), one 4 KiB sector each, in our own format rather than ESP-IDF's
//! NVS. Updates over USB write from offset 0 up to the end of the app, and
//! updates over WiFi will write only the other app slot, so both survive
//! updates. The records carry their own checksum; erased or foreign data
//! reads as "nothing saved".

use bms_ble::Pairing;
use defmt::{info, warn};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use esp_bootloader_esp_idf::partitions::{
    self, DataPartitionSubType, FlashRegion, PARTITION_TABLE_MAX_LEN, PartitionEntry, PartitionType,
};
use esp_hal::flash::Flash;
use vesc_can::Settings as CanSettings;

/// The settings store, shared by the BLE, CAN and console tasks.
pub static STORAGE: Mutex<CriticalSectionRawMutex, Option<Storage>> = Mutex::new(None);

const SECTOR: u32 = 4096;

pub struct Storage {
    flash: Flash<'static, esp_hal::Blocking>,
    nvs: Option<PartitionEntry>,
}

#[derive(Clone, Copy)]
enum Record {
    Pairing = 0,
    Can = 1,
}

impl Storage {
    pub fn new(mut flash: Flash<'static, esp_hal::Blocking>) -> Self {
        let mut buf = [0u8; PARTITION_TABLE_MAX_LEN];
        let nvs = partitions::read_partition_table(&mut flash, &mut buf)
            .ok()
            .and_then(|t| {
                t.find_partition(PartitionType::Data(DataPartitionSubType::Nvs))
                    .ok()
                    .flatten()
            })
            .filter(|p| p.len() >= 2 * SECTOR);
        match &nvs {
            Some(p) => info!("settings in nvs at 0x{:X}", p.offset()),
            None => warn!("no nvs partition: settings are not saved"),
        }
        Self { flash, nvs }
    }

    fn region(&mut self) -> Option<FlashRegion<'_, 'static>> {
        self.nvs?.as_flash_region(&mut self.flash).ok()
    }

    fn read<const N: usize>(&mut self, r: Record) -> Option<[u8; N]> {
        let mut buf = [0u8; N];
        let ok = self.region()?.read(r as u32 * SECTOR, &mut buf).is_ok();
        if !ok {
            warn!("flash read failed");
        }
        ok.then_some(buf)
    }

    /// Writes `data` at the start of the record's sector (erasing it first).
    fn write(&mut self, r: Record, data: &[u8]) -> bool {
        let addr = r as u32 * SECTOR;
        let ok = self.region().is_some_and(|mut region| {
            region.erase(addr, addr + SECTOR).is_ok() && region.write(addr, data).is_ok()
        });
        if !ok {
            warn!("flash write failed");
        }
        ok
    }

    fn erase(&mut self, r: Record) {
        let addr = r as u32 * SECTOR;
        let ok = self
            .region()
            .is_some_and(|mut region| region.erase(addr, addr + SECTOR).is_ok());
        if !ok {
            warn!("flash erase failed");
        }
    }

    pub fn load_pairing(&mut self) -> Option<Pairing> {
        Pairing::from_bytes(&self.read::<{ Pairing::LEN }>(Record::Pairing)?)
    }

    pub fn save_pairing(&mut self, p: &Pairing) {
        if self.load_pairing().as_ref() == Some(p) {
            return;
        }
        if self.write(Record::Pairing, &p.to_bytes()) {
            info!("pairing saved");
        }
    }

    pub fn forget_pairing(&mut self) {
        if self.load_pairing().is_some() {
            self.erase(Record::Pairing);
            info!("pairing forgotten");
        }
    }

    pub fn load_can(&mut self) -> CanSettings {
        self.read::<{ CanSettings::LEN }>(Record::Can)
            .and_then(|b| CanSettings::from_bytes(&b))
            .unwrap_or_default()
    }

    pub fn save_can(&mut self, s: &CanSettings) {
        if self.load_can() != *s && self.write(Record::Can, &s.to_bytes()) {
            info!("CAN settings saved");
        }
    }
}
