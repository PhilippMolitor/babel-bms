//! The flash: settings, the quick-reset counter, and the partitions the
//! on-board web UI reads (`web`) and updates write (the other app slot).
//!
//! Settings live in the `nvs` data partition (`partitions.csv`: 64 KiB at the
//! end of flash), in our own format rather than ESP-IDF's NVS: the
//! `settings-store` crate keeps them so that a power cut during a save leaves
//! the old ones, and lists those that were lost. Updates over USB write from
//! offset 0 up to the end of the `web` partition, and updates over WiFi write
//! only the other app slot and `web`, so both keep the settings.

use crate::board::PINS as BOARD;
use crate::log::{info, warn};
use bms_alarms::Settings as AlarmSettings;
use bms_ble::Pairing;
use bms_ble::relay::RelaySettings;
use bms_console::{Group, Groups, Pins, Reply};
use bms_display::Layout as DisplayLayout;
use bms_display::panel::PanelSettings;
use bms_uart::LinkSettings;
use bthome::Settings as BthomeSettings;
use can_bus::Settings as CanSettings;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use esp_bootloader_esp_idf::ota::OtaImageState;
use esp_bootloader_esp_idf::ota_updater::OtaUpdater;
use esp_bootloader_esp_idf::partitions::{
    self, AppPartitionSubType, DataPartitionSubType, FlashRegion, PARTITION_TABLE_MAX_LEN,
    PartitionEntry, PartitionType,
};
use esp_hal::flash::Flash;
#[cfg(feature = "esp32s3")]
use hid_power::Settings as HidSettings;
use mqtt_out::Settings as MqttSettings;
use nut_server::Settings as NutSettings;
use onboard_web::crc32::Crc32;
use onboard_web::home::HomeSettings;
use onboard_web::update::{Layout, TABLE_LEN, TABLE_OFFSET};
use onboard_web::wifi::HotspotSettings;
use onboard_web::{SECTOR as SECTOR_LEN, boots};
use settings_store::{OVERHEAD, Store};

/// The settings store, shared by the BLE, CAN and console tasks.
pub static STORAGE: Mutex<CriticalSectionRawMutex, Option<Storage>> = Mutex::new(None);

const SECTOR: u32 = 4096;

/// Sectors of `nvs` the settings take, in turn. More would only make the
/// saves slower that have to clear one.
const SETTINGS_SECTORS: u32 = 6;
/// The sector of the quick-reset counter (`onboard_web::boots`): a mark must
/// be one write without an erase, so it stays out of the settings.
const BOOTS_SECTOR: u32 = 15;
/// Sectors in `nvs`, on every board (`partitions.csv`).
const SECTORS: u32 = 16;

/// The settings, with room for the longest: a display layout.
type Settings = Store<{ DisplayLayout::LEN + OVERHEAD }>;

pub struct Storage {
    flash: Flash<'static, esp_hal::Blocking>,
    nvs: Option<PartitionEntry>,
    web: Option<PartitionEntry>,
    settings: Option<Settings>,
}

/// A flash operation failed (logged where it happened).
#[derive(Debug, Clone, Copy, defmt::Format)]
pub struct FlashError;

impl Storage {
    pub fn new(mut flash: Flash<'static, esp_hal::Blocking>) -> Self {
        let mut buf = [0u8; PARTITION_TABLE_MAX_LEN];
        let table = partitions::read_partition_table(&mut flash, &mut buf).ok();
        let find = |t: DataPartitionSubType| {
            table
                .as_ref()
                .and_then(|table| table.find_partition(PartitionType::Data(t)).ok().flatten())
        };
        let nvs = find(DataPartitionSubType::Nvs).filter(|p| p.len() >= SECTORS * SECTOR);
        let web = find(DataPartitionSubType::Spiffs);
        match &nvs {
            Some(p) => info!("settings in nvs at 0x{:X}", p.offset()),
            None => warn!("no nvs partition: settings are not saved"),
        }
        let mut storage = Self {
            flash,
            nvs,
            web,
            settings: None,
        };
        storage.settings = storage.region().and_then(|mut region| {
            Store::open(&mut region, 0..SETTINGS_SECTORS * SECTOR)
                .inspect_err(|_| warn!("opening the settings failed: they are not saved"))
                .ok()
        });
        storage.check();
        storage
    }

    fn region(&mut self) -> Option<FlashRegion<'_, 'static>> {
        self.nvs?.as_flash_region(&mut self.flash).ok()
    }

    /// The settings, and the flash they are in.
    fn settings(&mut self) -> Option<(&mut Settings, FlashRegion<'_, 'static>)> {
        let region = self.nvs?.as_flash_region(&mut self.flash).ok()?;
        Some((self.settings.as_mut()?, region))
    }

    /// Reads all settings once, so that those this firmware can't use are
    /// known to be lost before anyone asks. The layout needs the size of
    /// the display: it follows when that starts.
    fn check(&mut self) {
        let _ = (self.load_pairing(), self.load_pins(), self.load_can());
        let _ = (self.load_hotspot(), self.load_home(), self.load_link());
        let _ = (self.load_mqtt(), self.load_nut(), self.load_bthome());
        let _ = (self.load_relay(), self.load_panel(), self.load_alarms());
        #[cfg(feature = "esp32s3")]
        let _ = self.load_hid();
        for g in self.lost().iter() {
            warn!("the saved settings of {} were lost", g.as_str());
        }
    }

    /// The groups of settings that were lost (`LOST`).
    pub fn lost(&self) -> Groups {
        self.settings.as_ref().map(Store::lost).unwrap_or_default()
    }

    /// Stops listing the lost settings.
    pub fn dismiss_lost(&mut self) -> bool {
        self.settings()
            .is_some_and(|(s, mut flash)| s.dismiss_lost(&mut flash).is_ok())
    }

    fn load<T>(&mut self, g: Group, parse: impl FnOnce(&[u8]) -> Option<T>) -> Option<T> {
        let (settings, mut flash) = self.settings()?;
        settings.load(&mut flash, g, parse)
    }

    fn save(&mut self, g: Group, bytes: &[u8]) -> bool {
        let before = self.lost();
        let saved = self
            .settings()
            .is_some_and(|(s, mut flash)| s.save(&mut flash, g, bytes).is_ok());
        if saved {
            info!("{} settings saved", g.as_str());
        } else {
            warn!("saving the {} settings failed", g.as_str());
        }
        if self.lost() != before {
            crate::console::reply(Reply::Lost(self.lost()));
        }
        saved
    }

    fn read_boots(&mut self) -> Option<[u8; boots::LEN]> {
        let mut buf = [0; boots::LEN];
        self.region()?.read(BOOTS_SECTOR * SECTOR, &mut buf).ok()?;
        Some(buf)
    }

    fn erase_boots(&mut self) -> bool {
        let at = BOOTS_SECTOR * SECTOR;
        let ok = self
            .region()
            .is_some_and(|mut region| region.erase(at, at + SECTOR).is_ok());
        if !ok {
            warn!("boot counter erase failed");
        }
        ok
    }

    /// Returns the quick boots before this one (`onboard_web::boots`) and,
    /// with `mark`, counts this boot towards the quick resets. A boot
    /// without a mark writes nothing: in a crash loop the marks, and the
    /// erase that clears them once a boot lasts, would wear the sector out.
    pub fn count_boot(&mut self, mark: bool) -> usize {
        let Some(record) = self.read_boots() else {
            return 0;
        };
        let before = boots::count(&record);
        if !mark {
            return before;
        }
        match boots::mark_at(&record) {
            Some(at) => {
                // Flash writes are word sized: clear the byte inside its word.
                let word = at / 4 * 4;
                let mut w = [0xFFu8; 4];
                w.copy_from_slice(record.get(word..word + 4).unwrap_or(&[0xFF; 4]));
                if let Some(b) = w.get_mut(at - word) {
                    *b = 0;
                }
                let addr = BOOTS_SECTOR * SECTOR + word as u32;
                if !self.region().is_some_and(|mut r| r.write(addr, &w).is_ok()) {
                    warn!("boot counter write failed");
                }
            }
            // Full or damaged: start over.
            None => {
                self.erase_boots();
            }
        }
        before
    }

    /// Clears the quick-reset counter (the boot lasted long enough).
    pub fn clear_boots(&mut self) {
        if self
            .read_boots()
            .is_some_and(|r| r.iter().any(|&b| b != 0xFF))
        {
            self.erase_boots();
        }
    }

    /// Makes the next boot start the hotspot (after an update over WiFi,
    /// so the browser finds the board again): leaves the marks of all but
    /// one quick reset.
    pub fn arm_hotspot(&mut self) {
        let mut word = [0xFFu8; 4];
        for b in word.iter_mut().take(boots::RESETS - 1) {
            *b = 0;
        }
        let armed = self.erase_boots()
            && self
                .region()
                .is_some_and(|mut r| r.write(BOOTS_SECTOR * SECTOR, &word).is_ok());
        if !armed {
            warn!("could not arm the hotspot for the next boot");
        }
    }

    /// The `web` partition's offset and size, if the table has one.
    pub fn web_partition(&self) -> Option<(u32, u32)> {
        self.web.map(|p| (p.offset(), p.len()))
    }

    /// Reads from the `web` partition.
    pub fn read_web(&mut self, offset: u32, buf: &mut [u8]) -> Result<(), FlashError> {
        let web = self.web.ok_or(FlashError)?;
        web.as_flash_region(&mut self.flash)
            .and_then(|mut r| r.read(offset, buf))
            .map_err(|e| {
                warn!("web read failed: {}", e);
                FlashError
            })
    }

    /// Erases and writes one sector of the `web` partition.
    pub fn write_web_sector(&mut self, offset: u32, data: &[u8]) -> Result<(), FlashError> {
        let web = self.web.ok_or(FlashError)?;
        web.as_flash_region(&mut self.flash)
            .and_then(|mut r| {
                r.erase(offset, offset + SECTOR_LEN as u32)?;
                r.write(offset, data)
            })
            .map_err(|e| {
                warn!("web write failed: {}", e);
                FlashError
            })
    }

    /// The layout an update over WiFi must match, from the partition table.
    pub fn update_layout(&mut self) -> Option<Layout> {
        let mut words = [0u32; TABLE_LEN / 4];
        self.flash.read(TABLE_OFFSET, &mut words).ok()?;
        let mut crc = Crc32::new();
        for w in words {
            crc.update(&w.to_le_bytes());
        }
        let mut buf = [0u8; PARTITION_TABLE_MAX_LEN];
        let t = partitions::read_partition_table(&mut self.flash, &mut buf).ok()?;
        let app = t
            .find_partition(PartitionType::App(AppPartitionSubType::Ota0))
            .ok()??;
        let (web_offset, web_len) = self.web_partition()?;
        Some(Layout {
            table_crc: crc.finish(),
            app_offset: app.offset(),
            app_len: app.len(),
            web_offset,
            web_len,
            chip_id: crate::board::CHIP_ID,
        })
    }

    /// Erases and writes one sector of the app slot the board isn't running.
    pub fn write_next_app_sector(&mut self, offset: u32, data: &[u8]) -> Result<(), FlashError> {
        let mut buf = [0u8; PARTITION_TABLE_MAX_LEN];
        let r = OtaUpdater::new(&mut self.flash, &mut buf).and_then(|mut ota| {
            let (mut slot, _) = ota.next_partition()?;
            slot.erase(offset, offset + SECTOR_LEN as u32)?;
            slot.write(offset, data)
        });
        r.map_err(|e| {
            warn!("app slot write failed: {}", e);
            FlashError
        })
    }

    /// Boots the other app slot from the next reset on.
    pub fn activate_next_app(&mut self) -> Result<(), FlashError> {
        let mut buf = [0u8; PARTITION_TABLE_MAX_LEN];
        let r = OtaUpdater::new(&mut self.flash, &mut buf).and_then(|mut ota| {
            ota.activate_next_partition()?;
            // Only a rollback-enabled bootloader reads this; espflash's isn't.
            ota.set_current_ota_state(OtaImageState::Valid)
        });
        r.map_err(|e| {
            warn!("switching app slots failed: {}", e);
            FlashError
        })
    }

    /// The app slot the board runs from, for the setup app.
    pub fn running_slot(&mut self) -> Option<&'static str> {
        let mut buf = [0u8; PARTITION_TABLE_MAX_LEN];
        let t = partitions::read_partition_table(&mut self.flash, &mut buf).ok()?;
        match t.booted_partition().ok()??.partition_type() {
            PartitionType::App(AppPartitionSubType::Ota0) => Some("ota_0"),
            PartitionType::App(AppPartitionSubType::Ota1) => Some("ota_1"),
            _ => None,
        }
    }

    pub fn load_pairing(&mut self) -> Option<Pairing> {
        self.load(Group::Pairing, Pairing::from_bytes)
    }

    pub fn save_pairing(&mut self, p: &Pairing) -> bool {
        self.save(Group::Pairing, &p.to_bytes())
    }

    pub fn forget_pairing(&mut self) -> bool {
        let forgotten = self
            .settings()
            .is_some_and(|(s, mut flash)| s.forget(&mut flash, Group::Pairing).is_ok());
        if forgotten {
            info!("pairing forgotten");
        }
        forgotten
    }

    /// The pins, for this start-up. A board with none saved has every
    /// feature off, and so has one that can't use what is saved: damaged,
    /// or from firmware for another board.
    pub fn load_pins(&mut self) -> Pins {
        self.load(Group::Pins, |b| {
            Pins::from_bytes(b.try_into().ok()?).filter(|p| p.check(&BOARD).is_ok())
        })
        .unwrap_or_default()
    }

    pub fn save_pins(&mut self, p: &Pins) -> bool {
        self.save(Group::Pins, &p.to_bytes())
    }

    pub fn load_hotspot(&mut self) -> HotspotSettings {
        self.load(Group::Hotspot, HotspotSettings::from_bytes)
            .unwrap_or_default()
    }

    pub fn save_hotspot(&mut self, s: &HotspotSettings) -> bool {
        self.save(Group::Hotspot, &s.to_bytes())
    }

    pub fn load_home(&mut self) -> HomeSettings {
        self.load(Group::Wifi, HomeSettings::from_bytes)
            .unwrap_or_default()
    }

    pub fn save_home(&mut self, s: &HomeSettings) -> bool {
        self.save(Group::Wifi, &s.to_bytes())
    }

    pub fn load_bthome(&mut self) -> BthomeSettings {
        self.load(Group::Bthome, BthomeSettings::from_bytes)
            .unwrap_or_default()
    }

    pub fn save_bthome(&mut self, s: &BthomeSettings) -> bool {
        self.save(Group::Bthome, &s.to_bytes())
    }

    pub fn load_mqtt(&mut self) -> MqttSettings {
        self.load(Group::Mqtt, MqttSettings::from_bytes)
            .unwrap_or_default()
    }

    pub fn save_mqtt(&mut self, s: &MqttSettings) -> bool {
        self.save(Group::Mqtt, &s.to_bytes())
    }

    pub fn load_nut(&mut self) -> NutSettings {
        self.load(Group::Nut, NutSettings::from_bytes)
            .unwrap_or_default()
    }

    pub fn save_nut(&mut self, s: &NutSettings) -> bool {
        self.save(Group::Nut, &s.to_bytes())
    }

    pub fn load_link(&mut self) -> LinkSettings {
        self.load(Group::Link, LinkSettings::from_bytes)
            .unwrap_or_default()
    }

    pub fn save_link(&mut self, s: &LinkSettings) -> bool {
        self.save(Group::Link, &s.to_bytes())
    }

    #[cfg(feature = "esp32s3")]
    pub fn load_hid(&mut self) -> HidSettings {
        self.load(Group::Hid, HidSettings::from_bytes)
            .unwrap_or_default()
    }

    #[cfg(feature = "esp32s3")]
    pub fn save_hid(&mut self, s: &HidSettings) -> bool {
        self.save(Group::Hid, &s.to_bytes())
    }

    pub fn load_relay(&mut self) -> RelaySettings {
        self.load(Group::Relay, RelaySettings::from_bytes)
            .unwrap_or_default()
    }

    pub fn save_relay(&mut self, s: &RelaySettings) -> bool {
        self.save(Group::Relay, &s.to_bytes())
    }

    pub fn load_panel(&mut self) -> PanelSettings {
        self.load(Group::Display, PanelSettings::from_bytes)
            .unwrap_or_default()
    }

    pub fn save_panel(&mut self, s: &PanelSettings) -> bool {
        self.save(Group::Display, &s.to_bytes())
    }

    /// The saved layout, if it was made for a screen of this size.
    #[allow(
        clippy::large_stack_frames,
        reason = "a layout is 1.5 KiB; read only at start-up and from the setup app"
    )]
    #[inline(never)]
    pub fn load_layout(&mut self, size: (u16, u16)) -> Option<DisplayLayout> {
        self.load(Group::Layout, |b| match DisplayLayout::screen(b) {
            // Made for the display before this one: not lost.
            Some(screen) if screen != size => Some(None),
            _ => DisplayLayout::from_bytes(b, size).map(Some),
        })
        .flatten()
    }

    #[allow(
        clippy::large_stack_frames,
        reason = "a layout is 1.5 KiB; written only from the setup app"
    )]
    #[inline(never)]
    pub fn save_layout(&mut self, layout: &DisplayLayout, size: (u16, u16)) -> bool {
        self.save(Group::Layout, &layout.to_bytes(size))
    }

    pub fn load_alarms(&mut self) -> AlarmSettings {
        self.load(Group::Alarms, |b| {
            AlarmSettings::from_bytes(b.try_into().ok()?)
        })
        .unwrap_or_default()
    }

    pub fn save_alarms(&mut self, s: &AlarmSettings) -> bool {
        self.save(Group::Alarms, &s.to_bytes())
    }

    pub fn load_can(&mut self) -> CanSettings {
        self.load(Group::Can, CanSettings::from_bytes)
            .unwrap_or_default()
    }

    pub fn save_can(&mut self, s: &CanSettings) -> bool {
        self.save(Group::Can, &s.to_bytes())
    }
}
