# Backlog

Later work. Each item has an id (used in commits), a why, and a complexity (S, M, L).

## Bluetooth

- **BLE-2 Copy the BMS's manufacturer data into the stand-in's advertisement (S).** Apps that pick devices by manufacturer data rather than service UUID or name (possibly JK's) won't list the stand-in. The board would keep the BMS's advertisement from discovery and reuse that field, if real apps turn out to need it.
- **BLE-3 Drop the vendored TrouBLE (S).** `firmware/esp32/vendor/trouble-host` is TrouBLE 0.7.0 with the connection parameter fix of embassy-rs/trouble#731, without which a JK BMS drops the link every 30 s. Once esp-radio speaks the bt-hci of a TrouBLE release that has the fix, move to that release and delete the folder and its `[patch.crates-io]`.
- **BLE-4 Phone app passthrough for a wired Daly (M).** Only a wired JBD gets a stand-in. The UART link reads a Daly with its older `A5` frames, while the board speaks another protocol (`D2`) to a Daly over Bluetooth, so what Daly's app sends would probably need translating. Needs a capture of the app and a check whether the wired port answers `D2` frames as well.

## BMS controls

- **CTL-1 Balancer switch for JBD, ANT and Daly (M).** The setup app's balancing switch shows only for JK, and a switch or button for balancing on a pin works only with it, the one BMS here that reports its balancer switch and takes a plain write for it (register `0x1F`, state in the settings frame). JBD keeps it in the function configuration register (`0x2D`), written only in factory mode, which some firmware answers by dropping the FETs. ANT's "balancer" write (`0x000D`/`0x000E`) reads back only as balancing being active, so the app couldn't tell the switch from the balancer being idle. Daly's protocols here have no known balancer write. Each needs captures from a real BMS first.

## Computer (USB HID)

- **HID-2 Accessory battery on macOS (M).** macOS types a HID power device whose top-level usage is `0x84:0x06` Peripheral Device as an accessory battery, not a UPS: no "on UPS power" alert, and no UPS shutdown either (which Macs with their own battery skip anyway). Windows' `hidbatt` only takes the UPS collection, so this would be a second descriptor behind a setting. Check how macOS shows it before offering it.
- **HID-4 Own USB product ID and a serial number per board (S).** The firmware uses pid.codes' test pair `1209:0001`, which is not meant for distribution, and reports the serial number `0001` on every board, so two boards on one computer can't be told apart. pid.codes gives IDs only to projects under a recognized open source license; Espressif gives them to devices built on its chips (`espressif/usb-pids`). The serial number can come from the chip's MAC address. USB IDs are a stop-and-ask item (`AGENTS.md`).
- **HID-3 Get the final USB IDs into UPower's list (S).** Once the board has its own VID/PID (`HID-4`), send it to NUT (which generates UPower's `95-upower-hid.hwdb`) so Linux needs no manual step.

## Web app

- **WEB-1 Make the settings backup smaller (M).** Reading and writing TOML adds about 160 KB to the packed web app, which leaves about 59 KB free in the board's `web` partition (0xE0000 bytes). Most of it is the code serde derives for each table of `tools/web/src/backup/file.rs`; a table-driven reader and writer would need less.
