# bms-hid

Rust firmware that reads a battery management system (BMS) and presents the
pack to a computer as a USB HID Power Device, so the operating system shows
it like an internal battery: percentage, charging state, time remaining, and
low-battery warnings and shutdown.

First target: a JBD ("Xiaoxiang") BMS over UART, on an nRF52840 board.
See [`docs/PLAN.md`](docs/PLAN.md) for the roadmap.

## Layout

| Path | What | Builds on |
|---|---|---|
| `crates/bms-core` | Battery state model shared by everything | `no_std`, host-tested |
| `crates/bms-jbd` | JBD frame codec and register parsing | `no_std`, host-tested |
| `crates/hid-power` | HID Power Device report descriptor and report encoding | `no_std`, host-tested |
| `firmware/nrf52840` | Embassy firmware for the nRF52840 (USB HID + UART to the BMS) | own Cargo workspace |
| `xtask` | `cargo xtask uf2`: build the firmware and package it as UF2 | host |

Planned: `crates/bms-jk` (JK BMS), BLE transport, `tools/host-sim`.

Hardware-independent logic lives in the `no_std` crates so it can be unit
tested on a PC. Each board gets its own crate under `firmware/`, which is a
separate Cargo workspace so its target, linker script and features don't
leak into host builds.

## Development

```sh
cargo test                      # all host crates
cargo xtask uf2                 # release-build firmware/nrf52840 -> .uf2
```

Requires stable Rust; `rust-toolchain.toml` pulls in the
`thumbv7em-none-eabihf` target.

## Flashing (no SWD probe needed)

The firmware is linked for boards that ship the Adafruit nRF52 UF2
bootloader with SoftDevice S140 v6.1.1 (nice!nano and most small
AliExpress nRF52840 boards): the app starts at `0x26000`.

1. Double-tap the board's reset button (or bridge RST to GND twice). A USB
   drive such as `NICENANO` or `NRF52BOOT` appears.
2. Check `INFO_UF2.TXT` on that drive. If it says S140 **7.x**, change the
   `FLASH` origin in `firmware/nrf52840/memory.x` to `0x27000` (see the
   comment there).
3. `cargo xtask uf2 --copy /path/to/that/drive`

Logs use `defmt` over RTT, which needs an SWD probe to read. Logging over
USB is planned.

## Wiring (JBD UART)

| nRF52840 | JBD BMS UART |
|---|---|
| P0.06 (TX) | RX |
| P0.08 (RX) | TX |
| GND | GND |

Pins are set at the top of `firmware/nrf52840/src/main.rs`. Check that your
BMS UART runs at 3.3 V before connecting it.
