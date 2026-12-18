# Backlog

Later work. Each item has an id (used in commits), a why, and a complexity (S, M, L).

## Web app

- **WEB-1 On-board web UI over a WiFi hotspot (L).** Phil wants the same web app served by the board: a quick triple reset starts an access point, the page talks to the board over a WebSocket with the same line protocol (`tools/web/src/platform.js` already hides the link behind one shape). Config and firmware updates must both work there: updates write the other OTA slot (`partitions.csv` already has two) and switch `otadata`. The `web` partition is reserved for the page's assets.
- **WEB-2 Visual revamp (M).** The web app works but looks technical. Make it look like a finished product: layout, type, states, live data presentation.

## Firmware

- **FW-1 Hardware bring-up (M).** Nothing on the ESP32-S3 has run on hardware yet: USB OTG enumeration (HID battery + serial), BLE central to JBD and JK, TWAI with an SN65HVD230 against a VESC, the WS2812 LED, the download-mode restart (does the ROM clear `force_download_boot` after flashing?), settings in flash.
- **FW-2 ESP32-S3 DevKit board (S).** A second row in `xtask/src/firmware.rs` `BOARDS` plus its pins (LED, CAN) and flash size.
- **FW-3 Logs over USB (S).** defmt goes to UART0 (GPIO43) today; the SuperMini's USB is taken by OTG. A log line type on the console would avoid a USB-UART adapter.
- **FW-4 Real USB VID/PID (S).** `0x1209:0x0001` is the pid.codes test pair. Apply for a pid.codes PID before distributing boards.
- **FW-5 Wired UART BMS link (M).** The nRF52840 build had a JBD UART mode; the S3 port is Bluetooth only. Needs isolation (see `docs/pitfalls.md`).

## Tooling

- **OPS-1 Commit `mise.lock` (S).** Run `mise install` with network access and commit the lock file so CI and hooks use checksummed tools.
