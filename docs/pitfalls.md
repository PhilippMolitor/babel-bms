# Pitfalls

Mistakes made once, so they aren't made twice. Add one when something cost time.

## Flash and updates

- **A merged image overwrites everything below the end of the app.** `espflash save-image --merge` fills the gaps between bootloader, partition table and app with `0xFF`. With the default ESP-IDF layout the `nvs` partition sits at `0x9000`, inside that range, so every USB update erased the pairing and CAN settings. `partitions.csv` puts settings at the end of flash instead. The same erase is useful for `otadata`: a USB update always boots `ota_0`.
- **Settings sit at 0x3F0000 on every board.** The DevKitC-1 has 8 MB or more, but it uses the SuperMini's 4 MB layout, so `nvs` is not at the chip's real end. Keep one layout for all boards: a WiFi update refuses an image whose partition table differs, and moving `nvs` needs a migration.
- **The release image reaches up to the end of `web`.** `cargo xtask image` appends the web app bundle at the `web` partition's offset, so a USB install also rewrites the on-board web app. Over WiFi the board takes the same file but writes only the other app slot and `web`, and refuses an image whose partition table differs from its own.
- **Flash writes only whole words.** The driver refuses a write whose length isn't a multiple of 4 (`NotAligned`), after the sector was already erased. The 5-byte link record and the 7-byte battery record could therefore never be saved. `Storage::write` pads every record (`onboard_web::words`); a new kind of write must do the same.
- **Trunk leaves `.trunk-lock` in its output.** The web bundle skips dotfiles; a stray file in it would be served too.
- **Pass the partition table everywhere.** `espflash flash` and `save-image` fall back to the default table without `--partition-table`. The cargo runner and xtask both pass `partitions.csv`.
- **espflash picks its own partition table offset.** Unless told, espflash 4 put the table at `0xC000` (just below `otadata` at `0xD000`), while the bootloader and the firmware read it at `0x8000`. Boards flashed from such an image (release v0.0.2 included) restart forever with `flash_parts: partition 0 invalid magic number 0xffff`. xtask passes `--partition-table-offset 0x8000` and `cargo xtask image` refuses an image without a table there.
- **The board's own USB is not the ROM's.** BabelBMS runs USB through the OTG peripheral (VID `0x1209`). Download mode is the ROM's USB-Serial-JTAG (VID `0x303A`, PID `0x1001`), a different device: the browser needs a second port pick, from a click.
- **The ROM has more than one USB face.** After a restart into download mode from firmware that ran USB-OTG itself (CircuitPython, Arduino, TinyUSB), the ROM comes up on USB-OTG as `303A:0002`, not `303A:1001`. Web Serial lists only ports matching a filter, so a missing ID leaves the picker empty with no hint why. The web app's IDs live in `tools/web/src/usb.rs`; "Connect board" lists download-mode boards too and points to Install, and Install can show every serial port.
- **The ESP32-C3's console and its download mode look the same.** The C3 has no USB device controller: BabelBMS talks over the chip's USB-Serial-JTAG port, `303A:1001`, exactly like the ROM download mode. The web app opens such a port, sends `HELLO` and calls it download mode only if no `HELLO` comes back.
- **esptool-js's hard reset doesn't reset over USB-Serial-JTAG.** Its `after("hard_reset")` only lowers RTS, which is already low after its download-mode entry, so after an install from the web app the board stayed in download mode until unplugged. The app pulses RTS with DTR low itself (`restartIntoFirmware` in `tools/web/src/platform.js`).
- **USB-Serial-JTAG resets the chip on RTS.** RTS without DTR resets the ESP32-C3 (that is how esptool resets it). The web app sets both lines in one call.
- **On the ESP32-C3 the ROM's console is the USB port.** esp-println's UART printer calls the ROM's `uart_tx_one_char`, which follows the ROM's console, and on a C3 booted with USB attached that is USB-Serial-JTAG: the defmt log landed between setup console lines (lines arrived with log bytes in front, so the app could miss `HELLO` and call the board download mode). The C3 logs through `src/uart_log.rs`, which queues the bytes and writes UART0's FIFO from a task: writing the 115200-baud UART inside the logger's critical section kept interrupts off for milliseconds and the BLE link dropped right after each connect.
- **USB-Serial-JTAG has no DTR to tell whether anyone listens.** With no host reading, a write waits forever. The C3 console gives each line 100 ms, then stops the `DATA` and log streams until the app asks again.
- **TrouBLE 0.7 is built on embassy-sync 0.8, the firmware on 0.9.** A mutex type for TrouBLE (its attribute table) must come from `trouble_host::__export::embassy_sync`, or the trait bounds don't match.
- **The ESP32-C3 has no atomic read-modify-write** (`riscv32imc`, no A extension): `fetch_add`, `swap` and `compare_exchange` don't exist on its atomics. Use `load`/`store`, or a critical section.

## Computer (USB HID)

- **macOS ignores `BatteryPresent`.** It reads the power source from `ACPresent` (and `Charging`/`Discharging`), so a report with every bit clear means "UPS on battery at 0 %" and an alert to shut down. The absent report keeps `ACPresent` set (`StatusReport::absent`).
- **"On battery" is a power cut to macOS and Linux.** They see a UPS, not a laptop battery, and alert as soon as `ACPresent` clears. That is why `OnBattery::WhenLow` is the default.
- **Linux makes no kernel battery from a UPS.** `hid-input` only binds devices with an input application collection; UPower reads the UPS through hiddev, and only for USB IDs its hwdb marks `ups` (`contrib/linux/90-babel-bms.hwdb`). Changing the USB IDs means changing that file.
- **The descriptor is read once, at enumeration.** Switching the battery on or off swaps the descriptor, so the board restarts. Keep the HID interface either way, so the serial port's interface numbers don't move.

## Toolchain

- **Firmware cargo calls inherit the host toolchain.** `cargo xtask` runs under rustup with `RUSTUP_TOOLCHAIN` set, which overrides the firmware's `rust-toolchain.toml` (`esp`). xtask removes it, and `CARGO`, `RUSTC`, `RUSTDOC`, before calling cargo in `firmware/esp32`.
- **espup asks the GitHub API for releases** and hits the anonymous rate limit on shared runners. Set `GITHUB_TOKEN` (CI does). Behind a proxy that blocks the API, install `esp-rs/rust-build` and `espressif/crosstool-NG` release assets by hand and write `~/export-esp.sh`.
- **rust-cache can't cache the firmware build.** The firmware compiles `core` and `alloc` itself (`build-std`), and two things made CI rebuild every dependency despite a full cache hit: rust-cache deletes the `core` and `alloc` builds because no lock file lists them, and installing the toolchain gives their sources new timestamps, which Cargo takes for edits. `ci.yml` caches `firmware/esp32/target` whole and sets the sources to a fixed time.
- **embassy-net may hold a socket of its own.** Another crate (edge-nal-embassy) turns on its `dns` feature, and then the stack keeps a DNS socket in the set `StackResources` sizes. Count it in `SOCKETS` (`wifi.rs`): one short, the DHCP server's socket overflowed the set and every hotspot start panicked. A board that panics before 3 s never clears its quick-boot count, so it starts the hotspot (and panics) on every boot after.
- **DRAM is tight.** The reclaimed heap after the bootloader is smaller than it looks: 72 KiB overflowed `dram2_seg`. The firmware uses 64 KiB reclaimed plus 72 KiB regular heap. The ESP32-C3 has less RAM than the S3: its build leaves about 49 KiB for the main stack (the S3 about 57 KiB). Whether WiFi, Bluetooth and the web server fit its heap together is unknown until it runs on a C3. Statics come out of the main stack too: the 40-line log ring (`log.rs`) costs about 7 KiB of it.

## CAN and VESC

- **No ACK means the frame never completes.** With nothing else on the bus (or a wrong bitrate) TWAI goes error-passive and `transmit_async` returns `TransmissionAborted`. That is the "no-ack" bus state, not a firmware bug.
- **VESC forgets BMS data after 2 s** (`MAX_CAN_AGE_SEC`). Send at 1 Hz or faster; the default is 10 Hz.
- **VESC current is positive when discharging**, the opposite of `BatteryState::current_ma`.
- **Current limits come from `SOC_SOH_TEMP_STAT`.** Without cell voltages the frame is meaningless, so it is not sent until cells are known.

## BMS

- **JBD UART ground is the pack's B-.** If the pack also powers the computer, a wired UART link bypasses the low-side FETs. Prefer Bluetooth, or isolate the UART.
- **JBD's Bluetooth module sits on the UART port.** Most JBD boards have one port for both: unplug the module to wire the UART.
- **Daly's `A5` current is inverted.** Above the 30000 offset the pack discharges (python-daly-bms, dbus-serialbattery), unlike `BatteryState::current_ma`.
- **A BMS takes one Bluetooth connection.** The phone app holding it looks like "the BMS doesn't answer".
- **A JK asks for new connection parameters and hangs up if unanswered.** About a second after connecting it sends an L2CAP Connection Parameter Update Request (15-20 ms interval); without an answer carrying the request's identifier it drops the link 30 s later with "Unacceptable Connection Parameters" and beeps twice on the reconnect. Someone must take `RequestConnectionParams` from the connection's events (`bms_events` in `src/ble/session.rs`), and TrouBLE 0.7.0 sent the answer under a new identifier (`firmware/esp32/vendor/trouble-host/PATCHED.md`). A drop at a fixed time after connecting is a protocol timer, not the radio: log the disconnect reason.
- **iPhones remember a peripheral's services by its address.** On a later connection they skip discovery and use what they saw there before, even after a Service Changed indication they confirm, and even after Bluetooth off and on. The stand-in first advertised from the board's own address, so after it stood in for another BMS (or older firmware), the phone app looked for services that weren't there, never subscribed, and showed no data while the board forwarded every notification. The stand-in now advertises from a random static address per BMS kind and attribute table (`bms_ble::relay::address`): bump `LAYOUT` there whenever `firmware/esp32/src/ble/relay.rs` builds a different table. "App connected" without "app subscribed" in the log is this.
