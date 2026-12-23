# Wiring

## Pins

Every board uses the same pins for CAN and the BMS UART, so the wiring below is the same on all of them.

| Pin | Use |
| --- | --- |
| GPIO19 / GPIO20 | ESP32-S3: USB D- / D+ (the SuperMini's USB-C port; the DevKitC-1's port marked USB): HID battery and setup serial port |
| GPIO18 / GPIO19 | ESP32-C3: USB D- / D+ (the SuperMini's USB-C port): the chip's USB-Serial-JTAG port, setup only (no battery) |
| GPIO4 | CAN TX, to the transceiver's D (TXD / CTX) |
| GPIO5 | CAN RX, from the transceiver's R (RXD / CRX) |
| GPIO6 | BMS UART TX, through the isolator to the BMS's RX (wired link only) |
| GPIO7 | BMS UART RX, through the isolator from the BMS's TX (wired link only) |
| GPIO48 (S3 SuperMini), GPIO38 (DevKitC-1 v1.1) | WS2812 status LED (on the board) |
| GPIO8 (C3 SuperMini) | Blue status LED (on the board, lit when low): the same rhythms in one colour; a locked BMS is three quick flashes |
| GPIO0 (GPIO9 on the C3 SuperMini) | BOOT button: hold 3 s to forget the paired BMS |
| GPIO43 (GPIO21 on the C3 SuperMini) | UART0 TX: debug log (defmt, 115200 baud; on the DevKitC-1 also its port marked UART); the setup app shows the log without it |

Pins are set in `firmware/esp32/src/main.rs`, the LED and BOOT pins per board in `firmware/esp32/src/board.rs`. On the C3 SuperMini, GPIO4 to GPIO7 double as the chip's JTAG pins; the firmware uses the USB-Serial-JTAG port instead, so they are free.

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
- Default bitrate 500 kbit/s and node ID 10 (VESC Tool's default bitrate). Change both in the web app.
- In VESC Tool, set the motor's BMS limit mode if the controller should limit current by cell voltage and temperature.

## Wired UART to the BMS (optional)

Bluetooth needs no wires and is the default. A JBD board without its Bluetooth module, or an older Daly board, can be read over its UART port instead: choose **Wired UART** and the protocol in the setup app (**Connection to the BMS**). Both protocols run at 9600 baud, 8N1, 3.3 V logic. Check your board's port: some JBD and Daly ports run at 5 V, which then needs an isolator rated for 5 V on that side.

> **Isolate the link.** The BMS's UART ground is the pack's **B−**, on the cell side of the BMS's low-side switches. If the computer or the VESC runs from the same pack (through P−), a plain wire from that ground to the board's ground bridges those switches: over-current and short-circuit protection stop working. Always go through a digital isolator.

| Board side (VDD1/GND1) | Isolator | BMS side (VDD2/GND2) |
| --- | --- | --- |
| SuperMini 3V3, GND | power | the BMS port's supply pin if it has one, else an isolated DC-DC converter (e.g. B0303S), and BMS GND (B−) |
| GPIO6 (TX) | channel A in → out | BMS RX |
| GPIO7 (RX) | channel B out ← in | BMS TX |

An ADuM1201 (one channel each way) or ISO7721 fits. Never connect the board's GND to the BMS's GND.

The board polls the BMS once a second. JBD answers the same frames as over Bluetooth (basic info and cell voltages); a password set for the Bluetooth module doesn't apply to the UART. Daly boards get the older `A5` protocol, which most of them answer on their UART port; the board tries host address `0x80`, then `0x40`. It doesn't read Daly's alarm and balancing answers (`0x97`, `0x98`): their bit layouts differ between sources, so faults and balancing show as none on this link. Switching between Bluetooth and UART takes effect at once and keeps the Bluetooth pairing.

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

The firmware has no pins for the display yet: they come with the pin settings (DISP-1 in the [backlog](backlog.md)). Until then the setup app can design the layout, and says that no pins are set.

Modules sold under one name differ. If the picture is shifted, has red and blue swapped, or looks like a negative, change that under the display's settings in the setup app. Not every display in the list has been tried on hardware.

## Status LED

| Colour | Meaning |
| --- | --- |
| blue, fast blink | looking for a BMS to pair with |
| yellow, slow blink | connecting to the paired BMS (or waiting for the BMS to answer on the wired link) |
| green | connected, data flowing |
| red | the BMS is password protected: pair again with its PIN |
| short white flash | no BMS found, retrying |
| short cyan flash before the pattern | the WiFi hotspot is on (on-board web app) |
| fast purple | a firmware update over WiFi is being written |
