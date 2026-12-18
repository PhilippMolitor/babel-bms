# Backlog

Later work. Each item has an id (used in commits), a why, and a complexity (S, M, L).

## Firmware

- **FW-2 ESP32-S3 DevKit board (S).** A second row in `xtask/src/firmware.rs` `BOARDS` plus its pins (LED, CAN) and flash size.
- **FW-3 Logs in the setup app (S).** defmt goes to UART0 (GPIO43) today; the SuperMini's USB is taken by OTG. A log line type on the console would show logs in the app, over USB and on the WiFi page, without a USB-UART adapter.

## Tooling

- **OPS-1 Commit `mise.lock` (S).** Run `mise install` with network access and commit the lock file so CI and hooks use checksummed tools.
