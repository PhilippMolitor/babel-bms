# BabelBMS agent notes

Entry point for agents and contributors. Hard rules are here; load the rest as the task needs it.

BabelBMS (`babel-bms` in code) is Rust firmware for an ESP32-S3 or ESP32-C3 board that reads a battery management system (JBD, JK, Daly or ANT over Bluetooth; JBD or older Daly over an isolated UART) and translates it: to the computer as a USB HID Power Device (the OS shows a battery; ESP32-S3 only, the C3 has no USB device), to a VESC motor controller as a VESC BMS, to a solar inverter as a Pylontech battery, or to an autopilot as a DroneCAN battery on CAN, to an MQTT broker or as a network UPS (NUT) over the home WiFi, and to a small OLED or LCD. A web app (`tools/web`) sets the board up over USB, or from the board itself over a WiFi hotspot (three quick resets). Every feature is off until someone switches it on there, Bluetooth pairing included.

## Where to read next

| Task | Read |
| --- | --- |
| What the project does, for users | `README.md` |
| Code layout, flashing, logs, setup protocol, releases | `docs/development.md` |
| Contributing: pull requests, what agentic work must verify, bug reports | `CONTRIBUTING.md` |
| BMS protocol research, how each OS treats the USB battery | `docs/research.md` |
| Wiring the board: pins, CAN transceiver, LED | `docs/wiring.md` |
| Mistakes already made once | `docs/pitfalls.md` |
| Later work, with ids and complexity | `docs/backlog.md` |
| The setup line protocol (USB serial, WebSocket) | `crates/bms-console/src/lib.rs` |
| On-board web UI: hotspot, web server, updates over WiFi | `firmware/esp32/src/wifi.rs`, `web.rs`, `crates/onboard-web` |
| WiFi radio: hotspot and home network, `.local` name | `firmware/esp32/src/net.rs`, `crates/onboard-web/src/home.rs`, `mdns.rs` |
| Landing page and demo of the public site (feature `site`) | `tools/web/src/landing.rs`, `tools/web/src/demo` |
| VESC CAN packets and how a BMS maps onto them | `crates/vesc-can/src/lib.rs` |
| Home Assistant broadcast (BTHome) | `crates/bthome/src/lib.rs`, `firmware/esp32/src/ble/bthome.rs` |
| CAN settings, the frame every CAN output uses | `crates/can-bus/src/lib.rs` |
| Solar inverter (Pylontech) CAN frames | `crates/inverter-can/src/lib.rs` |
| DroneCAN battery messages | `crates/dronecan-battery/src/lib.rs` |
| MQTT: topics, readings, Home Assistant discovery | `crates/mqtt-out/src/lib.rs`, `firmware/esp32/src/mqtt.rs` |
| Network UPS (NUT server) | `crates/nut-server/src/lib.rs`, `firmware/esp32/src/nut.rs` |
| Displays: layout, components, panels | `crates/bms-display/src/lib.rs`, `panel.rs`, `firmware/esp32/src/display.rs` |
| Status light: patterns, kinds of LED | `crates/status-light/src/lib.rs`, `firmware/esp32/src/led.rs` |
| Switches and buttons that switch the BMS | `crates/bms-switches/src/lib.rs`, `firmware/esp32/src/switches.rs` |
| Alarms: rules, beeps, what the output does | `crates/bms-alarms/src/lib.rs`, `firmware/esp32/src/alarms.rs`, `tools/web/src/alarms.rs` (the page) |
| Settings backup: the TOML file, what a restore does | `tools/web/src/backup/file.rs`, `restore.rs`, `crates/bms-console/src/secrets.rs` |
| Saved settings: power cuts, lost settings | `crates/settings-store/src/lib.rs`, `firmware/esp32/src/storage.rs` |
| Which pins a board has, which feature uses which | `crates/board-pins/src/lib.rs`, `firmware/esp32/src/pins.rs` |
| Firmware tasks, flash layout | `firmware/esp32/src/main.rs`, `firmware/esp32/partitions.csv` |

## Layout

- `crates/*`: `no_std` logic, tested on the host. One generic `bms_core::BatteryState`; each BMS crate fills it, each output (`hid-power`, `vesc-can`, `inverter-can`, `dronecan-battery`, `mqtt-out`, `nut-server`, `bms-display`, `bms-alarms`) reads it. A new BMS or output touches only its own crate plus the wiring in the firmware.
- `firmware/esp32`: its own Cargo workspace on the `esp` toolchain (Xtensa for the ESP32-S3, RISC-V for the ESP32-C3). Boards are listed in `xtask/src/firmware.rs` (`BOARDS`); each row names a Cargo feature of the firmware and its chip, and `firmware/esp32/src/board.rs` gives that feature its pin table from `crates/board-pins`. A new board is a row, a feature (which enables its chip's feature) and a pin table, which also lists the parts built into the board (`BuiltIn`: a display, a CAN transceiver). Chip differences sit behind the `esp32s3` / `esp32c3` features.
- `tools/web`: its own workspace, Leptos CSR on wasm32, built with Trunk.
- `xtask`: every gate and build command.

## Commands

| Command | What it does |
| --- | --- |
| `mise install` | Installs every pinned tool (`mise.toml`) and the git hooks (lefthook). Host Rust comes from `rust-toolchain.toml`. After changing a version, run `mise lock` and commit `mise.lock`: CI installs only what it lists |
| `cargo xtask setup` | Installs the Xtensa Rust toolchain and linker (espup); writes `~/export-esp.sh`, which xtask reads by itself |
| `cargo xtask fix` | rustfmt (all three workspaces) and TOML format, in place |
| `cargo xtask check` | Fast gate: rustfmt, TOML format and lint, typos, actionlint (with shellcheck), zizmor, backlog markers, clippy `-D warnings` for host, web and firmware. Pre-commit runs `fix` then `check` |
| `cargo xtask ci` | `check` plus nextest, web tests, doctests, the `no_std` build, cargo-deny, cargo-shear and the firmware release build. Pre-push and CI run it |
| `cargo xtask advisories` | Security advisories for all three lock files; CI runs it weekly (`advisories.yml`). Needs no firmware toolchain |
| `cargo xtask build` / `flash` `[--board <b>]` | Firmware release build; build and flash over USB with espflash (board in download mode). Default board: the first in `BOARDS` |
| `cargo xtask image [--board <b>] [--out <f>] [--no-web]` | One merged image to write at offset 0, as the web app does (`--no-web`: without the on-board web app) |
| `cargo xtask web-bundle [--out <f>]` | The web app packed for the board's `web` partition |
| `cargo xtask dist [--out <dir>] [--bundle <f> --images <dir>]` | Every board's image and `index.json` (the web app's firmware list), as for a release; `--bundle`/`--images` join parts built elsewhere |
| `cargo xtask boards` | The boards a release ships images for |
| `cargo xtask commit-msg <file>` / `commits <range>` | The commit convention for one message (hook) or a range (CI on pull requests) |
| `cd tools/web && trunk serve --features site` | The web app on http://localhost:8080, as the public site has it (without `--features site`: as the board serves it) |

Run cargo with `--locked` in automation. Never edit `Cargo.lock` by hand.

## Hard rules

1. **Never crash on input.** Bytes from the BMS, the CAN bus and the USB console are hostile: `get()` or `checked_bytes` (indexing doesn't pass clippy), checked or saturating arithmetic, bounded buffers, no `unwrap` outside tests. A new parser or output gets a garbage test (`docs/development.md`).
2. **Fail safe.** When BMS data is stale, stop claiming it: the HID battery reports absent and CAN telemetry stops, so a VESC acts as if no BMS were attached and an inverter or autopilot reports its battery lost. Never send made-up values.
3. **Logic in `no_std` crates, tested on the host.** The firmware wires tasks together; protocol and encoding live in `crates/*` with tests.
4. **Every bug fix has a test that fails without the fix.**
5. **Verify, don't guess. Report only what ran.** Say what was tested on hardware and what wasn't.
6. **Guards say why.** A lint, config line or `allow` carries a comment saying what it prevents.
7. **Unfinished work goes to `docs/backlog.md`** with an id. No marker comments; `cargo xtask check` refuses them.
8. **Docs move with code.** If a change makes `README.md`, `AGENTS.md` or `docs/` wrong, fix it in the same change.
9. **Flash layout is a contract.** Settings live at the end of flash (`partitions.csv`) so USB updates, which write from offset 0, keep them. Changing offsets needs a migration and a backlog note.
10. **Done means `cargo xtask ci` exits 0.**
11. **No agent attribution** in commits, PRs, code or docs.

## Stop and ask only about

Licensing outside the `deny.toml` allowlist, releases and tags, secrets, destructive git, USB VID/PID changes, and the flash layout. Otherwise keep working.

## Pull requests

Read `CONTRIBUTING.md` before opening one: its section on AI agents applies to you. In short: open it against `main`, one topic each. The person you work for has to read and understand the whole diff, so keep it small. Remove AI slop from code, text and interface, with a fitting skill or by hand; unchecked vibe coded pull requests are declined. Name the source of protocol facts, and say what ran, what was tried on hardware and what was not verified.

## Commits

Imperative subject in plain English, no type prefix (`Add JK cell count detection`). Add the backlog id when there is one. Body says why. The `commit-msg` hook runs `cargo xtask commit-msg`: capital imperative subject of at most 72 characters without a period or type prefix, a blank line, a body, no agent attribution.
