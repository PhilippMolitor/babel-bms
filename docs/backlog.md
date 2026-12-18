# Backlog

Later work. Each item has an id (used in commits), a why, and a complexity (S, M, L).

## Web app

- **WEB-4 Start the hotspot from the app (S).** Today only three quick resets start it. A console command (`WIFI on=1`) would let the USB app hand over to a phone.

## Firmware

- **FW-1 Hardware bring-up (M).** Nothing on the ESP32-S3 has run on hardware yet: USB OTG enumeration (HID battery + serial), BLE central to JBD, JK, Daly and ANT, TWAI with an SN65HVD230 against a VESC, the WS2812 LED, the WiFi hotspot next to Bluetooth (coex, heap use), the web server, updates over WiFi and the quick-reset counter, the download-mode restart (does the ROM clear `force_download_boot` after flashing?), settings in flash. Daly: notification size at the S3's MTU (the assembler copes with splits either way). ANT: the current sign (taken from aiobmsble: positive while charging), and whether some firmware wants a login before status reads.
- **FW-2 ESP32-S3 DevKit board (S).** A second row in `xtask/src/firmware.rs` `BOARDS` plus its pins (LED, CAN) and flash size.
- **FW-3 Logs over USB (S).** defmt goes to UART0 (GPIO43) today; the SuperMini's USB is taken by OTG. A log line type on the console would avoid a USB-UART adapter.
- **FW-4 Real USB VID/PID (S).** `0x1209:0x0001` is the pid.codes test pair. Apply for a pid.codes PID before distributing boards.
- **FW-6 Roll back a bad update (L, not planned).** Phil (2026-12-18): skip unless cheap, and it isn't. After an update over WiFi the board boots the new slot even if it crashes; espflash's bootloader has no `CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE`. A crash loop does start the hotspot (three quick resets), so a WiFi update can still fix it, but an automatic fallback to the old slot needs a rollback-enabled bootloader and marking the image valid once the board runs.
- **FW-5 Wired UART BMS link (M).** The nRF52840 build had a JBD UART mode; the S3 port is Bluetooth only. Needs isolation (see `docs/pitfalls.md`).

## Tooling

- **OPS-1 Commit `mise.lock` (S).** Run `mise install` with network access and commit the lock file so CI and hooks use checksummed tools.

## BMS support

- **BMS-1 Seplos V3 and Pace over BLE (M each).** Common in 48 V storage racks. Both are Modbus style with CRC-16/MODBUS on service `0xFFF0`, told apart by name (`SP…B…` / `CSY…`, `PC-…`); see aiobmsble. Only worth it if storage packs are in scope.
- **BMS-2 Legacy ANT protocol (S).** Older ANT boards answer with `AA 55 AA FF` frames instead of `7E A1`. They advertise like the new ones, so today they fail the pairing check.
- **BMS-3 Daly packs over 32 cells (S).** The `0x81` variant reports up to 48 cells, but `bms_core::MAX_CELLS` is 32, so such packs are refused instead of shown with missing cells. Raising `MAX_CELLS` touches HID and CAN encoding.
- **BMS-4 Daly `A5` UART protocol (M).** Pre-"smart BMS" Daly boards speak `A5` frames over UART (ESPHome's built-in `daly_bms`). Belongs with FW-5.
