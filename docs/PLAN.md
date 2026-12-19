# BabelBMS: project plan

Firmware, written in Rust, that reads a battery management system (BMS) and shows
up on a computer over USB as an HID **Power Device**. Windows, macOS and Linux then
treat the pack like a built-in battery or UPS: they show the charge percentage and
charging state, estimate remaining time, and run their own low-battery actions.

- **First BMS:** JBD (Jiabaida / "Xiaoxiang" app), read over BLE, with UART as the second option.
- **Later:** JK BMS (BLE).
- **MCU:** ESP32-S3, SuperMini board first (changed 2026-12-18; was nRF52840).
- **Second output:** VESC BMS emulation on CAN (TWAI + SN65HVD230), added 2026-12-18.

> **Update 2026-12-18.** VESC BMS emulation needs a CAN controller, which the
> nRF52840 lacks. Phil chose the ESP32-S3 (native TWAI, USB OTG and BLE) over
> adding an MCP2515, and nRF52840 support was removed. Sections below that talk
> about the nRF52840, UF2, SoftDevices or `nrf-sdc` are history; the current
> state is in `README.md`, `AGENTS.md` and `docs/wiring.md`. Flashing is now
> through the ESP32-S3 ROM download mode (esptool-js in the web app), and the
> BLE stack is TrouBLE on `esp-radio`.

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

- Changing BMS settings. The controls are switching the charge and discharge
  FETs from the setup app (`FET` command, Phil, 2026-12-18) and the balancer on a
  BMS that reports its switch, JK so far (`FET bal=`, Phil, 2026-12-19);
  everything else stays read-only.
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

Phil's hardware: a small generic AliExpress nRF52840 board, most likely a
"ProMicro nRF52840" / nice!nano clone or a SuperMini. No SWD probe for now.

- **Primary target:** that board, flashed through its **UF2 bootloader** (see below).
- Other boards that work the same way: Seeed XIAO nRF52840 and nice!nano v2.
- **Optional later:** a CMSIS-DAP probe such as the Raspberry Pi Debug Probe (about
  $12), for `probe-rs`, RTT logs and breakpoints. Nothing in the plan depends on it.

### Flashing and debugging without a probe

These boards ship the Adafruit nRF52 UF2 bootloader. Double-tap reset (or short
RST to GND twice), and the board mounts as a USB drive (`NICENANO`, `NRF52BOOT`, or
similar). Copy a `.uf2` file onto it.

- **Check the board first:** `INFO_UF2.TXT` on the drive names the bootloader and
  the SoftDevice it reserves room for. That sets the app start address:
  - `0x26000` for S140 v6.x
  - `0x27000` for S140 v7.x
- We don't use the SoftDevice (`nrf-sdc` links the controller into the app), but
  the bootloader still jumps to that address. `memory.x` therefore starts FLASH there.
- FLASH ends below the bootloader at `0xF4000`.
- RAM starts at `0x20000008` if the bootloader keeps its magic word at the bottom
  of RAM. **[verify]** against the board's bootloader version.
- **Build:** `cargo xtask uf2 [--copy <drive>]` builds the firmware and converts it
  to UF2 with family ID `0xADA52840`.
- **Logs:**
  - Dev builds add a **USB CDC-ACM serial port** next to the HID interface
    (`embassy-usb-logger`, or defmt frames over CDC decoded on the host).
  - Release builds are HID-only, so OS detection isn't affected.
  - M1 tests both, to confirm that a composite device doesn't confuse Windows
    `hidbatt` or macOS.
- **Re-flash without touching the board:** a vendor feature report (and a CDC
  command in dev builds) writes `0x57` to `GPREGRET` and resets. The Adafruit
  bootloader treats that as "stay in UF2 mode".
- **Brick risk is low:** the bootloader region is never written by our image. If an
  app hangs, double-tap reset still works.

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
- Newer modules (2023+) ignore reads until unlocked: app key `0x15`, random
  byte `0x17`, user PIN `0x18` and root password `0x1D`, each encrypted with
  the BMS's MAC and the random byte (`crates/bms-jbd/src/auth.rs`, after
  syssi/esphome-jbd-bms). **Implemented**: after two unanswered reads the
  firmware tries the PIN saved with the pairing (entered in the USB setup
  app), then `123456`, `123123`, `000000`, and saves the one that works with
  the pairing (record v2). **[verify]** on hardware.
- **Finding the BMS automatically** (implemented in `crates/bms-ble` and
  `firmware/esp32/src/ble/`, for every supported BMS alike):
  1. Scan for 8 s. A device with `0xFFE0` plus JK's manufacturer ID
     (`0x0B65` / `0x4B4A`) or a `JK…` name is a JK; `0xFFE0` plus an
     `ANT-BLE…` / `ANT@BLE…` name is an ANT; a `DL-…` name, or a Daly
     manufacturer ID with `DL` / `JHB` in its data, is a Daly. A device
     advertising `0xFF00` is a JBD, unless its name is Seplos V2 (`BP00`–`BP29`)
     or TianPower (`TP_`), which reuse that service. `0xFFE0` alone is ignored
     (HM-10 style modules use it too).
  2. Connect to each candidate, strongest RSSI first, skipping anything below
     -85 dBm. Accept the first one that has the GATT service and answers with
     valid data (`0x03` + `0x04` for JBD, a plausible cell-info frame for JK,
     a status read for Daly and ANT).
  3. Save kind + address to the flash page at `0xF3000`, so later boots connect
     directly. The record survives UF2 updates.
  4. Holding P1.15 to GND at power-up forgets it. (A vendor feature report can
     be added with M7.)
  - If several packs are in range, the first version takes the strongest one.

### 4.2a Reading the BMS's own settings (auto-configuration)

Requirement from Phil: everything we report should come from the BMS settings,
with no manual config. JBD keeps its parameters in EEPROM registers that are read
with the same frame format, wrapped in "factory mode":

1. Enter factory mode: write reg `0x00` with data `56 78`.
2. Read the registers we need (all `u16` big-endian unless noted):

   | Reg | Meaning | Used for |
   |---|---|---|
   | `0x10` | Design capacity (10 mAh) | DesignCapacity |
   | `0x11` | Cycle (full-charge) capacity (10 mAh) | FullChargeCapacity |
   | `0x12` / `0x13` | Cell voltage at 100 % / 0 % (mV) | Chemistry detection, ConfigVoltage |
   | `0x15` | Manufacture date | ManufactureDate |
   | `0x16` | Serial number | iSerial suffix |
   | `0x17` | Cycle count | CycleCount (cross-check with `0x03`) |
   | `0x20`–`0x23` | Cell OV / OV-release / UV / UV-release (mV) | Chemistry detection, FullyCharged / FullyDischarged / ShutdownImminent thresholds |
   | `0x24`–`0x27` | Pack OV/UV and release (10 mV) | sanity checks |
   | `0x2F` | Cell count | ConfigVoltage = cells × nominal cell V |
   | `0x32`–`0x35`, `0x42`–`0x45` | SoC-to-voltage table (cell mV at 80/60/40/20 % and 90/70/50/30 %) | optional voltage-based SoC fallback |
   | `0xA0` / `0xA1` / `0xA2` | Manufacturer / device name / barcode (ASCII, length-prefixed) | iManufacturer / iProduct / iOEMInformation |

3. **Leave factory mode without saving:** write reg `0x01` with `00 00`. Never send
   `28 28`, which commits to EEPROM.

**Chemistry from the cell OV threshold:**

| Cell OV threshold | Chemistry | Nominal cell V |
|---|---|---|
| ≤ 3.0 V | LTO | 2.4 V |
| 3.4–3.75 V | LiFePO4 | 3.2 V |
| ≥ 4.0 V | Li-ion (NMC/LCO) | 3.65 V |

That gives iDeviceChemistry and ConfigVoltage (cells × nominal), and the
mAh → mWh conversion for CapacityMode 1.

**Thresholds:** RemainingCapacityLimit and WarningCapacityLimit default to the
SoC % that the BMS's own voltage table puts at (cell UV + a margin), clamped to
5–15 % and 15–30 %. The OS keeps its own user-set critical level as well.

**Risks [verify] on Phil's unit:**
- Some JBD firmware briefly disables the FETs, or refuses commands, while in
  factory mode. **The pack powers the PC**, so a FET drop would cut the computer.
- Plan: test reading these registers *once* on the bench, with the PC *not*
  powered from the pack, using `tools/host-sim` or the phone app, before the
  firmware does it automatically.
- If factory mode is unsafe on this firmware, fall back to what's available
  without it:
  - `0x03`: nominal capacity, cell count, cycles, date
  - `0x05`: model string
  - chemistry from the max cell voltage seen over time
- Read the settings once per connect and cache them in flash. Re-read only when
  the BMS address or `0x05` string changes.

**USB enumeration order:** the HID strings and the descriptor (CapacityMode) are
fixed when the device enumerates. On boot:
1. Read the cached settings from flash.
2. If there are none, hold the USB pull-up off (the nRF52840 controls it in
   software) for up to about 15 s while trying to read the BMS. Then enumerate,
   with defaults if that timed out.
3. If later settings change anything visible to the OS, soft-disconnect and
   re-enumerate once.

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
- **Phil's setup is exactly this case: the pack powers the PC.** So the wired UART
  link is **isolated-only**: the docs and the setup app say so wherever it is
  offered.
- Implemented (`crates/bms-uart`, `firmware/esp32/src/uart.rs`): UART1 on
  GPIO6 (TX) / GPIO7 (RX), 9600 8N1, chosen at run time in the setup app
  (`LINK via=uart proto=jbd|daly`, saved in nvs sector 4). JBD uses the same
  frames as BLE (no PIN on UART). Daly uses the older `A5` protocol (`0x90`
  SoC, `0x93` FETs and remaining capacity, `0x94` counts, `0x95` cells,
  `0x96` temperatures, `0x50` rated capacity when answered); current above
  the 30000 offset is discharge (python-daly-bms, dbus-serialbattery); host
  address `0x80`, then `0x40` if the board stays silent.

### 4.4 JK BMS (implemented, `crates/bms-jk`)

- BLE service `0xFFE0`, characteristic `0xFFE1` (newer modules have two
  `0xFFE1` characteristics: one write, one notify; the firmware picks them by
  their properties). Requests are 20-byte `AA 55 90 EB` frames with a sum8
  checksum; responses are 300-byte `55 AA EB 90` frames: `0x01` settings,
  `0x02` cell info (streamed about once a second after one `0x96` request),
  `0x03` device info (`0x97`).
- Layouts: JK02_24S (firmware ≤ 10.x) and JK02_32S (≥ 11.x, most fields 32
  bytes later). The firmware version is only a hint; the layout is confirmed
  by checking that the pack voltage matches the sum of the enabled cells.
- JK04 (old JK-B2A16S / JK-B5A24S active balancers) is not supported: no
  current or SoC.
- Test fixtures are real captures from aiobmsble's test suite (24S fw 10.08,
  32S fw 11.48, 15.38, 19.05, 19.27). The RS485/UART protocol is different and
  not covered.

### 4.5 Daly smart BMS (implemented, `crates/bms-daly`)

- BLE service `0xFFF0`, notify `0xFFF1`, write `0xFFF2`. Modbus style reads
  (function `0x03`, CRC-16/MODBUS), register map from syssi/esphome-daly-bms.
- Two variants: `D2` (requests and answers start with `D2`, 62 status
  registers, up to 32 cells) and `0x81` (answers start with `51`, 64 + 62
  registers, up to 48 cells). The firmware tries `D2`, then `0x81`.
- Capacity: the rated capacity register (`0x80` on D2, `0x0109` on 0x81) is
  read once per connection. Without it, full capacity is remaining capacity
  divided by SoC, both from the BMS.
- Faults come from the "critical" alarm bits only. Packs over 32 cells are
  refused rather than reported in part (not planned). Reading needs no password.
- The older Daly `A5` UART protocol is read over the wired link
  (`bms_daly::a5`, see 4.3). Fixtures are aiobmsble captures of both
  variants.

### 4.6 ANT BMS (implemented, `crates/bms-ant`)

- BLE service `0xFFE0`, characteristic `0xFFE1` for both directions. Frames
  `7E A1 <fn> <addr LE> <len> <data> <CRC-16/MODBUS LE> AA 55`; answers set
  bit 4 of the function. Status: `0x01` (address 0, length `0xBE`), device
  info: `0x02` (address `0x026C`, length `0x20`). Some firmware adds a second,
  separately checked "extra section" to device info answers.
- Field positions after the cell voltages move with the cell and NTC counts.
  Capacities are in µAh; the cycle count is lifetime charge divided by design
  capacity, as the BMS has no cycle counter of its own.
- Reading needs no password (the `0x23` login only guards writes). The legacy
  ANT protocol (`AA 55 AA FF` answers) is not covered (not planned). Fixtures are
  aiobmsble captures (22S, 4 NTCs).

---

## 5. Host side: USB HID Power Device

### 5.1 How each OS picks it up

| OS | Driver/consumer | What the user sees | Notes |
|---|---|---|---|
| **Windows 10/11** | `hidbatt.sys` binds to top-level collection **Usage Page `0x84` (Power Device), Usage `0x04` (UPS)** | A battery in the taskbar flyout. It joins the **composite system battery**, and power-plan low/critical actions apply | No driver needed. Stock `hidbatt` ignores `CycleCount` and `Temperature` (forderud/HidBattery ships an optional filter driver for those). Several UPS collections show up as several batteries, but per-battery % has been reported broken. Use **one** battery. |
| **macOS** | IOHIDFamily UPS plugin (`IOUPSPlugin`) → powerd | A UPS in Battery settings. On desktop Macs, battery % in the menu bar. Low-battery shutdown options | No driver. Capacity semantics differ (see §5.3). **[verify]** |
| **Linux** | Kernel exposes `/dev/usb/hiddev*` for non-input application collections. **UPower**'s HID backend reads UPS usages from it, once udev tags the device with `UPOWER_BATTERY_TYPE=ups` (UPower's hwdb, generated by NUT, lists known UPS IDs; ours isn't) | A UPS in GNOME/KDE power settings. Critical action through UPower/logind | Ship `contrib/linux/90-babel-bms.hwdb`. The NUT `usbhid-ups` driver also works. The kernel's own `hid-input` battery (usage `0x85:0x65`) is **device scope** (a peripheral), and `hid-input` binds only devices with an input application collection (`IS_INPUT_APPLICATION`), so a UPS-only device gets **no kernel battery at all**. A system-scope HID battery isn't upstream (LKML, June 2026: the HID battery code assumes a separate device). |

**What this means:** Windows gives the "internal battery" experience. macOS and
Linux give "UPS". That's still what drives the OS's low-power behaviour there.

**macOS reads the power source from `ACPresent` alone** (checked in Apple's
IOHIDFamily source, `IOHIDLib/IOHIDUPSClass.m`): `ACPresent = 1`, or
`Charging` without `Discharging`, is "AC Power"; anything else is "Battery
Power", which raises the "running on UPS power" alert. It ignores
`BatteryPresent` and `ShutdownImminent`. Two consequences in the firmware:

- With no BMS data the status report keeps `ACPresent` set (and
  `BatteryPresent` clear). Clearing every bit read on macOS as a UPS on
  battery at 0 %, right after plugging in, before the BMS answered.
- When the board claims battery power is a setting (`hid_power::OnBattery`,
  the setup app's Computer tab): *whenever the pack discharges* (the Windows
  laptop-battery experience), *only when low* (default: external power until
  the warning level, with 3 points of hysteresis, so macOS and Linux don't
  alert at plug-in but still warn and shut down), or *never*. Switching the
  battery off swaps the descriptor for a vendor-defined collection (same USB
  interfaces) and restarts the board. A real "internal battery" on macOS or
  Linux isn't possible from USB HID. macOS: `ioupsd` (Apple's
  PowerManagement source) types a HID power device as UPS, or as an
  accessory when its top-level usage is `0x84:0x06` Peripheral Device;
  `pmconfigd/UPSLowPower.c` shows the UPS alert on every switch to battery
  power and skips UPS shutdown on Macs with their own battery. Linux: see
  the table above.

### 5.2 Report descriptor design

There's one Application collection, `Power Device / UPS`, holding a
`PowerSummary`-style logical collection with Battery System usages, plus a
`PresentStatus` bit-field collection. The layout follows the pattern that is
known to work on all three OSes (Bratchik's HIDPowerDevice and forderud's
HidBattery): **one report ID per value**, with values that change at runtime
present as **both an Input and a Feature item** under the same report ID.

We write our own descriptor in `hid-power`. We don't copy those LGPL/MIT sources.

> **Current scaffold vs this table:** the skeleton in `crates/hid-power` starts
> with a compact 3-report layout:
> - report 1: status bits, %, times
> - report 2: voltage, current, temperature
> - report 3: feature report with capacity mode, limits and cycles
>
> It also includes `AbsoluteStateOfCharge` (`85:65`). M1 tests that layout on all
> three OSes first. If Windows `hidbatt` or macOS misreads values, switch to the
> one-value-per-report layout below. Drop `85:65` if Linux shows a duplicate
> peripheral battery (§5.1).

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
| ACPresent | The pack powers the PC, so "on AC" means a charger is feeding the pack: current > +deadband, or net current ≈ 0 with charge FET on and SoC ≥ 99 % (charger holding the pack full). Otherwise the PC is "on battery" |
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
  bms-jk/                  # no_std: JK BLE frames
  bms-daly/                # no_std: Daly BLE (Modbus style) frames, D2 and 0x81 variants
  bms-ant/                 # no_std: ANT BLE frames (2021+ protocol)
  hid-power/               # no_std: descriptor builder (per CapacityMode), report structs,
                           #         BatteryState → reports, units constants
  transport/               # (planned) byte-link traits for UART/BLE, if a shared abstraction pays off
firmware/
  nrf52840/                # separate Cargo workspace: embassy-nrf, embassy-usb, trouble-host + nrf-sdc,
                           # .cargo/config.toml (thumbv7em-none-eabihf), memory.x for the UF2 bootloader offset,
                           # UF2 conversion + copy-to-drive helper (probe-rs runner optional)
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
- **On-device:** logs over USB CDC-ACM in dev builds (no probe available). RTT
  with `probe-rs` only if a probe is added later.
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
| **M1** | **USB HID UPS with synthetic data** on nRF52840 | UF2 build/flash pipeline works on Phil's board (correct app offset, re-enter bootloader from firmware). The board enumerates, and Windows/macOS/Linux show a battery/UPS whose % ramps through a fake charge/discharge cycle. Dev build adds CDC logging without breaking detection |
| M2 | Descriptor finalised + OS matrix | Units, CapacityMode default and update policy settled. Matrix results written to `docs/os-support.md` |
| M3 | `bms-jbd` codec (host-only) | Parser and reassembler pass tests on real captures from Phil's BMS (taken with the phone app's BT log or a USB-UART dongle + `host-sim`) |
| M4 | BLE link to JBD + auto-detect | Firmware finds the JBD by scan, saves its address, and streams live `BatteryState` over CDC logs. The factory-mode settings read was bench-tested first with the PC not on the pack, then enabled (or the fallback is used). **Code done (scan, pairing, polling; settings from `0x03` only, no factory mode); needs a hardware test** |
| M5 | End-to-end | Live pack data with auto-derived chemistry, capacities, thresholds and strings shows in all three OSes. Estimator smoothing tuned |
| M6 | Robustness | Reconnect, comms-lost, watchdog, protection → status flags, LED. 24 h soak without a stall |
| M7 | Overrides (optional) | Settings are auto-detected. This adds overrides only (pick among several BMSes, CapacityMode, deadband). **Picking the BMS and its PIN is done: USB serial console (`crates/bms-console`) + the Web Serial setup app (`tools/setup-app`)** |
| M8 | Isolated UART transport (optional) | Same data over wired UART through a digital isolator |
| M9 | JK BMS (BLE) | `bms-jk` + source selection at runtime. **Code done (kind chosen from the advertisement and GATT service); needs a hardware test** |
| M10 | Release | pid.codes PID, UF2 builds for the chosen board, user docs (flashing, udev rule). **Release workflow (per-target UF2s on tag) and the GitHub Pages setup app (pairing, live data, firmware install) are done** |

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

**Answered by Phil (2026-12-17)**

- The pack powers the PC. This sets the ACPresent semantics, and wired UART is
  isolated-only.
- The BMS is a generic AliExpress JBD in a DIY pack. All parameters are
  auto-detected from the BMS settings (§4.2a).
- The MCU is a small AliExpress nRF52840 board with no SWD probe. UF2 bootloader
  flashing, logs over USB CDC in dev builds.

**Still open**

1. **No JBD BT module is fitted** (Phil, 2026-12-17), and the hardware isn't on hand
   right now. There are two paths:
   - **(a) Recommended:** buy the matching JBD Bluetooth module (a few dollars;
     check the UART connector type) and keep the isolated BLE design.
   - **(b)** Use the isolated-UART build (M8 moves before M4).

   Decide when the hardware is back. Until then, M1 (synthetic HID), M2 and M3
   (codec against published frame examples) need no BMS.
2. What's in the board's `INFO_UF2.TXT` (sets the app start address)? Check when
   the board is on hand. Until then, `memory.x` defaults to `0x26000` (S140 v6.1.1).
3. Can you take one capture of the BMS traffic (phone app BT log, or a USB-UART
   dongle with the PC *not* powered from the pack) for the M3 test fixtures?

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
