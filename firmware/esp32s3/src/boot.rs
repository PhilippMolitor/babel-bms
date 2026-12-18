//! Restarting into the ESP32-S3 ROM's download mode, for firmware updates
//! from the setup app (esptool over Web Serial).
//!
//! The ROM serves download mode on the built-in USB-Serial-JTAG port, but
//! this firmware has switched the USB PHY to the USB-OTG controller (for the
//! HID battery). So hand the PHY back to USB-Serial-JTAG first, then ask the
//! ROM to stay in download mode on the next boot, as Arduino-ESP32 and
//! TinyUSB do for their "reset into bootloader".

use esp_hal::peripherals::{LPWR, USB_DEVICE};

pub fn restart_into_download_mode() -> ! {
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
    // Kept across the reset: boot into the ROM's download mode.
    LPWR::regs()
        .option1()
        .modify(|_, w| w.force_download_boot().set_bit());
    esp_hal::system::software_reset()
}
