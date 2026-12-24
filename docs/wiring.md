# Wiring

## Pins

You choose the pins in the setup app: every feature that needs wires is off until you give it pins there. The app shows your board with its free pins and suggests a set. The chips can route CAN, UART, SPI and I²C to any free pin, so pick what is easy to solder.

| Feature | Pins | Suggested |
| --- | --- | --- |
| VESC, solar inverter or autopilot (CAN) | TX, RX | GPIO4, GPIO5 |
| Wired UART to the BMS | TX, RX | GPIO6, GPIO7 |
| Switch or button for charging, discharging or balancing | 1 each | any free pin no other feature usually takes |
| Alarm buzzer | 1 | any free pin no other feature usually takes |
| Alarm output (relay, lamp, fan) | 1 | any free pin no other feature usually takes |
| Debug log (defmt, 115200 baud) | TX | GPIO43 (GPIO21 on the C3 SuperMini; on the S3-DevKitC-1, GPIO43 is also its port marked UART). The setup app shows the log without it |

On a board that comes with a display or a CAN transceiver, there is nothing to wire or choose for that part: switch it on on its page.

If a suggested pin is taken, the app suggests another. The tables below use the suggested pins; use yours if you picked others.

Some pins have a job on the board already:

| Pin | Use |
| --- | --- |
| GPIO19 / GPIO20 | ESP32-S3: USB D- / D+ (the USB-C port of the SuperMini and the S3-Zero, the plug of the S3-LCD-1.47; the DevKitC-1's port marked USB): HID battery and setup serial port |
| GPIO18 / GPIO19 | ESP32-C3: USB D- / D+ (the SuperMini's USB-C port): the chip's USB-Serial-JTAG port, setup only (no battery) |
| GPIO48 (S3 SuperMini), GPIO38 (DevKitC-1 v1.1) | [Status LED](#status-led) (WS2812). Switch the light off in the setup app to use the pin |
| GPIO39 to GPIO42, GPIO45, GPIO48 (S3-LCD-1.47) | The display on the board. No header has them |
| GPIO21 (S3-Zero), GPIO38 (S3-LCD-1.47) | [Status LED](#status-led) (WS2812). The pin goes nowhere else |
| GPIO8 (C3 SuperMini) | [Status LED](#status-led) (blue only, lit when low). Free when the light is off |
| GPIO0 (GPIO9 on the C3 SuperMini) | BOOT button: press to silence an alarm, hold 3 s to forget the paired BMS |

The app marks pins to take care with, such as start-up pins the chip reads when it powers on, and won't offer the ones the board needs itself. The full list per board is in `crates/board-pins/src/board.rs`. On the C3 SuperMini, GPIO4 to GPIO7 double as the chip's JTAG pins; the firmware uses the USB-Serial-JTAG port instead, so they are free.

## VESC CAN (SN65HVD230)

The ESP32-S3 and ESP32-C3 have a CAN controller (TWAI) but no transceiver. An SN65HVD230 board (3.3 V) does the bus side.

| SN65HVD230 board | Connect to |
| --- | --- |
| 3V3 | board 3V3 |
| GND | board GND and the VESC's CAN GND |
| CTX (D) | GPIO4 |
| CRX (R) | GPIO5 |
| CANH | VESC CANH |
| CANL | VESC CANL |

- The bus needs 120 Ω between CANH and CANL at both ends. Most SN65HVD230 boards have one fitted (often a jumper or a 120 Ω resistor marked `121`); VESCs usually do too. With exactly two devices, keep both.
- Share GND with the VESC. Without it the transceivers see no common reference.
- Default bitrate 500 kbit/s and node ID 10 (VESC Tool's default bitrate). Change both on the setup app's **CAN bus** page.
- In VESC Tool, set the motor's BMS limit mode if the controller should limit current by cell voltage and temperature.

## Solar inverter CAN

The board needs the same transceiver, wired to it the same way, and its CANH and CANL go to the inverter's battery (BMS) port. That is usually an RJ45 socket whose pins differ between makers, so look them up in the inverter's manual. Many ports carry RS485 on other pins of the same socket.

- On the setup app's **CAN bus** page, choose **Solar inverter** and enter the four limits. On the inverter, choose a Pylontech battery, or lithium over CAN.
- The bus runs at 500 kbit/s. It needs 120 Ω at both ends: the inverter usually has its own, and most SN65HVD230 boards do too.
- Connect the inverter port's CAN ground, if it has one, to the board's GND. If the pack powers the board, check with a meter that this ground carries no voltage against the board's GND first, or use an isolated CAN transceiver.
- It hasn't been tried on a real inverter yet. Check on its display that voltage, current direction and limits are right before you leave it alone.

## Autopilot (DroneCAN)

Wire the transceiver as for a VESC, and its CANH, CANL and GND to one of the autopilot's CAN ports. The bus needs 120 Ω at both ends.

- On the setup app's **CAN bus** page, choose **Drone**. The bus runs at 1000 kbit/s. The autopilot gives the board its node ID, and the app shows which. If you'd rather set one, switch the automatic node ID off: ArduPilot itself is node 10 and hands out IDs from 125 downwards, so stay clear of those.
- In ArduPilot, set `CAN_P1_DRIVER` to 1 and `CAN_D1_PROTOCOL` to 1 for the first port, and `BATT_MONITOR` to 8, then restart it. In PX4, set `UAVCAN_ENABLE` to 2, so that it hands out node IDs, and switch on `UAVCAN_SUB_BAT`.
- With several packs, give each board its own battery number. In ArduPilot, set `BATT_SERIAL_NUM` of each battery monitor to the number of the pack it should read (-1 takes any).
- While the BMS reports a fault or can't be reached, the board says so in its node status, and ArduPilot refuses to arm ("Node 125 unhealthy!").
- The board reads the BMS about once a second, which is slower than a power module. More updates per second only repeat the last values. It hasn't been tried on an autopilot yet: keep the power module, and don't let a failsafe depend on this battery until you have checked it.

## Wired UART to the BMS (optional)

Bluetooth needs no wires and is the better choice where it works. A JBD board without its Bluetooth module, or an older Daly board, can be read over its UART port instead: set up **Wired UART** on the setup app's **BMS** page and choose its pins and protocol. Both protocols run at 9600 baud, 8N1, 3.3 V logic. Check your board's port: some JBD and Daly ports run at 5 V, which then needs an isolator rated for 5 V on that side.

> **Isolate the link.** The BMS's UART ground is the pack's **B−**, on the cell side of the BMS's low-side switches. If the computer or the VESC runs from the same pack (through P−), a plain wire from that ground to the board's ground bridges those switches: over-current and short-circuit protection stop working. Always go through a digital isolator.

| Board side (VDD1/GND1) | Isolator | BMS side (VDD2/GND2) |
| --- | --- | --- |
| SuperMini 3V3, GND | power | the BMS port's supply pin if it has one, else an isolated DC-DC converter (e.g. B0303S), and BMS GND (B−) |
| GPIO6 (TX) | channel A in → out | BMS RX |
| GPIO7 (RX) | channel B out ← in | BMS TX |

An ADuM1201 (one channel each way) or ISO7721 fits. Never connect the board's GND to the BMS's GND.

The board polls the BMS once a second. JBD answers the same frames as over Bluetooth (basic info and cell voltages); a password set for the Bluetooth module doesn't apply to the UART. Daly boards get the older `A5` protocol, which most of them answer on their UART port; the board tries host address `0x80`, then `0x40`. It doesn't read Daly's alarm and balancing answers (`0x97`, `0x98`): their bit layouts differ between sources, so faults and balancing show as none on this link. Setting the UART pins restarts the board. Switching between Bluetooth and UART after that takes effect at once and keeps the Bluetooth pairing.

## Display (optional)

LCDs are on SPI. OLEDs are on I²C, or on SPI if the module has those pins. All run on the board's 3V3.

| Display | Interface |
| --- | --- |
| OLED 128 × 64, 128 × 32, 64 × 32, 64 × 48, 72 × 40, 96 × 16 (SSD1306), 128 × 64 (SH1106), 128 × 128 (SH1107) | I²C or SPI |
| LCD 284 × 76, 240 × 240 (1.3" and 1.54"), 240 × 135, 280 × 240, 320 × 170, 320 × 172, 320 × 240 (ST7789) | SPI |
| LCD 320 × 240 (ILI9341), 240 × 240 round (GC9A01), 160 × 80, 160 × 128, 128 × 128 (ST7735), 480 × 320 (ST7796) | SPI |

| SPI module | Meaning |
| --- | --- |
| SCL, SCK or CLK | clock |
| SDA, DIN or MOSI | data |
| DC, RS or A0 | command or data |
| CS | chip select; some modules have none |
| RES or RST | reset; optional |
| BL, BLK or LED | backlight; wire it to a pin to set the brightness, else to 3V3 |

An I²C module needs SDA and SCL, and pull-up resistors, which nearly every module has fitted. Its address is `0x3C`, on some modules `0x3D`.

Choose the display on the setup app's **Display** page. It suggests pins, and you can move each wire to any free one. The layout can be arranged before anything is wired.

Modules sold under one name differ. If the picture is shifted, has red and blue swapped, or looks like a negative, change that on the same page under **Display and pins**. Not every display in the list has been tried on hardware.

## Switches and buttons (optional)

Charging, discharging and balancing can each get a switch or button, set up on the setup app's **BMS** page, under **Switches and buttons**. Balancing works only with a JK BMS; the app warns when the connected BMS can't do what you are setting up.

| Part | What it does |
| --- | --- |
| Button (momentary, springs back) | Each press turns the function off or on, whichever it isn't |
| Switch (latching, stays put) | Closed is on, open is off |

| Wire it between its pin and | Setting | The board pulls the open pin |
| --- | --- | --- |
| GND | GND (pull-up) | high |
| 3V3 (never 5V) | 3V3 (pull-down) | low |

The board's own pull resistor is enough for short wires. For long ones, or next to a motor controller, add a 10 kΩ resistor from the pin to 3V3 (contact to GND) or to GND (contact to 3V3).

Switching discharging off cuts everything the pack powers, so the board is careful:

- Turning discharging off takes a second: hold the button, or leave the switch open. Everything else reacts after 50 ms, which filters out bounces.
- Only a change counts. Where a switch stands when the board starts, or when the BMS reconnects, switches nothing. A switch can therefore disagree with the BMS, for example after a change in the app; move it once more to bring them together.
- A press or flip while no BMS is connected is ignored, not remembered. The setup app's **Log** page shows it.
- A wire that comes loose reads as an open contact. A button then does nothing, but a switch turns its function off. For discharging, a button is the safer choice.
- **If the board runs from the pack too, turning discharging off switches the board off as well.** It then can't turn discharging on again: that takes power from elsewhere, or the BMS's own app or wake-up.

## Alarm buzzer and relay (optional)

Alarms watch the pack for things like a cell above 3.6 V, a charge level below 10 %, or a BMS that stopped answering. Each can sound a buzzer, switch an output, or both. The buzzer and the output have one pin each, and all alarms share them.

| Buzzer | How to tell | Setting |
| --- | --- | --- |
| Active | Sounds by itself on 3.3 V | the level that sounds it, high or low |
| Passive | Only clicks on 3.3 V | tone: the board makes a 2.7 kHz tone |

The output has one setting: the level that switches it on, high or low. Relay modules marked "low level trigger" need low.

- Use modules, or a transistor. A pin drives a few milliamps, not a relay coil, a lamp or a loud buzzer.
- A relay module for 5 V that switches on with a low level may never switch off again, because the pin only goes up to 3.3 V. Use a 3.3 V module or one that switches on with a high level.
- While the board starts, its pins float. If the relay must not click then, add a 10 kΩ resistor from the pin to GND (on when high) or to 3V3 (on when low).

What to expect from the output:

- It is on while an alarm that uses it is active, and off otherwise. It is also off while the board has no power or restarts, for example after new pins are saved.
- An alarm ends when the value is back past its own end point, not right at the limit, so a relay doesn't chatter.
- Without fresh data from the BMS for 30 seconds, every alarm on a reading ends and the output goes off. If it must stay on or come on then, add an alarm for missing data that uses it too.
- **It doesn't replace the BMS's protection.** The reading comes over Bluetooth or a serial link, about once a second, and can be late or missing.

A short press of **BOOT** silences the buzzer for the alarms active at that moment. The output stays on, and a new alarm beeps again.

## Status LED

Every board shows the same patterns. Each has its own rhythm, so a board with a single-color LED (the C3 SuperMini's is blue) tells you the same as one with an RGB LED, which adds the color.

| Rhythm | Color (RGB LED) | Meaning |
| --- | --- | --- |
| one short flash every 3 s | white | no BMS set up |
| fast blink, 4 a second | blue | searching or pairing, started from the setup app |
| slow blink, 1 a second | yellow | connecting to the paired BMS (or waiting for the BMS to answer on the wired link) |
| on | green | connected, data flowing |
| three quick flashes, then a pause | red | the BMS is password protected: pair again with its PIN |
| flicker | purple | a firmware update over WiFi is being written |

While the WiFi hotspot is on, one more short flash, cyan on an RGB LED, comes before each round of the pattern. In a single color, "no BMS set up" then flashes twice every 3 s, and "connected" is on with a short gap about once a second.

| Board | LED |
| --- | --- |
| ESP32-S3 SuperMini | RGB |
| ESP32-S3-Zero (Waveshare) | RGB |
| ESP32-S3-LCD-1.47 (Waveshare) | RGB |
| ESP32-S3-DevKitC-1 v1.1 | RGB |
| ESP32-C3 SuperMini | single color, blue |

The light can be switched off on the setup app's **Pins and light** page. If the light stays dark or shows red and green swapped, the firmware may be for another board: the ESP32-S3-Zero looks much like an ESP32-S3 SuperMini but has its light on another pin. Pick your board in the setup app's **Firmware** tab and install again; your settings stay.
