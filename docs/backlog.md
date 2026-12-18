# Backlog

Later work. Each item has an id (used in commits), a why, and a complexity (S, M, L).

## Tooling

- **OPS-1 Commit `mise.lock` (S).** Run `mise install` with network access and commit the lock file so CI and hooks use checksummed tools.

## Computer (USB HID)

- **HID-2 Accessory battery on macOS (M).** macOS types a HID power device whose top-level usage is `0x84:0x06` Peripheral Device as an accessory battery, not a UPS: no "on UPS power" alert, and no UPS shutdown either (which Macs with their own battery skip anyway). Windows' `hidbatt` only takes the UPS collection, so this would be a second descriptor behind a setting. Check how macOS shows it before offering it.
- **HID-3 Get the final USB IDs into UPower's list (S).** Once the board has its own VID/PID, send it to NUT (which generates UPower's `95-upower-hid.hwdb`) so Linux needs no manual step.

## BMS

- **BMS-1 Try the FET switches on real BMSes (S).** The charge and discharge writes (`FET`) follow syssi's ESPHome components and dbus-serialbattery, with no capture from our own hardware. Check each BMS family that the switch takes, that JBD's ack arrives, and that JK keeps streaming cell info after a write; then wait for the ack instead of the next reading where a BMS sends one.
