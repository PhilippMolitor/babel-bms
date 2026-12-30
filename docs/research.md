# BabelBMS: protocol and USB battery research

What was learned about the BMS protocols and about how Windows, macOS and Linux treat a USB HID Power Device. These are research notes: for what the firmware does, the code and its doc comments are the reference (`crates/*`, `docs/development.md`). Points marked **[verify]** are assumptions that still need a real BMS or a real computer.

## 1. BMS side

### 1.1 JBD protocol (UART and BLE share the same frames)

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

### 1.2 BLE transport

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
- **Recognising a BMS** (implemented in `crates/bms-ble` and
  `firmware/esp32/src/ble/`, for every supported BMS alike):
  1. The setup app asks for a scan. A device with `0xFFE0` plus JK's manufacturer ID
     (`0x0B65` / `0x4B4A`) or a `JK…` name is a JK; `0xFFE0` plus an
     `ANT-BLE…` / `ANT@BLE…` name is an ANT; a `DL-…` name, or a Daly
     manufacturer ID with `DL` / `JHB` in its data, is a Daly. A device
     advertising `0xFF00` is a JBD, unless its name is Seplos V2 (`BP00`–`BP29`)
     or TianPower (`TP_`), which reuse that service. `0xFFE0` alone is ignored
     (HM-10 style modules use it too).
  2. The user picks one from the list. The board never pairs by itself (Phil,
     2026-12-21). It connects and accepts it if it has the GATT service and
     answers with valid data (`0x03` + `0x04` for JBD, a plausible cell-info frame for JK,
     a status read for Daly and ANT).
  3. Save kind + address in the settings partition, so later boots connect
     directly. The record survives updates.
  4. Holding BOOT for 3 s forgets it.

### 1.3 JBD's own settings (not read by the firmware)

JBD keeps its parameters in EEPROM registers, read with the same frame format but only in "factory mode". The firmware does not go there: cell count, capacity and temperatures come from the regular `0x03` and `0x04` answers, and the FET switches need no factory mode. The registers are listed here for later work (backlog `CTL-1` touches the same mode).

1. Enter factory mode: write reg `0x00` with data `56 78`.
2. Read the registers (all `u16` big-endian unless noted):

   | Reg | Meaning | Would give |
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

**Risk [verify]:** some JBD firmware briefly disables the FETs, or refuses commands, while in factory mode. When the pack powers the computer, a FET drop cuts the computer off.

### 1.4 UART transport and electrical safety

- 9600 8N1, 3.3 V TTL on a 4-pin JST connector. **[verify]** the voltage level per board.
- ⚠️ **The BMS UART ground is B− (pack negative), on the cell side of the low-side
  protection MOSFETs.** If the USB host is powered from that same pack (through
  P−), tying B− to USB ground **bridges the BMS's discharge/charge FETs**. That
  defeats over-current and short-circuit protection. A wired UART link therefore
  needs a **digital isolator** (for example ADuM1201 or ISO7721) with isolated
  power on the BMS side, or the MCU must run only from the BMS side and talk to
  the host through an isolated USB path.
- That's why **BLE is the preferred transport**: it's galvanically isolated for free.
- **Phil's setup is exactly this case: the pack powers the PC.** So the wired UART
  link is **isolated-only**: the docs and the setup app say so wherever it is
  offered.
- Implemented (`crates/bms-uart`, `firmware/esp32/src/uart.rs`): UART1 on
  the pins chosen in the setup app (suggested GPIO6 TX / GPIO7 RX), 9600 8N1
  (`LINK via=uart proto=jbd|daly`, saved in nvs sector 4). JBD uses the same
  frames as BLE (no PIN on UART). Daly uses the older `A5` protocol (`0x90`
  SoC, `0x93` FETs and remaining capacity, `0x94` counts, `0x95` cells,
  `0x96` temperatures, `0x50` rated capacity when answered); current above
  the 30000 offset is discharge (python-daly-bms, dbus-serialbattery); host
  address `0x80`, then `0x40` if the board stays silent.

### 1.5 JK BMS (implemented, `crates/bms-jk`)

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

### 1.6 Daly smart BMS (implemented, `crates/bms-daly`)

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
  (`bms_daly::a5`, see 1.4). Fixtures are aiobmsble captures of both
  variants.

### 1.7 ANT BMS (implemented, `crates/bms-ant`)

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

### 1.8 Is the reported current smoothed?

Not documented for any of them, and not measured here yet. **[verify]**

- **JK:** very likely a single sample. A seller says the shunt is read periodically and out of step with an inverter (<https://akkudoktor.net/t/jk-bms-200a-zeigt-partiellen-entladestrom-nicht-an/10042>), and an owner saw 9 to 42 A next to a shunt that read a steady 15.4 A (<https://diysolarforum.com/threads/jk-bms-on-inverter-current-issue-from-the-maker.33948/>).
- **JBD:** unknown. Boards with TI's BQ76940 get at least an average over 250 ms from the chip (<https://ti.com/document-viewer/lit/html/SLUUB41A/GUID-5D1E0229-6593-4D5F-932C-5F475E4BF7FF>).
- **Daly, ANT:** nothing found.

To find out, switch a steady load on and read the device log: a current that is there within one or two readings isn't smoothed further.

---

## 2. Host side: USB HID Power Device

### 2.1 How each OS picks it up

| OS | Driver/consumer | What the user sees | Notes |
|---|---|---|---|
| **Windows 10/11** | `hidbatt.sys` binds to top-level collection **Usage Page `0x84` (Power Device), Usage `0x04` (UPS)** | A battery in the taskbar flyout. It joins the **composite system battery**, and power-plan low/critical actions apply | No driver needed. Stock `hidbatt` ignores `CycleCount` and `Temperature` (forderud/HidBattery ships an optional filter driver for those). Several UPS collections show up as several batteries, but per-battery % has been reported broken. Use **one** battery. |
| **macOS** | IOHIDFamily UPS plugin (`IOUPSPlugin`) → powerd | A UPS in Battery settings. On desktop Macs, battery % in the menu bar. Low-battery shutdown options | No driver. Capacity semantics differ (see §2.3). **[verify]** |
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
  the setup app's Computer page): *whenever the pack discharges* (the Windows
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

### 2.2 The descriptor

One Application collection, `Power Device / UPS`, with three reports (`crates/hid-power/src/lib.rs`): status (the present-status bits, the charge in percent, the time estimates), electrical (voltage, current, temperature) and a feature report with the capacity mode, the warning and shutdown levels and the cycle count. Status and electrical are Input reports that can also be read as Feature reports with the same layout. The descriptor is written from the usage tables, not copied from the LGPL and MIT examples under References.

**Units trap:** the HID "SI Linear" unit system is **CGS**, so 1 V is 10⁷ base units. Voltage in mV uses unit `0x00F0D121` with exponent **4**. Current in mA uses unit `0x00100001` with exponent **−3**. Temperature in 0.1 K uses `0x00010001` with exponent **−1**. Time in s uses `0x00001001` with exponent 0. `hid_power::descriptor::unit` holds them as constants.

### 2.3 Capacity mode: percent or mWh **[verify]**

The firmware reports percent (`CapacityMode` 2). The other mode is not implemented; the trade-off, for when a Windows laptop with its own battery shows the wrong total:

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
  - macOS may then show a wrong % if it assumes percent.

### 2.4 On the network: NUT clients

Checked against the clients of NUT 2.8.3 (`upsc`, `upsmon`) and `aionut`, the library Home Assistant uses, talking to `crates/nut-server` on a computer:

- `upsmon` shuts its computer down on `OB LB`, or when a UPS that was last seen on battery stops answering. A board that loses the BMS while it reports `OB` therefore shuts them down.
- `upsmon` treats the status `ALARM` together with lost communication as critical, so the board doesn't use `ALARM`.
- Synology asks for a UPS called `ups`, QNAP for `qnapups`, each with a fixed login (`monuser` with `secret`, and `admin` with `123456`, as their users report; not checked on a NAS).
- With a login set on the board, `upsc` is refused, because it never logs in. `upsmon` and `aionut` log in before they ask for anything.

## 3. References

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
- NUT network protocol — <https://networkupstools.org/docs/developer-guide.chunked/net-protocol.html>, RFC 9271
- Home Assistant MQTT discovery — <https://www.home-assistant.io/integrations/mqtt/#mqtt-discovery>
- TrouBLE (Rust BLE host) — <https://github.com/embassy-rs/trouble>
