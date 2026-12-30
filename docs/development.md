# Development

How the code is laid out, how to build and flash it, and how releases work. How to contribute is in [`CONTRIBUTING.md`](../CONTRIBUTING.md), the rules for the code are in [`AGENTS.md`](../AGENTS.md).

## Layout

Every BMS is read into one generic battery state (`bms-core`), and every output is made from that state, so adding a BMS or an output touches one crate plus the wiring in the firmware.

| Path | What | Builds on |
| --- | --- | --- |
| `crates/bms-core` | The generic battery state everything shares | `no_std`, host-tested |
| `crates/checked-bytes` | Reads and writes on byte buffers that return `None` instead of panicking, the checksums and the text cleaner more than one BMS protocol uses. With its `garbage` feature: hostile input for the tests of the other crates | `no_std`, host-tested |
| `crates/board-pins` | Every board's pins and what each can do, the parts built into it, which feature uses which pin (`Pins`, saved in flash and sent as `PINS`), conflict checks and suggestions. Shared by the firmware and the setup app | `no_std`, host-tested |
| `crates/bms-switches` | The switches and buttons on pins that switch the BMS: debouncing, and when a flip or press counts | `no_std`, host-tested |
| `crates/bms-alarms` | Alarms: the rules (saved in flash and sent as `ALARMS`), when one starts and ends, and what the buzzer and the alarm output do meanwhile | `no_std`, host-tested |
| `crates/status-light` | The status light: which kinds of LED there are and the patterns they all show | `no_std`, host-tested |
| `crates/bms-jbd` | JBD frame codec, BLE reassembly, register parsing, and the PIN handshake from both sides (unlocking a module, answering an app) | `no_std`, host-tested |
| `crates/bms-jk` | JK BLE frame assembly, layout detection and parsing | `no_std`, host-tested on real captures |
| `crates/bms-daly` | Daly BLE (Modbus style) frames, D2 and 0x81 variants; the older `A5` UART protocol (`a5`) | `no_std`, host-tested (BLE on real captures, `A5` on frames built from the documented layout) |
| `crates/bms-ant` | ANT BLE frames (2021+ protocol) | `no_std`, host-tested on real captures |
| `crates/bms-uart` | The wired UART link: link settings (Bluetooth or UART, protocol), the poll cycle for JBD and Daly `A5`, and a phone app's requests to a wired JBD (`app`) | `no_std`, host-tested |
| `crates/bms-ble` | Recognising BMSes in BLE advertisements, the stored pairing, the rules a live link follows (when to give up, PIN order), the phone app passthrough (`relay`: its settings, advertisement and what crosses) | `no_std`, host-tested |
| `crates/bms-console` | Setup protocol on the board's USB serial port and WebSocket | `no_std`, host-tested |
| `crates/onboard-web` | WiFi and on-board web UI: hotspot and home network settings, asset bundle format, update checks, captive DNS, `.local` name, request checks, quick-reset counter | `no_std`, host-tested |
| `crates/settings-store` | The settings in flash, on `sequential-storage`: one record for each group, safe against a power cut during a save, and the list of groups that were lost | `no_std`, host-tested on a flash that loses power at every step of a save |
| `crates/bthome` | The battery as BTHome v2 broadcasts for Home Assistant: packets, encryption, the packet counter, settings | `no_std`, host-tested on the published encryption example and packets read by Home Assistant's own parser |
| `crates/dronecan-battery` | The battery state as a DroneCAN smart battery for autopilots | `no_std`, host-tested against frames from pydronecan, DroneCAN's own encoder |
| `crates/hid-power` | HID Power Device report descriptor, reports, and the computer-side settings (when to claim battery power) | `no_std`, host-tested |
| `crates/can-bus` | What every CAN output shares: the frame, the choice of protocol, the CAN settings with an inverter's limits | `no_std`, host-tested |
| `crates/inverter-can` | The battery state as a Pylontech low voltage battery for solar inverters | `no_std`, host-tested on frames worked out by hand from Pylontech's document |
| `crates/vesc-can` | VESC BMS telemetry on CAN from the battery state | `no_std`, host-tested against a port of VESC's decoder |
| `crates/mqtt-out` | The battery state for an MQTT broker: the packets of an MQTT 3.1.1 client, the readings as JSON, Home Assistant's discovery, the broker settings | `no_std`, host-tested |
| `crates/nut-server` | The battery state as a UPS on the network: the server side of the NUT protocol | `no_std`, host-tested |
| `crates/bms-display` | Displays: the layout and its blocks, drawing for OLEDs and LCDs, graphs, default layouts, and the panels with their start-up commands. Drawn on the board and in the setup app's preview | `no_std`, host-tested |
| `firmware/esp32` | Embassy firmware: BLE central, the passthrough's stand-in peripheral and the Home Assistant broadcast, wired UART poller, USB HID + serial, TWAI, WiFi hotspot and home network + web server, MQTT client, NUT server | own workspace, `esp` toolchain |
| `tools/web` | Leptos setup app on GitHub Pages (babel-bms.molitor.dev) and on the board | own workspace, wasm, Trunk |
| `xtask` | Gates (`fix`, `check`, `ci`), firmware build, flash, images, releases | host |

Every output shows the same current and power: the BMS's latest reading, never smoothed. What needs a steadier value takes a named one that `bms_core::Tracker` works out once for all of them, from every reading:

| Value | From | Used for |
| --- | --- | --- |
| `BatteryState::flow` | a change of direction counts once it has lasted 3 s | charging or discharging, everywhere |
| `averages.current_ma` | the last minute, or since the direction changed | time to empty and to full |
| `averages.voltage_mv` | the last minute | the energy left on a display |
| `averages.power_10s_mw` | the last 10 s | DroneCAN's average power |
| `PowerTotal` | the time since the last message | MQTT's `power_average` |

Alarms and protections use the latest reading. A block on a display can smooth its own value; that is off unless someone sets it.

Bytes from outside never crash the board (hard rule 1), and two things hold the code to it:

- `b[i]` and `b[a..b]` don't pass the gate in the crates, the firmware or the setup app (`clippy::indexing_slicing`). Read with `get`, slice patterns, `first_chunk` or `checked_bytes::ReadBytes`, and pass a missing byte on with `?`. Tests may index.
- Every crate that reads bytes or text from outside has a `garbage_never_panics` test: `checked_bytes::garbage::feed` hands it its valid frames cut short, with every bit flipped and mixed with noise. Every output has a test on `bms_core::garbage::states`, battery states with each number at the ends of its range. The lint doesn't see arithmetic, and these tests run with overflow checks: a new parser or output gets the same test.

## Building

```sh
mise install            # pinned tools and git hooks (mise.toml)
cargo xtask setup       # Xtensa Rust toolchain and linker for the firmware (espup; also builds the C3)
cargo xtask check       # fast gate; runs before every commit
cargo xtask ci          # full gate; runs before every push and in CI
cargo xtask flash       # build and flash a board in download mode (espflash)
cargo xtask flash --board esp32s3-zero      # the Waveshare ESP32-S3-Zero
cargo xtask flash --board esp32s3-lcd-147   # the Waveshare ESP32-S3-LCD-1.47
cargo xtask flash --board esp32s3-devkitc   # the same for the DevKitC-1
cargo xtask flash --board esp32c3-supermini # the ESP32-C3 SuperMini
cd tools/web && trunk serve --features site   # the setup app on http://localhost:8080
```

The full command list is in [`AGENTS.md`](../AGENTS.md#commands).

## Flashing and logs

The ESP32-S3 and ESP32-C3 have a USB download mode in ROM, so no programmer is needed. Hold **BOOT** while plugging in (or press RESET while holding BOOT). A board already running BabelBMS can be sent there by the setup app ("Update this board") or the console `BOOTLOADER` command.

`cargo xtask flash` writes the firmware with espflash. `cargo xtask image` builds the one merged image the setup app writes at offset 0. Settings live at the end of flash (`firmware/esp32/partitions.csv`), so updates keep them. A new group of settings is a `Group` in `crates/settings-store` and its load and save in `storage.rs`. When a record's format changes, change its first bytes too: the board then lists that group as lost (`LOST`) and the setup app asks for it again.

The setup app shows the firmware log on its Log page under "Device log", over USB and over WiFi (the page's "Messages" view lists the raw protocol lines and the installer's output): the board keeps its latest 40 lines and streams new ones to every link that sent `LOG on=1` (`firmware/esp32/src/log.rs`). Log with `crate::log::{info, warn, error}`, which take `core::fmt` arguments and also write to defmt. `defmt::debug!` stays on UART only, so command echoes with PINs never reach a page.

The full defmt log, debug lines included, goes out on a UART pin once **Debug log on a pin** is set up on the setup app's Log page (suggested: GPIO43, GPIO21 on the ESP32-C3), at 115200 baud: `espflash monitor --log-format defmt` with a USB-UART adapter. The DevKitC-1 has that adapter on board, on GPIO43: with that pin its port marked UART carries the logs, the port marked USB the battery and setup port.

The RTC watchdog restarts the board 10 s after the firmware stops running (`firmware/esp32/src/watchdog.rs`): after a panic, which prints its backtrace to the log pin and then loops, or when a task never yields. The next start logs "restarted by the watchdog", so the setup app's Log page shows that it happened. Such a restart doesn't count towards the three quick resets. Nothing here notices one task waiting forever while the others run; that is what the stale-data limits are for (`STALE_AFTER` in `main.rs`, `FRESH` in `can.rs`).

## Boards

| Board | `--board` | Chip | Flash | LED |
| --- | --- | --- | --- | --- |
| ESP32-S3 SuperMini | `esp32s3-supermini` (default) | ESP32-S3 | 4 MB | WS2812, GPIO48 |
| Waveshare ESP32-S3-Zero | `esp32s3-zero` | ESP32-S3 | 4 MB | WS2812 that takes red first, GPIO21 |
| Waveshare ESP32-S3-LCD-1.47 | `esp32s3-lcd-147` | ESP32-S3 | 16 MB | WS2812 that takes red first, GPIO38 |
| ESP32-S3-DevKitC-1 v1.1 | `esp32s3-devkitc` | ESP32-S3 | 8 MB or more | WS2812, GPIO38 |
| ESP32-C3 SuperMini | `esp32c3-supermini` | ESP32-C3 | 4 MB | plain blue, GPIO8, lit when low |

Each board is a Cargo feature of the firmware (`board-supermini`, `board-s3-zero`, `board-s3-lcd-147`, `board-devkitc`, `board-c3-supermini`) that also picks its chip (`esp32s3`, `esp32c3`); `firmware/esp32/src/board.rs` picks its pin table from `crates/board-pins` (name, pads, LED), and xtask builds it for the chip's Rust target (`xtensa-esp32s3-none-elf`, `riscv32imc-unknown-none-elf`). A new board also needs a pin table there; an xtask test checks that each one has it.

### The status light

What the light shows is one table in `crates/status-light`, the same for every board ([for users](wiring.md#status-led)). A pattern has to be recognizable by its rhythm alone, because a single-color LED shows only that; a test compares them. A new state gets a rhythm and a color of its own there, and a line in `docs/wiring.md`.

A board's table says which light it has: `Light::rgb(gpio, order)` for a WS2812, with the order it takes its colors in (`Grb` for most; red and green are swapped if it is wrong), or `Light::lit_low(gpio)` for a plain LED between its pin and 3V3. A board without a light has `led: None`. The firmware (`firmware/esp32/src/led.rs`) drives either kind on either chip.

### Boards with parts of their own

A board that comes with a display, a CAN transceiver or an isolated BMS port lists them in its table's `built_in`:

```rust
built_in: &[
    BuiltIn::can(4, 5),
    BuiltIn::spi_display(
        // Only what differs from the usual, such as the brightness it starts with.
        PanelSettings { brightness: 50, ..display("st7789-320x172") },
        // Clock, data, DC, CS, reset, backlight.
        [Some(40), Some(45), Some(41), Some(42), Some(39), Some(48)],
    )
    // Only if another pin switches the part's power or standby.
    .holding(&[Hold::Low(13)]),
],
```

That is all a board has to say; the rest follows from it. The part's pins can't be changed or given to anything else, whether the feature is on or not. A display is the one listed, with the settings listed: only its orientation, brightness and layout are the user's, and they start as listed (brightness at 80 % if the table doesn't say). The feature is still off until someone switches it on, which takes one click, as the setup app shows no pins, display list or connection to choose. Pins listed with `holding` are driven to their level at start-up while the part is on, and left alone while it is off (the Heltec WiFi LoRa 32 V3, for example, powers its OLED only while GPIO36 is low). The Waveshare ESP32-S3-LCD-1.47 is such a board; `EXAMPLE` in `crates/board-pins/src/board.rs` has more kinds of parts, but is only for the tests. List a UART port only if its isolator is on the board, because the setup app then doesn't ask for one.

The ESP32-C3 has no USB device controller, so it has no HID battery. Its setup console runs on the chip's USB-Serial-JTAG port, the same USB ID (303A:1001) its ROM download mode uses: the setup app asks a port with that ID `HELLO` and treats one that doesn't answer as download mode. `HELLO` says `hid=0`, so the app hides the battery settings. Before it writes an image, the app checks that the chip esptool finds matches the chip in the image's header. The firmware reports its board in `HELLO`, and the setup app picks that board's image. All use the 4 MB flash layout, so a bigger chip leaves the rest unused. The DevKitC-1 v1.0 had its LED on GPIO48: with the DevKitC-1 image it stays dark, the rest works.

## How pairing works

Pairing is always started by hand. With no saved BMS the board does nothing over Bluetooth. `SCAN` lists the BMSes it recognises nearby (JBD, JK, Daly, ANT); `PAIR` connects to the one picked in the setup app and saves it once it answers with valid data. Password-protected JBD modules are tried with the PIN saved from the setup app, else the factory PINs `123456`, `123123` and `000000`. JK, Daly and ANT need no PIN to read.

JK support covers the JK02 protocol: firmware 10.x (24S layout) and 11.x or newer (32S layout). The old JK04 active balancers are not supported.

## Features and pins

Every feature is off on a new board. `PINS` (`crates/board-pins`, `firmware/esp32/src/pins.rs`) says which pins CAN, the wired UART, the display, the switches and buttons, the alarms' buzzer and output, and the debug log use; a feature without pins doesn't run. The board checks each change (no pin twice, none the board needs itself, a built-in part only on its own pins), saves it, and restarts by itself when a running driver would have to move: esp-hal gives each pin away once, at start. Changes that need no restart, such as switching a feature off, apply at once.

## Alarms

`ALARMS` carries the whole list of rules in one line, so an edit is one write to flash and the numbers in `active` always belong to the rules next to them. The board sends the line again whenever an alarm starts or ends. The board checks the rules twice a second and moves the pins every 50 ms. An edit doesn't restart the alarms of the rules it leaves alone. Without a fresh reading (30 s, as for the USB battery) alarms on readings end, and only `no-data` rules run.

## CAN

The chips have one CAN controller, so the bus runs one protocol at a time (`can_bus::Protocol`), chosen in the setup app. A new one is a crate that turns a `BatteryState` into `can_bus::Frame`s, a variant of `Protocol` and one of `Output` in `firmware/esp32/src/can.rs`.

**VESC.** The board sends the VESC BMS packets (`CAN_PACKET_BMS_*`: pack and cell voltages, current, Ah/Wh counters, balancing, temperatures, SOC/SOH and charge state) and answers pings, so VESC Tool lists it as a BMS. The setup app shows the bus state (sending, no acknowledgement, bus-off), the VESCs heard and node ID conflicts. Details are in `crates/vesc-can/src/lib.rs`.

**Solar inverter.** The board sends the six frames of Pylontech's low voltage protocol once a second and listens for the inverter's `0x305`. The charge and discharge limits come from the user and have no defaults; without them the inverter output can't be switched on. A charge or discharge current limit goes to zero while the BMS's switch for it is open or one of its protections blocks it. Details are in `crates/inverter-can/src/lib.rs`.

**DroneCAN.** The board asks the autopilot for a node ID (`allocation.rs`), or has a fixed one from the settings. Once a second it sends its status, and up to 10 times a second `BatteryInfo` and ArduPilot's `BatteryInfoAux` with the cells; it also answers `GetNodeInfo`. The usual rate is once a second, as often as the BMS is read. If another node turns up with the ID the autopilot gave, the board asks for a new one. With stale BMS data only the status goes out, with a warning. Details are in `crates/dronecan-battery/src/lib.rs`.

## Display

A layout is a list of blocks on a grid of 4 × 4 pixels. There are two sets of components, one for LCDs (`color_ui.rs`) and one for OLEDs (`mono_ui.rs`), and one default layout per size and kind (`defaults.rs`). The firmware (`firmware/esp32/src/display.rs`) draws only blocks that changed, an LCD in bands of 8 KiB because a whole frame doesn't fit in RAM. The setup app draws its preview with the same crate, so it shows the same pixels.

A new panel is a row in `PANELS` (`crates/bms-display/src/panel.rs`), and a new component a `Kind` with a drawing in both sets.

Over the setup protocol, `DISP panel=st7789-284x76 rot=1 bright=80` chooses the display and saves it. `LAYOUT` reads or sets the theme and the number of blocks, `BLOCK n=0` reads a block and `BLOCK n=0 kind=value metric=power x=0 y=0 w=16 h=8` sets one. Layout changes show at once and are kept after `LAYOUT do=save`; `do=revert` and `do=default` go back.

## On-board web app

Three quick resets (each within 3 seconds of the last) open the hotspot **BabelBMS-xxxx** at <http://192.168.4.1/>, with a captive portal. The board serves the same setup app from its `web` partition and talks to it over a WebSocket.

A firmware update over WiFi takes the same `babel-bms-<board>.bin` file the USB install writes, or downloads a release when the phone has internet. The board writes the new firmware into its second app slot and the app into its `web` partition, checks both, switches over and restarts with the hotspot on. A file for another chip or another flash layout is refused and the old firmware stays. Every board shares a layout, so the board checks the chip id in the image header too. The other ESP32-S3 board's file is taken; the app offers the right one, and the wrong one only moves the LED pin. If the app in flash is missing or damaged, the board serves a small built-in page that only installs a firmware file.

The hotspot is open by default. The setup app can rename it and set a WPA2 password, from its next start. It switches off after 10 minutes with no device joined, and at the next normal start.

## Home WiFi

With `WIFI on=1 ssid=Home pass=secret123` the board joins a home network, at once and at every start (`firmware/esp32/src/net.rs`). `WIFISCAN` lists the networks in range. It joins WPA2 networks, WPA3 ones that also take WPA2, and open ones, on 2.4 GHz, and gets its address by DHCP. When that fails it tries again forever, after 2 seconds at first and 5 minutes at most. It never opens the hotspot by itself: three quick resets, or USB, are the way back in.

The setup page is then at `http://babelbms-xxxx.local/` too (`web=0` switches that off). Everyone on the network can use it unless it has a password (`webpass=`, `onboard_web::login`). Then every request from there without the login cookie gets the login page (`login.html`) with status 401, the WebSocket and updates included. The cookie's token is in RAM, so a restart or a new password logs everyone out; a console that is open stays open. The page is plain HTTP: the password keeps people out, not somebody who reads the network's traffic. The hotspot and USB never ask for it. The web server only answers requests that name the board (`Host`) and come from its own page (`Origin`, `onboard_web::origin`), so a website open in a browser on that network can't reach it. The page is served on one network at a time: on the hotspot while a device is on it, else on the home network.

Two outputs use it. Both hold their connections only while they are on and the board is on the home network:

- **MQTT** (`mqtt.rs`): `MQTT on=1 host=homeassistant.local port=1883 user=me pass=secret`. Every 10 seconds the readings go to `<host>/state` as JSON, with `null` for what the BMS doesn't report. `<host>/available` says `online` or `offline` (the broker says `offline` if the board vanishes, and the board does when the BMS data is stale). `homeassistant/device/<host>/config` describes the device to Home Assistant. `<host>` is the board's network name, such as `babelbms-1a2b`. `prefix=home/garage` replaces `<host>` in the first two topics, `every=` the 10 seconds, `retain=1` lets the broker keep the last reading, and `ha=0` leaves the third topic empty, which removes the device from Home Assistant. After a change of `prefix` or `retain` the board clears what the broker still keeps on the old topics, unless it restarts before it is connected again. There is no TLS: nobody has measured whether its buffers fit next to WiFi and Bluetooth on a C3.
- **Network UPS** (`nut.rs`): `NUT on=1 when=low warn=20 shut=5`, port 3493. The pack is `ups`, and `qnapups` for QNAP, which asks for no other name. Two clients at a time. Any login is accepted unless `user=` and `pass=` set one; then `GET` and `LIST` need it too, while NUT's own server lets anyone read. Nothing on the network can switch anything: `SET`, `INSTCMD` and `FSD` are refused. With stale BMS data every reading is `ERR DATA-STALE`, as from NUT's own server. Try it with `upsc ups@babelbms-1a2b.local`.

A task that uses the home network gets a `Home` in `net::start` and raises `USERS` and `SOCKETS` there.

## Home Assistant

With `BTHOME on=1` the board broadcasts charge, voltage, current, power, temperature, charging and problem over Bluetooth in the BTHome v2 format (`crates/bthome`, `firmware/esp32/src/ble/bthome.rs`). Home Assistant finds it by itself and asks for the key in the `BTHOME` line; nothing connects to the board. Without a fresh reading it sends nothing.

- **Current ends at 32.767 A** in either direction, the most the format's object holds. A larger one is sent as that; power is exact.
- **Encryption** (on by default) needs a counter that never goes back, or Home Assistant drops the packets as replays. Its upper half is saved in the settings before the first packet of each start, and again whenever the lower half has run out.
- **Two advertisers, one at a time.** The stand-in for phone apps and the broadcast take turns (`ble::Air`): the broadcast gets about 0.2 s of each second. Both at once would need the extended advertising commands, which HCI doesn't let a host mix with the older ones, so connecting to the BMS would have to move to them too.

To check packets after a change, feed them to `bthome-ble`, the Python package Home Assistant reads them with.

## Landing page and demo

The web app is built twice from the same source. The build for the public site has the Cargo feature `site` (`pages.yml`); the copy the board serves (`cargo xtask web-bundle`) is built without it. Only with `site` does the app contain:

- the landing page (`tools/web/src/landing.rs`), shown while no board is connected: what BabelBMS is for, on a simulated pack,
- the demo (`tools/web/src/demo`), opened with `?demo`. `demo/board.rs` is a board that exists only in the page. It takes the lines of the setup protocol and answers as the firmware does, so every panel works on it unchanged, and `demo/pack.rs` simulates the batteries behind it. The Firmware page doesn't install anything there.

The demo's board sends to Home Assistant and finds four WiFi networks; any password works on them. Once it is on one, every MQTT broker answers and one device uses the network UPS.

A new command in the setup protocol needs an answer in `demo/board.rs` too; the compiler points at the missing match arm.

## Settings backup

The Backup page (`tools/web/src/backup`) turns what the board said about its settings into a TOML file and back; the board knows nothing of files. `file.rs` has the format and checks a file completely before anything is sent, `restore.rs` turns it into the commands for this board. Status lines never have passwords, so the page asks for them with `SECRETS`; the answers go only to the link that asked and stay out of the Log page. Whoever can open the setup page can get them, as they can already change every setting.

A new setting belongs in the file too: add its key to `file.rs` and a value other than the usual one to `example.toml`. The tests restore that file to the demo's board and expect the same file back.

## Setup protocol

The board shows up as a USB serial port ("BabelBMS Battery") next to the battery. The protocol is plain text lines (`crates/bms-console`), so a serial terminal works too: `HELLO`, `STATUS`, `SCAN`, `PAIR kind=jbd addr=A4:C1:37:12:34:56 rnd=0 pin=123456`, `FORGET`, `WATCH on=1`, `PINS can=4,5`, `CAN on=1 proto=vesc id=10 kbps=500 hz=10`, `HOTSPOT name=Garage%20pack pass=secret123`, `WIFI on=1 ssid=Home pass=secret123`, `MQTT on=1 host=homeassistant.local`, `NUT on=1`, `SECRETS`, `BOOTLOADER`.

## Releases

Pushing a tag `vX.Y.Z` builds every board's image, with the tag as the firmware version. The tag has to sit on a commit of `main` that passed the gate: the release workflow checks that first (`.github/scripts/require-ci.sh`), waits if the gate is still running, and stops otherwise. It then builds the on-board web app once (`cargo xtask web-bundle`) and each board's firmware in its own job (`cargo xtask image --no-web`), all in parallel; a last job joins them (`cargo xtask dist --bundle --images`, the same files a local `cargo xtask dist` writes). The board list in `release.yml` must match `BOARDS`, which an xtask test checks. The workflow then attaches `babel-bms-<board>.bin` and `index.json` (the firmware list the setup app reads) to a GitHub Release, then starts the Pages workflow on `main`. That build downloads the latest stable release's files into the built site (`dist/firmware`) as they are (browsers can't download release assets from another site) and redeploys the setup app. Pre-releases (`vX.Y.Z-rc.N`) stay on GitHub and are not offered on the site.

One-time setup: **Settings → Pages → Source: GitHub Actions**, and the custom domain `babel-bms.molitor.dev` under **Settings → Pages → Custom domain**.

The on-board page fetches the release list from the setup site, so the web app needs the site's address at build time (`BABEL_BMS_PAGES_URL`, read in `tools/web/src/firmware.rs`). The Pages and release workflows set it with `.github/scripts/pages-url.sh`: the `PAGES_URL` Actions variable if one is set (**Settings → Secrets and variables → Actions → Variables**), otherwise the address GitHub Pages reports for the repository, which follows the custom domain. Local builds use the default, `https://babel-bms.molitor.dev/`.

The web app's footer names the build it is (`tools/web/build.rs`): the release tag (`BABEL_BMS_VERSION`) in release builds, otherwise `git describe --tags --dirty` (the Pages build checks out full history for it), with the commit and its date. The header's GitHub link points at `GITHUB_SERVER_URL/GITHUB_REPOSITORY` in Actions, so a fork links to itself, and at this repository elsewhere. The firmware and `index.json` report the same version: `cargo xtask` works it out (`firmware::version`) and passes it to every build, and a firmware built with plain `cargo build` says `dev`. The Pages and release workflows stop when a build changed a tracked file, so nothing they publish is `-dirty`.
