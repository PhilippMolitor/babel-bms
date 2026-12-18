# BabelBMS

Firmware for a small ESP32-S3 board that reads your battery management system (BMS) over Bluetooth and translates it for whatever the pack powers:

- **Computer:** over USB the board is an HID Power Device, so Windows, macOS and Linux show the pack like a built-in battery: percentage, charging, time remaining, low-battery warnings and shutdown.
- **VESC motor controller:** on the CAN bus the board behaves like a VESC BMS, so the controller sees cell voltages, current, temperatures and charge, and can limit current by them.

Supported BMSes, over Bluetooth:

- **JBD** ("Xiaoxiang", Jiabaida, and the many brands built on it) with its Bluetooth module.
- **JK** (Jikong) with the JK02 protocol: firmware 10.x (24S layout) and 11.x or newer (32S layout, including the PB-series). The old JK04 active balancers are not supported.

Every BMS is read into one generic battery state, and every output is made from that state, so adding a BMS or an output touches one crate.

It is plug and play: no addresses or pack settings to enter. Cell count, capacity and temperature probes are read from the BMS. To pick a specific BMS, enter a JBD PIN, set up CAN, watch live data or update the firmware, use the [web app](#web-app) with the board on USB, or the same app served by the board over its own WiFi.

Board: **ESP32-S3 SuperMini** (4 MB flash). The ESP32-S3 DevKit is planned. Wiring: [`docs/wiring.md`](docs/wiring.md).

> Status: the ESP32-S3 firmware builds and its logic is tested on the host, but it has not run on hardware yet (`docs/backlog.md`, FW-1).

## Layout

| Path | What | Builds on |
| --- | --- | --- |
| `crates/bms-core` | The generic battery state everything shares | `no_std`, host-tested |
| `crates/bms-jbd` | JBD frame codec, BLE reassembly and register parsing | `no_std`, host-tested |
| `crates/bms-jk` | JK BLE frame assembly, layout detection and parsing | `no_std`, host-tested on real captures |
| `crates/bms-ble` | Recognising BMSes in BLE advertisements, the stored pairing | `no_std`, host-tested |
| `crates/bms-console` | Setup protocol on the board's USB serial port and WebSocket | `no_std`, host-tested |
| `crates/onboard-web` | On-board web UI: asset bundle format, WiFi update checks, captive DNS, quick-reset counter | `no_std`, host-tested |
| `crates/hid-power` | HID Power Device report descriptor and reports | `no_std`, host-tested |
| `crates/vesc-can` | VESC BMS telemetry on CAN from the battery state, CAN settings | `no_std`, host-tested against a port of VESC's decoder |
| `firmware/esp32s3` | Embassy firmware: BLE central, USB HID + serial, TWAI, WiFi hotspot + web server | own workspace, `esp` toolchain |
| `tools/web` | Leptos web app on GitHub Pages: set up the board, install firmware | own workspace, wasm, Trunk |
| `xtask` | Gates (`fix`, `check`, `ci`), firmware build, flash, images, releases | host |

## Development

```sh
mise install            # pinned tools and git hooks (mise.toml)
cargo xtask setup       # Xtensa Rust toolchain and linker for the firmware (espup)
cargo xtask check       # fast gate; runs before every commit
cargo xtask ci          # full gate; runs before every push and in CI
cargo xtask flash       # build and flash a board in download mode
cd tools/web && trunk serve   # the web app on http://localhost:8080
```

More commands and the rules for contributors are in [`AGENTS.md`](AGENTS.md).

## Installing the firmware

No programmer is needed: the ESP32-S3 has a USB download mode in ROM.

1. Open the [web app](https://philippmolitor.github.io/babel-bms/) in Chrome or Edge.
2. New board: hold **BOOT**, plug the board in (or press RESET while holding BOOT), release BOOT.
   A board that already runs BabelBMS: connect it and click "Update this board".
3. Click "Install…" and pick "USB JTAG/serial debug unit". The app writes the image and restarts the board.

Pairing and CAN settings stay on the board across updates. From a terminal, `cargo xtask flash` does the same with espflash.

Logs (`defmt`) go to UART0 on GPIO43 at 115200 baud: `espflash monitor --log-format defmt` with a USB-UART adapter.

## Pairing with the BMS

1. Plug the board into the PC. The LED blinks blue while it looks for a BMS.
2. It scans for about 8 seconds, then tries the JBD and JK BMSes it found, closest first, ignoring anything weaker than -85 dBm. The first one that answers with valid data is saved.
3. From then on it connects straight to that BMS on every boot (yellow while connecting, green while data flows).

Things to know:

- A BMS accepts one Bluetooth connection. Close the phone app while the board pairs or runs.
- To pair with a different BMS, hold **BOOT** for 3 seconds, or use the web app.
- If the BMS disappears, the battery reads as absent after 30 s, CAN telemetry stops after 5 s, and the board keeps reconnecting.
- Password-protected JBD modules are unlocked with the PIN saved in the web app, else the factory PINs `123456`, `123123` and `000000`. JK BMSes need no PIN.

## VESC CAN

Wire an SN65HVD230 transceiver to GPIO4/GPIO5 and the VESC's CANH/CANL ([`docs/wiring.md`](docs/wiring.md)). The board sends the VESC BMS packets (`CAN_PACKET_BMS_*`: pack and cell voltages, current, Ah/Wh counters, balancing, temperatures, SOC/SOH and charge state) and answers pings, so VESC Tool lists it as a BMS.

Defaults: on, node ID 10, 500 kbit/s, 10 updates per second. The web app changes them and shows the bus state (sending, no acknowledgement, bus-off), the VESCs heard and a node ID conflict.

## Web app

The board shows up as a USB serial port ("BabelBMS Battery") next to the battery. The web app (`tools/web`, on GitHub Pages) talks to it from Chrome or Edge (Web Serial):

- **Pair:** the board scans for JBD and JK BMSes and lists them; pick yours, optionally with its JBD PIN. The pairing is saved only if the BMS answered.
- **VESC CAN:** on/off, node ID, bitrate, update rate, and the live bus state.
- **Live data:** charge, voltage, current, power, capacity, time to full or empty, cell voltages with their spread, temperatures and whether charging and discharging are allowed.
- **Firmware:** the board's version next to the latest release, and installing (above).

![The web app with a board connected](docs/images/web-app.png)

### On the board, over WiFi

No computer, or no Chrome? Press the board's **RESET** button three times in a row, each within 3 seconds of the last. The board keeps working as usual and also opens an open WiFi network **BabelBMS-1A2B** (the last four characters differ per board), and the LED flashes cyan. Join it with a phone or laptop: it offers to open the setup page, or go to <http://192.168.4.1/>. The page is the same app, built into the firmware image, talking to the board over a WebSocket, in any browser.

- Pairing, CAN and live data work as over USB.
- **Firmware:** with internet on the side (mobile data), pick a release; otherwise download `babel-bms-esp32s3-supermini.bin` beforehand and pick the file. It is the same file the USB install writes. The board writes the new firmware into its second app slot and the web app into its `web` partition, checks both, switches over and restarts with the hotspot on. A file for another board or another flash layout is refused, and the old firmware stays.
- The hotspot switches off after 10 minutes with no device joined, and at the next normal start.
- It is open by default. The app's **WiFi hotspot** panel (over USB or WiFi) renames it and sets a WPA2 password; that applies from its next start.

If the web app in flash is missing or damaged, the board serves a small built-in page that only installs a firmware file.

### Protocol

The protocol is plain text lines (`crates/bms-console`), so a serial terminal works too: `HELLO`, `STATUS`, `SCAN`, `PAIR kind=jbd addr=A4:C1:37:12:34:56 rnd=0 pin=123456`, `FORGET`, `WATCH on=1`, `CAN on=1 id=10 kbps=500 hz=10`, `WIFI name=Garage%20pack pass=secret123`, `BOOTLOADER`.

## Releases

Pushing a tag `vX.Y.Z` builds every board's image (`cargo xtask dist`, with the tag as the firmware version), attaches `babel-bms-<board>.bin` and `index.json` (the firmware list the web app reads) to a GitHub Release, then starts the Pages workflow on `main`. That build downloads the latest stable release's files into the site as they are (browsers can't download release assets from another site) and redeploys the web app. Pre-releases (`vX.Y.Z-rc.N`) stay on GitHub and are not offered on the site.

One-time setup: **Settings → Pages → Source: GitHub Actions**.
