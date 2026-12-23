//! Restarts: with new settings, and into the ROM's download mode for
//! firmware updates from the setup app (esptool over Web Serial).
//!
//! The ROM serves download mode on the built-in USB-Serial-JTAG port. On
//! the ESP32-S3 this firmware has switched the USB PHY to the USB-OTG
//! controller (for the HID battery), so it hands the PHY back to
//! USB-Serial-JTAG first. Then it asks the ROM to stay in download mode on
//! the next boot, as Arduino-ESP32 and TinyUSB do for their "reset into
//! bootloader". The ESP32-C3 never leaves USB-Serial-JTAG.

use embassy_time::Timer;
use esp_hal::peripherals::LPWR;

/// Restarts to apply a setting read only at start-up. The setup app
/// reconnects by itself.
pub async fn restart_for_settings() -> ! {
    // Over WiFi the browser waits for the board on its hotspot.
    if crate::wifi::on()
        && let Some(s) = crate::storage::STORAGE.lock().await.as_mut()
    {
        s.arm_hotspot();
    }
    // Let the reply reach the app.
    Timer::after_millis(500).await;
    esp_hal::system::software_reset()
}

pub fn restart_into_download_mode() -> ! {
    // The ROM feeds no watchdog while it waits for the installer.
    crate::watchdog::stop();
    #[cfg(feature = "esp32s3")]
    {
        use esp_hal::peripherals::USB_DEVICE;
        // Back to the internal USB-Serial-JTAG on the internal PHY.
        LPWR::regs().usb_conf().modify(|_, w| {
            w.sw_hw_usb_phy_sel().clear_bit();
            w.sw_usb_phy_sel().clear_bit();
            w.usb_pad_enable().clear_bit()
        });
        USB_DEVICE::regs().conf0().modify(|_, w| {
            w.phy_sel().clear_bit();
            w.usb_pad_enable().set_bit()
        });
    }
    // Kept across the reset: boot into the ROM's download mode.
    LPWR::regs()
        .option1()
        .modify(|_, w| w.force_download_boot().set_bit());
    esp_hal::system::software_reset()
}
