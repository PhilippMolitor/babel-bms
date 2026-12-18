# Wiring

## ESP32-S3 SuperMini pins

| Pin | Use |
| --- | --- |
| GPIO19 / GPIO20 | USB D- / D+ (the USB-C port): HID battery and setup serial port |
| GPIO4 | CAN TX, to the transceiver's D (TXD / CTX) |
| GPIO5 | CAN RX, from the transceiver's R (RXD / CRX) |
| GPIO48 | WS2812 status LED (on the board) |
| GPIO0 | BOOT button: hold 3 s to forget the paired BMS |
| GPIO43 | UART0 TX: debug log (defmt, 115200 baud); the setup app shows the log without it |

Pins are set in `firmware/esp32s3/src/main.rs`.

## VESC CAN (SN65HVD230)

The ESP32-S3 has a CAN controller (TWAI) but no transceiver. An SN65HVD230 board (3.3 V) does the bus side.

| SN65HVD230 board | Connect to |
| --- | --- |
| 3V3 | SuperMini 3V3 |
| GND | SuperMini GND and the VESC's CAN GND |
| CTX (D) | GPIO4 |
| CRX (R) | GPIO5 |
| CANH | VESC CANH |
| CANL | VESC CANL |

- The bus needs 120 Ω between CANH and CANL at both ends. Most SN65HVD230 boards have one fitted (often a jumper or a 120 Ω resistor marked `121`); VESCs usually do too. With exactly two devices, keep both.
- Share GND with the VESC. Without it the transceivers see no common reference.
- Default bitrate 500 kbit/s and node ID 10 (VESC Tool's default bitrate). Change both in the web app.
- In VESC Tool, set the motor's BMS limit mode if the controller should limit current by cell voltage and temperature.

## Status LED

| Colour | Meaning |
| --- | --- |
| blue, fast blink | looking for a BMS to pair with |
| yellow, slow blink | connecting to the paired BMS |
| green | connected, data flowing |
| red | the BMS is password protected: pair again with its PIN |
| short white flash | no BMS found, retrying |
| short cyan flash before the pattern | the WiFi hotspot is on (on-board web app) |
| fast purple | a firmware update over WiFi is being written |
