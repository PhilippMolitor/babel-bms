# bms-hid: project plan

Firmware, written in Rust, that reads a battery management system (BMS) and shows
up on a computer over USB as an HID **Power Device**. Windows, macOS and Linux then
treat the pack like a built-in battery or UPS: they show the charge percentage and
charging state, estimate remaining time, and run their own low-battery actions.

- **First BMS:** JBD (Jiabaida / "Xiaoxiang" app), read over BLE, with UART as the second option.
- **Later:** JK BMS (BLE).
- **MCU:** nRF52840 (decided 2026-12-17).

Status: draft. Sections marked **[verify]** are assumptions to check on real
hardware or a real OS before we rely on them.

---

## 1. Goals and non-goals

**Goals**

1. Plug into any PC over USB and get a battery or UPS shown by the OS with **no host
   driver** on Windows and macOS, and at most a udev rule on Linux.
2. Report as much as the OS will take: percentage, remaining and full capacity,
   charging/discharging/AC state, time to empty and time to full, voltage, current,
   temperature, cycle count, health and fault flags.
3. Let the OS react the way it does for a real battery: low-battery warnings,
   critical-battery hibernate or shutdown, power-plan switching.
4. Keep the protocol and HID logic in `no_std` crates that run under `cargo test` on
   the host, so most of the logic is tested without hardware.

**Non-goals for now**

- Controlling the BMS (switching FETs, changing settings). Read-only first.
- A vendor host app. The OS's own battery UI is the UI.
- Wi-Fi or cloud features.

---

## 2. MCU choice

USB **device** support for HID is required. BLE is very useful because it's the
easiest and safest way to reach the BMS (see §4.3).

| Candidate | USB device | BLE | Rust support | Verdict |
|---|---|---|---|---|
| **nRF52840** | Native FS USB | BLE 5 (central + peripheral) | `embassy-nrf` + `embassy-usb` are mature. BLE via `trouble-host` + `nrf-sdc`, or `nrf-softdevice` | **Chosen.** Only option with mature Rust support for both radio and USB on one chip. Low power, cheap boards. |
| ESP32-S3 | USB OTG FS | BLE 5 + Wi-Fi | `esp-hal` USB OTG with `embassy-usb`; BLE via `esp-radio` + `trouble-host` | Workable runner-up. Radio stack is a binary blob, and its USB+BLE Rust story is younger. |
| RP2350 / RP2040 + CYW43 (Pico 2 W / Pico W) | Native FS USB | BLE through the CYW43439 over SPI | `embassy-rp` USB is solid; `cyw43` BLE (HCI for `trouble`) is newer | Works, but the radio is a second chip with more moving parts. A plain RP2040/RP2350 is fine for a **UART-only** build. |
| ESP32-C3 / C6 / H2 | **No** (USB-Serial/JTAG only) | BLE | Good | **Not usable.** These chips can't present a custom HID device. |
| ESP32-S2 | USB OTG | No BLE | OK | UART only, no advantage over RP2040. |

### Boards (nRF52840)

- **Development:** nRF52840-DK (on-board J-Link, works with `probe-rs`), or any board
  below plus a CMSIS-DAP probe such as the Raspberry Pi Debug Probe.
- **Target hardware (pick one):**
  - Seeed XIAO nRF52840: tiny, USB-C, UF2 bootloader.
  - nice!nano v2 or "ProMicro nRF52840" clones: cheap, USB-C, UF2 bootloader.
  - Nordic nRF52840 Dongle (PCA10059) or the makerdiary nRF52840 MDK USB dongle:
    plugs straight into a USB-A port, which fits "dongle that makes the PC see a battery".
- Flash and memory layout depend on the bootloader. A UF2 bootloader with a
  SoftDevice reservation puts the app at an offset (for example `0x27000`). Keep
  `memory.x` per board, with SWD flashing at `0x0` as the default.

---

## 3. System overview

```
 ┌───────────┐  BLE (GATT FF00)  ┌──────────────────────── nRF52840 ───────────────────────┐   USB FS   ┌──────────┐
 │  JBD BMS  │◄─────────────────►│ ble_task ──► jbd codec ──► BatteryState ──► hid_task    │◄──────────►│  Host OS │
 │ (+BT mod) │   or UART 9600    │ (trouble)    (bms-jbd)     (bms-core,       (hid-power │  HID Power │ (battery │
 └───────────┘  (isolated!)      │                            Watch<>)          +embassy-  │   Device   │   / UPS) │
                                 │                            estimator         usb)       │            └──────────┘
                                 │ led_task, watchdog, config (flash)                       │
                                 └──────────────────────────────────────────────────────────┘
```

Data flow:

1. The **source task** (BLE or UART) polls the BMS, decodes frames into a
   `BatteryState`, and publishes it to an `embassy_sync::watch::Watch`.
2. The **estimator** smooths current and computes time-to-empty and time-to-full.
3. The **HID task** sends Input reports on change (and at least every few
   seconds), and answers `GET_REPORT(Feature)` requests from the latest snapshot.

---

## 4. BMS side

### 4.1 JBD protocol (UART and BLE share the same frames)

**Request:** `DD A5 <reg> <len> [data…] <chk_hi> <chk_lo> 77`

**Response:** `DD <reg> <status> <len> [data…] <chk_hi> <chk_lo> 77`. Status `00` means OK.

**Checksum:** `0x10000 - sum(bytes from <reg>/<status> through the last data byte)`,
big-endian. For example, `DD A5 03 00 FF FD 77`.

| Reg | Content | Poll rate |
|---|---|---|
| `0x03` | Basic info (below) | every 1–2 s |
| `0x04` | Cell voltages, `u16` mV × N | every 5–10 s |
| `0x05` | Hardware/model string (ASCII) | once on connect |

**`0x03` payload** (all big-endian):

| Offset | Field | Unit |
|---|---|---|
| 0 | Total voltage `u16` | 10 mV |
| 2 | Current `i16` (+ charge / − discharge) | 10 mA |
| 4 | Remaining capacity `u16` | 10 mAh |
| 6 | Nominal (full) capacity `u16` | 10 mAh |
| 8 | Cycle count `u16` | |
| 10 | Production date `u16` | `(y-2000)<<9 \| m<<5 \| d` |
| 12 | Balance status cells 1–16 `u16`, then 17–32 `u16` | bitmask |
| 16 | Protection status `u16` | bitmask: cell/pack OV/UV, charge/discharge OT/UT, OC, short, AFE error, FET lock |
| 18 | Software version `u8` | |
| 19 | RSOC `u8` | % |
| 20 | FET status `u8` | bit0 charge, bit1 discharge |
| 21 | Cell count `u8` | |
| 22 | NTC count `u8` = n | |
| 23 | n × NTC temperature `u16` | 0.1 K (subtract 2731) |
| 23+2n | Optional extended fields on newer firmware (humidity, alarms, full-charge capacity, balance current) | **[verify]** with captures |

The parser must accept any length ≥ the fixed part and ignore unknown trailing bytes.

### 4.2 BLE transport

- The JBD "BT module" is a UART-to-BLE bridge plugged into the BMS UART port.
  This means **BLE and wired UART are mutually exclusive on most boards**, unless
  the board has a second (RS485) port.
- GATT service `0xFF00`, notify characteristic `0xFF01` (responses), write
  characteristic `0xFF02` (requests). **[verify]** on Phil's unit.
- Responses arrive split across 20-byte notifications. Reassemble on `0xDD`,
  using the length byte and the `0x77` terminator, with a timeout, and resync on
  garbage.
- Some newer modules ask for a password or auth handshake (seen as "123456" or
  "000000" in the wild). Plan a hook, implement it only if Phil's module needs it.
- Targeting: connect to a configured MAC address first. Later, scan by advertised
  name prefix and pick by RSSI.

### 4.3 UART transport and electrical safety

- 9600 8N1, 3.3 V TTL on a 4-pin JST connector. **[verify]** the voltage level per board.
- ⚠️ **The BMS UART ground is B− (pack negative), on the cell side of the low-side
  protection MOSFETs.** If the USB host is powered from that same pack (through
  P−), tying B− to USB ground **bridges the BMS's discharge/charge FETs**. That
  defeats over-current and short-circuit protection. A wired UART link therefore
  needs a **digital isolator** (for example ADuM1201 or ISO7721) with isolated
  power on the BMS side, or the MCU must run only from the BMS side and talk to
  the host through an isolated USB path.
- That's why **BLE is the default transport**: it's galvanically isolated for free.

### 4.4 JK BMS (later)

- BLE service `0xFFE0`, characteristic `0xFFE1`. Frames start with
  `55 AA EB 90`, and the cell-info frame is about 300 bytes.
- Several layouts exist by hardware generation (JK02 24S, JK02 32S, JK04). The
  RS485/UART protocol is different.
- Same `BatterySource` trait, new crate `bms-jk`.

---

## 5. Host side: USB HID Power Device

### 5.1 How each OS picks it up

| OS | Driver/consumer | What the user sees | Notes |
|---|---|---|---|
| **Windows 10/11** | `hidbatt.sys` binds to top-level collection **Usage Page `0x84` (Power Device), Usage `0x04` (UPS)** | A battery in the taskbar flyout. It joins the **composite system battery**, and power-plan low/critical actions apply | No driver needed. Stock `hidbatt` ignores `CycleCount` and `Temperature` (forderud/HidBattery ships an optional filter driver for those). Several UPS collections show up as several batteries, but per-battery % has been reported broken. Use **one** battery. |
| **macOS** | IOHIDFamily UPS plugin (`IOUPSPlugin`) → powerd | A UPS in Battery settings. On desktop Macs, battery % in the menu bar. Low-battery shutdown options | No driver. Capacity semantics differ (see §5.3). **[verify]** |
| **Linux** | Kernel exposes `/dev/usb/hiddev*` for non-input application collections. **UPower**'s HID backend reads UPS usages from it, once udev tags the device with `UPOWER_BATTERY_TYPE=ups` | A UPS in GNOME/KDE power settings. Critical action through UPower/logind | Ship `contrib/linux/99-bms-hid.rules`. The NUT `usbhid-ups` driver also works. The kernel's own `hid-input` battery mapping (usage `0x85:0x65`, `0x85:0x44`) makes a **device-scope** (peripheral) battery, so avoid `AbsoluteStateOfCharge` unless we want a peripheral battery as well. |

**What this means:** Windows gives the "internal battery" experience. macOS and
Linux give "UPS". That's still what drives the OS's low-power behaviour there.

### 5.2 Report descriptor design

There's one Application collection, `Power Device / UPS`, holding a
`PowerSummary`-style logical collection with Battery System usages, plus a
`PresentStatus` bit-field collection. The layout follows the pattern that is
known to work on all three OSes (Bratchik's HIDPowerDevice and forderud's
HidBattery): **one report ID per value**, with values that change at runtime
present as **both an Input and a Feature item** under the same report ID.

We write our own descriptor in `hid-power`. We don't copy those LGPL/MIT sources.

| Report ID | Usage (page:id) | Type | Size | Units / source |
|---|---|---|---|---|
| 1 | `84:FE` iProduct | F const | 8 | USB string index |
| 2 | `84:FF` iSerialNumber | F const | 8 | string, from FICR `DEVICEID` |
| 3 | `84:FD` iManufacturer | F const | 8 | string |
| 4 | `85:89` iDeviceChemistry | F const | 8 | string ("LiFePO4", "LiIon"), from config |
| 5 | `85:8B` Rechargeable | F const | 8 | 1 |
| 6 | `85:2C` CapacityMode | F const | 8 | 0 = mAh, 1 = mWh, **2 = %** (see §5.3) |
| 7 | `85:83` DesignCapacity | F | 16–32 | BMS nominal capacity |
| 8 | `85:67` FullChargeCapacity | F | 16–32 | BMS full capacity (learned, if exposed) |
| 9 | `85:66` RemainingCapacity | I + F | 16–32 | BMS remaining |
| 10 | `85:8C` WarningCapacityLimit | F (rw) | 16–32 | config, default 20 % |
| 11 | `85:29` RemainingCapacityLimit | F (rw) | 16–32 | config, default 8 % |
| 12 | `85:8D`/`8E` CapacityGranularity1/2 | F const | 8 | 1 |
| 13 | `85:68` RunTimeToEmpty | I + F | 16–32 | s, estimator |
| 14 | `85:6A` AverageTimeToFull | F | 16–32 | s, estimator |
| 15 | `85:6B` CycleCount | F | 16 | BMS |
| 16 | `85:85` ManufactureDate | F | 16 | BMS date, already HID-encoded |
| 17 | `84:30` Voltage | I + F | 16–32 | mV |
| 18 | `84:31` Current | I + F | 16–32 signed | mA |
| 19 | `84:36` Temperature | F | 16 | 0.1 K, max NTC |
| 20 | `84:40` ConfigVoltage | F const | 16–32 | nominal pack voltage |
| 21 | `84:02` PresentStatus bitfield | I + F | 16 | `Charging 85:44`, `Discharging 85:45`, `ACPresent 85:D0`, `BatteryPresent 85:D1`, `BelowRemainingCapacityLimit 85:42`, `RemainingTimeLimitExpired 85:43`, `FullyCharged 85:46`, `FullyDischarged 85:47`, `NeedReplacement 85:4B`, `ShutdownImminent 84:69`, `CommunicationLost 84:73`, `Overload 84:65`, `OverTemperature 84:6A`, `InternalFailure 84:62`, padding |

**Units trap:** the HID "SI Linear" unit system is **CGS**, so 1 V is 10⁷ base
units. Voltage in mV uses unit `0x00F0D121` with exponent **4**. Current in mA uses
unit `0x00100001` with exponent **−3**. Temperature in 0.1 K uses `0x00010001` with
exponent **−1**. Time in s uses `0x00001001` with exponent 0. Encode these in
`hid-power` as typed constants and unit-test them against a descriptor parser.

**Update policy:**
- Send an Input report for each changed ID, at most every 500 ms per ID.
- Send all Input reports every 10 s as a heartbeat.
- Feature reads always come from the latest snapshot.
- Input endpoint interval: 10 ms.

**USB identity:**
- Use VID `0x1209` (pid.codes). The `0x0001` test PID is for development only;
  request a real PID before release.
- Fill in iManufacturer, iProduct and iSerial. Windows and macOS show them.
- Unique serial per board.

### 5.3 Capacity mode: percent vs mWh **[verify]**

- **% mode (`CapacityMode=2`)**
  - Simplest. Known to work on macOS and on Windows desktops.
  - Downside: on a Windows *laptop* with its own battery, the composite battery
    weights this pack as "100 units". Bratchik's issue #11 recommends switching to mWh there.
  - Resolution is 1 %.
- **mWh mode (`CapacityMode=1`)**
  - Correct weighting in Windows' composite battery.
  - Finer resolution: JBD reports 10 mAh steps.
  - Remaining energy is `remaining_mAh × nominal_pack_V`, using nominal rather
    than live voltage so the % doesn't jitter.
  - macOS may then show a wrong % if it assumes percent. To check in M2.
- **Plan:** `hid-power` supports both, selected at runtime from config. The
  descriptor is built per mode, so a mode change re-enumerates. Default to mWh
  if macOS handles it correctly, otherwise default to %.

### 5.4 Mapping BMS → HID

| HID | Derived from |
|---|---|
| Remaining / FullCharge | JBD remaining and nominal (or extended full-charge) capacity. % = remaining/full, which is finer than JBD's integer RSOC. Clamp to RSOC ±1 % to avoid disagreeing with the BMS. |
| Charging / Discharging | Sign of current with a deadband (±100 mA by default) **and** FET state |
| ACPresent | Not discharging (current ≥ −deadband). Configurable, see Q1 |
| FullyCharged | % ≥ 99 and \|I\| < deadband, or a cell-OV protection flag |
| FullyDischarged | % ≤ 1, or a UV protection flag |
| RunTimeToEmpty | `remaining_mAh / EMA(discharge mA)`, clamped. Shown as 0xFFFF/max when not discharging |
| AverageTimeToFull | `(full − remaining) / EMA(charge mA)`, with a CV-taper fudge above 90 % |
| BelowRemainingCapacityLimit / ShutdownImminent | % ≤ RemainingCapacityLimit, or any undervoltage protection active |
| Overload / OverTemperature / InternalFailure | Protection bits for OC/short, OT, AFE/FET error |
| NeedReplacement | Full/design < 60 % (configurable) |
| CommunicationLost | No valid frame for more than 10 s. Keep the last values. After 60 s, also clear BatteryPresent |

---

## 6. Crate layout

Agreed with the monorepo thread. Paths are the source of truth there.

```
Cargo.toml                 # host workspace: crates/*, `cargo test` on x86
crates/
  bms-core/                # no_std: BatteryState, units, BatterySource trait, estimator, flags
  bms-jbd/                 # no_std: JBD frame builder/parser, reassembler, register decoding
  bms-jk/                  # (planned) JK BLE frames
  hid-power/               # no_std: descriptor builder (per CapacityMode), report structs,
                           #         BatteryState → reports, units constants
  transport/               # (planned) byte-link traits for UART/BLE, if a shared abstraction pays off
firmware/
  nrf52840/                # separate Cargo workspace: embassy-nrf, embassy-usb, trouble-host + nrf-sdc,
                           # .cargo/config.toml (thumbv7em-none-eabihf, probe-rs runner), memory.x per board
tools/
  host-sim/                # (planned) std CLI: replay captured JBD frames, or talk to a BMS via USB-UART,
                           # print decoded state and the HID reports we would send
contrib/linux/99-bms-hid.rules   # (planned) UPower UPS udev rule
docs/PLAN.md
```

Rules:
- Library crates are `#![no_std]`, with no allocator and `heapless` for buffers.
- `defmt` is an optional feature.
- Error types are `Copy` enums.
- Keep `embassy-*` out of library crates, so they stay HAL-independent and
  host-testable.

### Firmware tasks (Embassy)

| Task | Job |
|---|---|
| `usb_task` | Runs `embassy_usb::UsbDevice`. |
| `hid_task` | `HidReaderWriter` with our descriptor. A `RequestHandler` serves `get_report(Feature(id))` from the `Watch` snapshot and accepts `set_report` for the rw limits. Writes Input reports per the update policy. |
| `bms_task` | Owns the BLE central (trouble). Scan/connect, discover `FF00`, subscribe `FF01`, request loop with timeouts, reconnect with backoff. Publishes `BatteryState`. |
| `led_task` | Status LED: blinking = searching, solid = linked, fast = comms lost. |
| watchdog | Fed by `hid_task` and `bms_task` liveness. |

---

## 7. Testing

- **Host unit tests:**
  - JBD checksum, builder, and parser against captured real frames (`fixtures/*.hex`).
  - Reassembler with random fragmentation (`proptest`).
  - Estimator edge cases.
  - BatteryState → reports golden tests.
- **Descriptor validation:**
  - Parse our descriptor in tests with a Rust HID descriptor parser and assert
    usages, units and report sizes.
  - Also check it once with `hid-decode` (hid-tools) and the usb.org HID Descriptor Tool.
- **On-device:** `defmt` logs over RTT with `probe-rs`.
- **OS matrix (manual, per milestone):** Windows 11 laptop, Windows desktop,
  macOS laptop, macOS desktop, Linux GNOME and KDE. For each, check:
  - Enumerates without a driver.
  - % is correct.
  - Charging/discharging/AC is correct.
  - Time estimate is shown.
  - The low/critical action fires.
  - Unplug and replug behave.
  - Comms-lost behaves.
- **CI:**
  - `cargo fmt --check`, `clippy -D warnings`, and `cargo test` for the host workspace.
  - `cargo build --release` for `firmware/nrf52840`.
  - Later, attach UF2 artifacts to releases.

---

## 8. Milestones

The highest risk is "does the OS show it the way we want", so that's proven
first with fake data, before any BMS work.

| # | Milestone | Done when |
|---|---|---|
| M0 | Monorepo skeleton + CI (monorepo thread) | `cargo test` at root and firmware build pass in CI |
| **M1** | **USB HID UPS with synthetic data** on nRF52840 | Board enumerates, and Windows/macOS/Linux show a battery/UPS whose % ramps through a fake charge/discharge cycle |
| M2 | Descriptor finalised + OS matrix | Units, CapacityMode default and update policy settled. Matrix results written to `docs/os-support.md` |
| M3 | `bms-jbd` codec (host-only) | Parser and reassembler pass tests on real captures from Phil's BMS (taken with the phone app's BT log or a USB-UART dongle + `host-sim`) |
| M4 | BLE link to JBD | Firmware connects to the JBD BT module and streams live `BatteryState` over defmt |
| M5 | End-to-end | Live pack data shows in all three OSes. Estimator smoothing tuned |
| M6 | Robustness | Reconnect, comms-lost, watchdog, protection → status flags, LED. 24 h soak without a stall |
| M7 | Runtime config | BMS MAC/name, chemistry, CapacityMode, thresholds and deadband, set over a vendor-defined HID feature report (no extra USB class) with a small `tools/` CLI. Stored in flash (`sequential-storage`) |
| M8 | Isolated UART transport (optional) | Same data over wired UART through a digital isolator |
| M9 | JK BMS (BLE) | `bms-jk` + source selection at runtime |
| M10 | Release | pid.codes PID, UF2 builds for the chosen board, user docs (flashing, udev rule) |

M1 and M3 can run in parallel: M3 needs only a capture of BMS traffic.

---

## 9. Risks and open questions

- **BLE stack on nRF52840:** use `trouble-host` + `nrf-sdc` (Rust host, Nordic's
  qualified controller), with `nrf-softdevice` (S140) as the fallback.
  - Spike in M1/M4: USB VBUS detection alongside MPSL (`HardwareVbusDetect` vs
    `SoftwareVbusDetect`).
  - Spike in M1/M4: interrupt priority setup.
- **macOS capacity semantics** and whether the menu-bar battery appears on laptops.
  To find out in M2.
- **Linux shows a UPS, not a laptop battery.** Making it a true "system" battery
  would need kernel work (HID-UPS → `power_supply` with system scope; upstream
  discussion as of mid-2026 points that way) or a HID-BPF program. Out of scope for now.
- **Windows ignores CycleCount and Temperature** without the optional filter driver.
  We report them anyway.
- **JBD firmware variance:** extended `0x03` fields, BLE auth on newer modules.
  Captures from the real unit settle this.

**Questions for Phil**

1. **What does the pack power?** Is it the same computer the dongle plugs into
   (a laptop or mini-PC running from the pack), or a separate load? This sets
   ACPresent and Discharging semantics and how much the UART isolation issue matters.
2. Which JBD model, and is the stock BT module fitted? What is the cell
   chemistry and series count?
3. Which nRF52840 board, and do you have an SWD probe?

---

## 10. References

- USB HID Usage Tables, Power Device (`0x84`) and Battery System (`0x85`) pages,
  and *USB Device Class Definition for Power Devices* v1.0 — <https://usb.org/sites/default/files/pdcv10.pdf>
- Microsoft: top-level collections opened by Windows (`0x84:0x04` = HID UPS battery) —
  <https://learn.microsoft.com/en-us/windows-hardware/drivers/hid/top-level-collections-opened-by-windows-for-system-use>
- Notes on what HidBatt supports — <https://community.osr.com/t/documentation-on-what-hidbatt-support-nut-bridge/59730>
- Multi-battery % issue on Windows — <https://learn.microsoft.com/en-us/answers/questions/719771/usb-hid-power-device-indication-issue>
- Known-working HID UPS reference (Arduino) — <https://github.com/abratchik/HIDPowerDevice>
- HID battery emulator + HidBattExt driver — forderud/HidBattery (GitHub)
- Linux: HID battery-system mapping patches —
  <https://lore.kernel.org/all/20221124175937.7631-1-jose.exposito89@gmail.com/T/>,
  and the HID-UPS → power_supply discussion — <https://lkml.iu.edu/2606.0/01309.html>
- UPower HID UPS backend — <https://gitlab.freedesktop.org/upower/upower/-/blob/v0.99.18/src/linux/up-device-hid.c>
- macOS UPS handling — <https://eclecticlight.co/2024/06/21/how-macos-keeps-an-eye-on-ups-and-wireless-devices/>
- JBD protocol in practice — <https://github.com/syssi/esphome-jbd-bms>
- TrouBLE (Rust BLE host) — <https://github.com/embassy-rs/trouble>
