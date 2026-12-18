//! The USB devices the page asks the browser's port picker for.
//!
//! Web Serial only lists ports that match a filter, so a board that shows up
//! under IDs missing here is invisible: the picker stays empty. The board has
//! two faces:
//! - running BabelBMS: its own USB device (`APP`);
//! - in the ROM download mode, where firmware gets installed (`DOWNLOAD`).
//!   Which USB device the ROM shows depends on how it got there, so every
//!   one of them is listed.
//!
//! The ESP32-C3 has no USB device of its own: running BabelBMS, it shows
//! the same USB-Serial-JTAG port as the ROM download mode (`SHARED`). The
//! page tells the two apart by asking `HELLO`, which only BabelBMS answers.

use serde::Serialize;

/// One USB vendor and product ID, as a Web Serial port filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UsbId {
    pub(crate) usb_vendor_id: u16,
    pub(crate) usb_product_id: u16,
}

const fn id(vendor: u16, product: u16) -> UsbId {
    UsbId {
        usb_vendor_id: vendor,
        usb_product_id: product,
    }
}

/// The board while BabelBMS runs (pid.codes test IDs for now).
pub(crate) const APP: [UsbId; 1] = [id(0x1209, 0x0001)];

/// The chip's own USB-Serial-JTAG port: the ROM download mode on any board,
/// and an ESP32-C3 running BabelBMS (its setup console).
pub(crate) const SHARED: [UsbId; 1] = [id(0x303a, 0x1001)];

/// The board in the ROM download mode, or a USB-UART bridge in front of it.
pub(crate) const DOWNLOAD: [UsbId; 7] = [
    // The ROM on the built-in USB-Serial-JTAG: BOOT held at power-up, or a
    // restart into download mode from BabelBMS ("USB JTAG/serial debug unit").
    id(0x303a, 0x1001),
    // The ROM on the USB-OTG controller: what a restart into download mode
    // from firmware that ran USB-OTG itself (CircuitPython, Arduino, TinyUSB)
    // brings up. esptool-js talks to it as well.
    id(0x303a, 0x0002),
    // USB-UART bridges, as on the DevKitC-1's "UART" connector. The bridge's
    // DTR and RTS lines reset the chip into download mode by themselves.
    id(0x10c4, 0xea60), // Silicon Labs CP210x
    id(0x1a86, 0x7523), // WCH CH340
    id(0x1a86, 0x55d3), // WCH CH343
    id(0x1a86, 0x55d4), // WCH CH9102
    id(0x0403, 0x6001), // FTDI FT232R
];

/// The filters as JSON, for `src/platform.js`.
pub(crate) fn filters_json(ids: &[UsbId]) -> String {
    serde_json::to_string(ids).unwrap_or_else(|_| "[]".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_mode_lists_both_rom_usb_devices() {
        // A board coming from CircuitPython or Arduino shows the ROM on
        // USB-OTG (303A:0002), which the picker used to leave out.
        assert!(DOWNLOAD.contains(&id(0x303a, 0x1001)));
        assert!(DOWNLOAD.contains(&id(0x303a, 0x0002)));
    }

    #[test]
    fn app_and_download_ids_do_not_overlap() {
        // The page tells a running board from one in download mode by its ID.
        assert!(APP.iter().all(|a| !DOWNLOAD.contains(a)));
    }

    #[test]
    fn the_esp32c3_console_is_a_download_mode_id() {
        // Picking an ESP32-C3 running BabelBMS must be possible (the picker
        // lists DOWNLOAD), and the page then asks it HELLO.
        assert!(SHARED.iter().all(|s| DOWNLOAD.contains(s)));
    }

    #[test]
    fn filters_are_web_serial_shaped() {
        assert_eq!(
            filters_json(&APP),
            r#"[{"usbVendorId":4617,"usbProductId":1}]"#
        );
    }
}
