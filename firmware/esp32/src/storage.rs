//! The flash: settings, the quick-reset counter, and the partitions the
//! on-board web UI reads (`web`) and updates write (the other app slot).
//!
//! Settings (the paired BMS, the pins, the CAN, hotspot, home WiFi, MQTT, network
//! UPS, link, battery, Bluetooth passthrough, Home Assistant, display and alarm
//! settings) live in the `nvs` data
//! partition (`partitions.csv`: 64 KiB at the end of flash), one 4 KiB sector
//! each, in our own format rather than ESP-IDF's NVS. Updates over USB write
//! from offset 0 up to the end of the `web` partition, and updates over WiFi
//! write only the other app slot and `web`, so both keep the settings. The
//! records carry their own checksum; erased or foreign data reads as "nothing
//! saved".

use crate::log::{info, warn};
use bms_alarms::Settings as AlarmSettings;
use bms_ble::Pairing;
use bms_ble::relay::RelaySettings;
use bms_console::Pins;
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
use onboard_web::{SECTOR as SECTOR_LEN, boots, words};

/// The settings store, shared by the BLE, CAN and console tasks.
pub static STORAGE: Mutex<CriticalSectionRawMutex, Option<Storage>> = Mutex::new(None);

const SECTOR: u32 = 4096;

pub struct Storage {
    flash: Flash<'static, esp_hal::Blocking>,
    nvs: Option<PartitionEntry>,
    web: Option<PartitionEntry>,
}

#[derive(Clone, Copy)]
enum Record {
    Pairing = 0,
    Can = 1,
    /// Quick-reset counter (`onboard_web::boots`).
    Boots = 2,
    /// The hotspot's name and password.
    Hotspot = 3,
    /// Bluetooth or wired UART, and the UART protocol.
    Link = 4,
    /// What the computer is told (`hid_power::Settings`). Unused on the
    /// ESP32-C3, which has no USB battery; the sector stays reserved.
    #[cfg_attr(
        not(feature = "esp32s3"),
        allow(dead_code, reason = "no USB battery on the ESP32-C3")
    )]
    Hid = 5,
    /// The Bluetooth passthrough for phone apps (`bms_ble::relay`).
    Relay = 6,
    /// Which feature uses which pins (`board_pins::Pins`).
    Pins = 7,
    /// Which display is connected (`bms_display::panel`).
    Panel = 8,
    /// What the display shows (`bms_display::Layout`).
    Layout = 9,
    /// The MQTT broker (`mqtt_out::Settings`).
    Mqtt = 10,
    /// The network UPS, with the settings of the USB battery.
    Nut = 11,
    /// The home WiFi network (`onboard_web::home`).
    Home = 12,
    /// The Home Assistant broadcast (`bthome`).
    Bthome = 13,
    /// The alarm rules (`bms_alarms::Settings`).
    Alarms = 14,
}

/// Sectors in `nvs`, on every board (`partitions.csv`).
const SECTORS: u32 = 16;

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
        Self { flash, nvs, web }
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
        // Records have any length, flash takes only whole words.
        let (whole, last) = words::split(data);
        let Some(mut region) = self.region() else {
            warn!("flash write failed: no nvs partition");
            return false;
        };
        let result = region
            .erase(addr, addr + SECTOR)
            .and_then(|()| region.write(addr, whole))
            .and_then(|()| match last {
                Some(word) => region.write(addr + whole.len() as u32, &word),
                None => Ok(()),
            });
        if let Err(e) = result {
            warn!("flash write failed: {}", e);
        }
        result.is_ok()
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

    /// Returns the quick boots before this one (`onboard_web::boots`) and,
    /// with `mark`, counts this boot towards the quick resets. A boot
    /// without a mark writes nothing: in a crash loop the marks, and the
    /// erase that clears them once a boot lasts, would wear the sector out.
    pub fn count_boot(&mut self, mark: bool) -> usize {
        let Some(record) = self.read::<{ boots::LEN }>(Record::Boots) else {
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
                let addr = Record::Boots as u32 * SECTOR + word as u32;
                if !self.region().is_some_and(|mut r| r.write(addr, &w).is_ok()) {
                    warn!("boot counter write failed");
                }
            }
            // Full or damaged: start over.
            None => self.erase(Record::Boots),
        }
        before
    }

    /// Clears the quick-reset counter (the boot lasted long enough).
    pub fn clear_boots(&mut self) {
        if self
            .read::<{ boots::LEN }>(Record::Boots)
            .is_some_and(|r| r.iter().any(|&b| b != 0xFF))
        {
            self.erase(Record::Boots);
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
        if !self.write(Record::Boots, &word) {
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

    /// The pins, for this start-up. A board with none saved has every
    /// feature off, and so has one whose record is damaged.
    pub fn load_pins(&mut self) -> Pins {
        let Some(record) = self.read::<{ Pins::LEN }>(Record::Pins) else {
            return Pins::default();
        };
        if let Some(pins) = Pins::from_bytes(&record) {
            return pins;
        }
        if Pins::is_record(&record) {
            warn!("the saved pins are damaged: every feature is off");
        }
        Pins::default()
    }

    pub fn save_pins(&mut self, p: &Pins) -> bool {
        let bytes = p.to_bytes();
        if self.read(Record::Pins) == Some(bytes) {
            return true;
        }
        let ok = self.write(Record::Pins, &bytes);
        if ok {
            info!("pins saved");
        }
        ok
    }

    pub fn load_hotspot(&mut self) -> HotspotSettings {
        self.read::<{ HotspotSettings::LEN }>(Record::Hotspot)
            .and_then(|b| HotspotSettings::from_bytes(&b))
            .unwrap_or_default()
    }

    pub fn save_hotspot(&mut self, s: &HotspotSettings) -> bool {
        if self.load_hotspot() == *s {
            return true;
        }
        let ok = self.write(Record::Hotspot, &s.to_bytes());
        if ok {
            info!("hotspot settings saved");
        }
        ok
    }

    pub fn load_home(&mut self) -> HomeSettings {
        self.read::<{ HomeSettings::LEN }>(Record::Home)
            .and_then(|b| HomeSettings::from_bytes(&b))
            .unwrap_or_default()
    }

    pub fn save_home(&mut self, s: &HomeSettings) -> bool {
        if self.load_home() == *s {
            return true;
        }
        let ok = self.write(Record::Home, &s.to_bytes());
        if ok {
            info!("home WiFi settings saved");
        }
        ok
    }

    pub fn load_bthome(&mut self) -> BthomeSettings {
        self.read::<{ BthomeSettings::LEN }>(Record::Bthome)
            .and_then(|b| BthomeSettings::from_bytes(&b))
            .unwrap_or_default()
    }

    pub fn save_bthome(&mut self, s: &BthomeSettings) -> bool {
        self.load_bthome() == *s || self.write(Record::Bthome, &s.to_bytes())
    }

    pub fn load_mqtt(&mut self) -> MqttSettings {
        self.read::<{ MqttSettings::LEN }>(Record::Mqtt)
            .and_then(|b| MqttSettings::from_bytes(&b))
            .unwrap_or_default()
    }

    pub fn save_mqtt(&mut self, s: &MqttSettings) -> bool {
        if self.load_mqtt() == *s {
            return true;
        }
        let ok = self.write(Record::Mqtt, &s.to_bytes());
        if ok {
            info!("MQTT settings saved");
        }
        ok
    }

    pub fn load_nut(&mut self) -> NutSettings {
        self.read::<{ NutSettings::LEN }>(Record::Nut)
            .and_then(|b| NutSettings::from_bytes(&b))
            .unwrap_or_default()
    }

    pub fn save_nut(&mut self, s: &NutSettings) -> bool {
        if self.load_nut() == *s {
            return true;
        }
        let ok = self.write(Record::Nut, &s.to_bytes());
        if ok {
            info!("network UPS settings saved");
        }
        ok
    }

    pub fn load_link(&mut self) -> LinkSettings {
        self.read::<{ LinkSettings::LEN }>(Record::Link)
            .and_then(|b| LinkSettings::from_bytes(&b))
            .unwrap_or_default()
    }

    pub fn save_link(&mut self, s: &LinkSettings) -> bool {
        if self.load_link() == *s {
            return true;
        }
        let ok = self.write(Record::Link, &s.to_bytes());
        if ok {
            info!("link settings saved");
        }
        ok
    }

    #[cfg(feature = "esp32s3")]
    pub fn load_hid(&mut self) -> HidSettings {
        self.read::<{ HidSettings::LEN }>(Record::Hid)
            .and_then(|b| HidSettings::from_bytes(&b))
            .unwrap_or_default()
    }

    #[cfg(feature = "esp32s3")]
    pub fn save_hid(&mut self, s: &HidSettings) -> bool {
        if self.load_hid() == *s {
            return true;
        }
        let ok = self.write(Record::Hid, &s.to_bytes());
        if ok {
            info!("battery settings saved");
        }
        ok
    }

    pub fn load_relay(&mut self) -> RelaySettings {
        self.read::<{ RelaySettings::LEN }>(Record::Relay)
            .and_then(|b| RelaySettings::from_bytes(&b))
            .unwrap_or_default()
    }

    pub fn save_relay(&mut self, s: &RelaySettings) -> bool {
        if self.load_relay() == *s {
            return true;
        }
        let ok = self.write(Record::Relay, &s.to_bytes());
        if ok {
            info!("passthrough settings saved");
        }
        ok
    }

    pub fn load_panel(&mut self) -> PanelSettings {
        self.read::<{ PanelSettings::LEN }>(Record::Panel)
            .and_then(|b| PanelSettings::from_bytes(&b))
            .unwrap_or_default()
    }

    pub fn save_panel(&mut self, s: &PanelSettings) -> bool {
        if self.load_panel() == *s {
            return true;
        }
        let ok = self.write(Record::Panel, &s.to_bytes());
        if ok {
            info!("display settings saved");
        }
        ok
    }

    /// The saved layout, if it was made for a screen of this size.
    #[allow(
        clippy::large_stack_frames,
        reason = "a layout is 1.5 KiB; read only at start-up and from the setup app"
    )]
    #[inline(never)]
    pub fn load_layout(&mut self, size: (u16, u16)) -> Option<DisplayLayout> {
        let b = self.read::<{ DisplayLayout::LEN }>(Record::Layout)?;
        DisplayLayout::from_bytes(&b, size)
    }

    #[allow(
        clippy::large_stack_frames,
        reason = "a layout is 1.5 KiB; written only from the setup app"
    )]
    #[inline(never)]
    pub fn save_layout(&mut self, layout: &DisplayLayout, size: (u16, u16)) -> bool {
        let ok = self.write(Record::Layout, &layout.to_bytes(size));
        if ok {
            info!("display layout saved");
        }
        ok
    }

    pub fn load_alarms(&mut self) -> AlarmSettings {
        self.read::<{ AlarmSettings::LEN }>(Record::Alarms)
            .and_then(|b| AlarmSettings::from_bytes(&b))
            .unwrap_or_default()
    }

    pub fn save_alarms(&mut self, s: &AlarmSettings) -> bool {
        if self.load_alarms() == *s {
            return true;
        }
        let ok = self.write(Record::Alarms, &s.to_bytes());
        if ok {
            info!("alarms saved");
        }
        ok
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
