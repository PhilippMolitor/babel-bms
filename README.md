# bms-hid

Rust firmware that reads a battery management system (BMS) and presents the
pack to a computer as a USB HID Power Device, so the operating system shows
it like an internal battery: percentage, charging state, time remaining, and
low-battery warnings and shutdown.

Supported BMSes, over Bluetooth, on an nRF52840 board:

- **JBD** ("Xiaoxiang", Jiabaida, and the many brands built on it) with its
  Bluetooth module.
- **JK** (Jikong) with the JK02 protocol: firmware 10.x (24S layout) and
  11.x or newer (32S layout, including the PB-series). The old JK04 active
  balancers are not supported (they report no current or state of charge).

It is plug and play: no addresses or pack settings to configure. If your JBD
has a Bluetooth password, or you want to tie the board to one BMS, use the
[web tool](#bms-pins-and-choosing-your-bms) (no build needed).
See [`docs/PLAN.md`](docs/PLAN.md) for the roadmap.

## Layout

| Path | What | Builds on |
|---|---|---|
| `crates/bms-core` | Battery state model shared by everything | `no_std`, host-tested |
| `crates/bms-jbd` | JBD frame codec, BLE reassembly and register parsing | `no_std`, host-tested |
| `crates/bms-jk` | JK BLE frame assembly, layout detection and parsing | `no_std`, host-tested on real captures |
| `crates/bms-ble` | Recognising BMSes in BLE advertisements, the stored pairing record | `no_std`, host-tested |
| `crates/bms-config` | Settings block in the firmware image (PINs, which BMS) and the UF2 patcher | `no_std`, host-tested |
| `crates/hid-power` | HID Power Device report descriptor and report encoding | `no_std`, host-tested |
| `firmware/nrf52840` | Embassy firmware for the nRF52840 (USB HID + BLE central, or UART) | own Cargo workspace |
| `xtask` | `cargo xtask uf2/settings/dist`: build, package as UF2, set PINs | host |
| `tools/pin-tool` | Leptos web tool on GitHub Pages: put PINs into a released `.uf2` | wasm, Trunk |

Planned: `tools/host-sim`, logging over USB.

Hardware-independent logic lives in the `no_std` crates so it can be unit
tested on a PC. Each board gets its own crate under `firmware/`, which is a
separate Cargo workspace so its target, linker script and features don't
leak into host builds.

## Development

```sh
cargo test                      # all host crates
cargo xtask uf2                 # release-build firmware/nrf52840 -> .uf2
cargo xtask targets             # boards / bootloader layouts
cargo xtask dist                # every target into dist/, as for a release
cd tools/pin-tool && trunk serve  # the web tool, on http://localhost:8080
```

Requires stable Rust; `rust-toolchain.toml` pulls in the
`thumbv7em-none-eabihf` target.

## Flashing (no SWD probe needed)

The firmware is linked for boards that ship the Adafruit nRF52 UF2
bootloader with SoftDevice S140 v6.1.1 (nice!nano and most small
AliExpress nRF52840 boards): the app starts at `0x26000`.

1. Double-tap the board's reset button (or bridge RST to GND twice). A USB
   drive such as `NICENANO` or `NRF52BOOT` appears.
2. Check `INFO_UF2.TXT` on that drive. If it says S140 **7.x**, use the
   `nrf52840-s140v7` target (app at `0x27000`).
3. Copy a `.uf2` from the [releases](https://github.com/PhilippMolitor/bms-hid/releases)
   (or the web tool) onto the drive, or build and copy in one go:
   `cargo xtask uf2 [--target nrf52840-s140v7] --copy /path/to/that/drive`

Logs use `defmt` over RTT, which needs an SWD probe to read. Logging over
USB is planned.

## Pairing with the BMS

1. Plug the board into the PC. The LED on P0.15 blinks fast while it looks
   for a BMS.
2. It scans for about 8 seconds, then tries the JBD and JK BMSes it found,
   closest (strongest signal) first, ignoring anything weaker than -85 dBm.
   The first one that answers with valid data is saved in flash.
3. From then on the board connects straight to that BMS on every boot
   (LED blinks slowly while connecting, stays on while data flows). The
   pairing survives firmware updates.

Cell count, capacity, temperature probes and the JK frame layout are read
from the BMS itself.

Things to know:

- A BMS accepts only one Bluetooth connection. Close the phone app (or turn
  off the phone's Bluetooth) while the board pairs or runs.
- To pair with a different BMS, bridge **P1.15 to GND** while plugging the
  board in. It forgets the saved BMS and searches again.
- If the BMS disappears, the battery is reported as absent after 30 s and
  the board keeps reconnecting with backoff (2 s up to 30 s).
- Password-protected JBD modules (newer ones ignore all reads until
  unlocked) are unlocked automatically: the board tries the PIN that worked
  last time, then the PINs in the firmware (see below), then the factory
  PINs `123456`, `123123` and `000000`. The PIN that works is saved with the
  pairing. JK BMSes need no PIN to read data.

| LED (P0.15) | Meaning |
|---|---|
| fast blink | looking for a BMS to pair with |
| slow blink | connecting to the paired BMS |
| on | connected, data flowing |
| short flash every 3 s | no BMS found, retrying |

## BMS PINs and choosing your BMS

Every Bluetooth build carries a small settings block with up to 3 PINs to
try and, optionally, which BMS to pair with (type, Bluetooth name,
address). It can be set without compiling anything:

- **Web tool** (GitHub Pages, `tools/pin-tool`): pick a version and board
  from the GitHub Releases, or upload your own `.uf2`, enter the PINs and
  download the configured file. In Chrome or Edge it can also pick your BMS
  over Bluetooth to fill in its name and type, and test JBD PINs once you
  enter the BMS's address. Browsers never reveal Bluetooth addresses; the
  Xiaoxiang and JK apps show it. Everything runs in the browser.
- **Command line**:

  ```sh
  cargo xtask uf2 --pin 123456 --pin 654321 [--kind jbd] [--name JBD-SP04S034] [--mac A4:C1:37:12:34:56]
  cargo xtask settings bms-hid-nrf52840-s140v6.uf2            # show
  cargo xtask settings bms-hid-nrf52840-s140v6.uf2 --pin 123456 --out mine.uf2
  ```

With a name or address set, the board pairs only with a BMS that matches,
at any signal strength. The name must match the advertised name exactly.

## Releases and the web tool

Pushing a tag `vX.Y.Z` builds every target (`cargo xtask dist`), attaches
`bms-hid-<target>.uf2` and `targets.json` to a GitHub Release, and
republishes the web tool with copies of all release files (browsers can't
download release assets from another site directly). The web tool also
redeploys on pushes to `main` that touch it.

One-time setup: **Settings → Pages → Source: GitHub Actions**.

## Wired UART instead of Bluetooth (JBD only)

Build with `--no-default-features --features uart` (in
`firmware/nrf52840`). The BMS UART ground is the pack's B-, so if the pack
also powers the PC the UART must be isolated.

### Wiring

| nRF52840 | JBD BMS UART |
|---|---|
| P0.06 (TX) | RX |
| P0.08 (RX) | TX |
| GND | GND |

Pins are set in `firmware/nrf52840/src/main.rs`. Check that your
BMS UART runs at 3.3 V before connecting it.
