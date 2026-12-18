# Backlog

Later work. Each item has an id (used in commits), a why, and a complexity (S, M, L).

## Tooling

- **OPS-1 Commit `mise.lock` (S).** Run `mise install` with network access and commit the lock file so CI and hooks use checksummed tools.

## Firmware

- **FW-7 Try the ESP32-C3 SuperMini on hardware (M).** The image builds, but nothing has run on a C3 yet. Check that WiFi (hotspot), Bluetooth and the web server fit its heap together, that the setup app tells its console from download mode, that the blue LED lights when GPIO8 is low, and CAN and the wired UART on GPIO4 to GPIO7. If the heap is short, stop the Bluetooth link while the hotspot runs.

## Computer (USB HID)

- **HID-1 Test the battery modes on each OS (M).** Check `OnBattery` (always, only when low, never) on Windows 11, a macOS laptop and desktop, and Linux (GNOME, with `contrib/linux/90-babel-bms.hwdb` installed): what each shows at plug-in, at the warning level and at the shutdown level, and that switching the battery off leaves no battery behind.
- **HID-2 Accessory battery on macOS (M).** macOS types a HID power device whose top-level usage is `0x84:0x06` Peripheral Device as an accessory battery, not a UPS: no "on UPS power" alert, and no UPS shutdown either (which Macs with their own battery skip anyway). Windows' `hidbatt` only takes the UPS collection, so this would be a second descriptor behind a setting. Check how macOS shows it before offering it.
- **HID-3 Get the final USB IDs into UPower's list (S).** Once the board has its own VID/PID, send it to NUT (which generates UPower's `95-upower-hid.hwdb`) so Linux needs no manual step.
