# BabelBMS

BabelBMS turns a small ESP32-S3 or ESP32-C3 board into a translator for your battery's BMS. It reads the BMS over Bluetooth (or, for JBD and older Daly boards, over a wired and isolated UART) and passes what it learns on:

- **To your computer.** Plug the board in over USB and Windows shows the pack as a system battery, macOS and Linux (after a one-time UPower setup) as a UPS, with percentage, charging state, low-battery warnings and automatic shutdown. You choose when the computer is told it runs on the pack, or switch the battery off.
- **To a small display.** A monochrome OLED or a color LCD on the board shows charge, voltage, current, graphs and more, in a layout you arrange in the setup app.
- **To Home Assistant.** The board broadcasts charge, voltage, current, power and temperature over Bluetooth, encrypted. Home Assistant finds it by itself; no WiFi needed.
- **To a buzzer or a relay.** Set alarms such as "charge below 10 %" or "a cell above 3.6 V": a buzzer beeps, and an output pin switches a relay, a lamp or a fan for as long as the alarm lasts.
- **To a VESC motor controller.** Wire it to the CAN bus and the VESC sees a VESC BMS, with cell voltages, current, temperatures and charge, and can limit current by them.
- **To a solar inverter.** On the same CAN pins, instead of a VESC, the board is a Pylontech battery: the inverter gets charge, voltage, current and temperature, and charges and discharges within the limits you enter.
- **To a drone's autopilot.** Also on the CAN pins: ArduPilot and PX4 see a DroneCAN smart battery with charge, voltage, current and temperature.
- **To an MQTT broker.** On your home WiFi, the board sends its readings there for Home Assistant or any other program that reads MQTT.
- **To a NAS or other computers, as a network UPS.** Everything on the network that reads a NUT server (Synology, QNAP, Linux and more) sees the pack as a UPS and shuts down before it is empty.

A new board does nothing until you switch something on. In the setup app you pick your BMS, choose where its data goes, and choose the pins where wires are involved. Cell count, capacity and temperature sensors come from the BMS itself.

> **Status:** early. The firmware builds and its logic is tested on a computer. It has run on an ESP32-C3 board, but most features have not been confirmed on real hardware yet.

**[Try the demo](https://babel-bms.molitor.dev/?demo)** in your browser: the whole setup app on a simulated board and battery, no hardware needed.

![The setup app with a board connected](docs/images/web-app.png)

## What you need

- An **ESP32-S3 SuperMini** board or a Waveshare **ESP32-S3-Zero** (4 MB flash each; they look alike, so check the name on the back), or an Espressif **ESP32-S3-DevKitC-1** (any flash size; plug into the port marked USB).
- Or a Waveshare **ESP32-S3-LCD-1.47**, a USB stick with a color display on it. Get the one with the USB-A plug: the 1.47B with USB-C has other pins and isn't supported.
- Or an **ESP32-C3 SuperMini** (4 MB flash) without the computer side: the C3 has no USB device support, so your computer sees no battery. Setup over USB and WiFi works the same.
- A BMS with Bluetooth, one of:
  - **JBD** (also sold as Xiaoxiang or Jiabaida) with its Bluetooth module,
  - **JK** (Jikong) on firmware 10.x or newer, including the PB series,
  - **Daly** smart BMS with its Bluetooth module,
  - **ANT** BMS from 2021 on (shows up as `ANT-BLE…`).
- Or, without Bluetooth: a **JBD** or older **Daly** BMS on its UART port, wired through a **digital isolator** (ADuM1201 or similar). The BMS's UART ground is the pack's B−: a direct wire defeats its protection when the computer runs from the same pack. See [wiring](docs/wiring.md#wired-uart-to-the-bms-optional).
- For a display (optional): a small OLED or color LCD, see [the list](docs/wiring.md#display-optional).
- For a VESC, a solar inverter or an autopilot: an **SN65HVD230** CAN transceiver board. See [wiring](docs/wiring.md).

## Get started

1. **Install the firmware.** Open the [setup app](https://babel-bms.molitor.dev/) in Chrome or Edge. Hold the board's **BOOT** button while you plug it in, then click **Install** and pick "USB JTAG/serial debug unit". No other tools needed.
2. **Pair with your BMS.** Close the BMS phone app (a BMS accepts only one Bluetooth connection), connect the setup app to the board and click **Pair a BMS over Bluetooth**. Pick yours from the list, enter its PIN if it has one, and check the reading. The board never pairs by itself, so it can't pick up a neighbour's pack.
3. **Switch on what you want.** The app lists its pages in three groups. **Battery** has the readings, the BMS and the alarms. **Sends to** has a page for each place the battery can go: **Computer**, **CAN bus**, **Display**, **Home Assistant**, **MQTT** and **Network UPS**. **Board** has WiFi, the pins, the backup, the firmware and the log. The BMS's own phone app is switched on on the **BMS** page. Everything else stays off, and a dot in the list shows what is on.

The board remembers all of it and reconnects by itself on every start. The light on the board tells you what it is doing: a short flash with no BMS set up, a fast blink while it searches or pairs, a slow blink while it connects, steady when data is flowing. RGB lights add a color to each. The full list is in [wiring](docs/wiring.md#status-led).

## The setup app

The [setup app](https://babel-bms.molitor.dev/) works in Chrome or Edge with the board on USB. With it you can:

- watch live data: charge, voltage, current, the voltage of every cell and every temperature,
- pair a BMS over Bluetooth, or switch to the wired UART link,
- switch each feature on or off, and pick its pins on a picture of your board. The app shows which pins are free, which need care and which the board needs itself,
- choose how the computer sees the pack (see below),
- name the Bluetooth stand-in phone apps connect to, and set its PIN,
- switch charging and discharging off and on (JBD, JK, Daly and ANT, over Bluetooth or UART). Discharging off cuts the pack's output, the computer's power too if the pack runs it, so the app asks first,
- switch the BMS's balancing off and on (JK),
- give charging, discharging and balancing a [switch or button](docs/wiring.md#switches-and-buttons-optional) of their own on the board's pins,
- set alarms on charge, cell voltages, currents, temperatures, a BMS protection or missing BMS data, each with its own limit, and choose which beep the [buzzer](docs/wiring.md#alarm-buzzer-and-relay-optional) and which switch the output; test both pins, and silence an alarm that is beeping,
- choose a display, its pins and arrange what it shows: add numbers, bars, gauges and graphs, move them around on a pixel-exact preview by dragging or with buttons, and set their size, colors, decimals, smoothing and update rate,
- set up the CAN bus for a VESC, a solar inverter or an autopilot, and see whether it answers,
- send the readings to Home Assistant, and copy the key it asks for,
- put the board on your home WiFi, so the app opens from any device there,
- send the readings to an MQTT broker, and be a network UPS for a NAS or other computers,
- switch the status light off,
- save all settings to a file and restore them, on this board or another one,
- update the firmware. Your settings are kept.

![Choosing the CAN pins on a picture of the board](docs/images/web-app-pins.png)

![Arranging what the display shows](docs/images/web-app-display.png)

**No computer nearby?** Press the board's **RESET** button three times quickly. It opens a WiFi network called **BabelBMS-xxxx**. Join it with your phone and the same app opens, in any browser. You can rename the network and give it a password in the app. It switches off by itself after 10 minutes with nobody connected.

**On your home WiFi.** Switch on **Home WiFi** on the **WiFi** page, choose your network and enter its password. The app is then at `http://babelbms-xxxx.local`, with the same four characters as the hotspot's name. Everyone on your network can open it there and change settings, unless you switch on "Ask for a password there" or switch off "Show this page on the home network". The hotspot and USB never ask for that password, so you can replace a forgotten one. The board uses 2.4 GHz WiFi.

**Backup.** The **Backup** page saves everything set up on the board as one [TOML file](tools/web/src/backup/example.toml) that you can read and edit. It has your passwords, PINs and keys in plain text, so keep it private. To restore it, pick the file and choose which parts to take. A file with a mistake in it changes nothing, and the app says what is wrong and where. On another model of board, features whose pins it doesn't have stay off. To pair again with a BMS, the board has to be near it.

## Home Assistant

Switch on **Home Assistant** on its page. In Home Assistant, open **Settings**, then **Devices & services**: the board is listed as discovered. Press **Add** and paste the key the app shows. Home Assistant needs Bluetooth, or a Bluetooth proxy, near the board.

The Bluetooth format carries at most 32.7 A. Above that, Home Assistant shows 32.7 A and the app says so; the power is always right. When the BMS sends no data, the board sends none either, and Home Assistant shows the values as unavailable after a while.

## The battery on your computer

The battery is off until you switch it on on the **Computer** page of the setup app, which also sets what the computer is told. Windows treats the pack like a laptop battery. macOS and Linux treat it as a UPS, and to them "on battery" means the mains failed: macOS alerts that the computer runs on UPS power and should shut down. So you choose when the board says the computer runs on the pack:

- **Only when low** (default): the computer sees external power and the charge until the pack reaches the warning level, then battery power, so it still warns and shuts down in time. Best on macOS and Linux.
- **Whenever the pack discharges:** like a laptop battery, with time remaining. Best on Windows.
- **Never:** the charge is shown, but the computer never warns or shuts down because of the pack.

On **Linux**, UPower shows the board as a UPS only once it knows its USB IDs. Install [`contrib/linux/90-babel-bms.hwdb`](contrib/linux/90-babel-bms.hwdb) once, as its first lines describe.

The warning level (default 20 %) and the shutdown level (default 5 %) are set there too. Switching the battery on or off restarts the board. While it is off, the computer sees no battery at all.

## The battery on your network

Both need the board on your home WiFi. Each has its own page in the setup app, **MQTT** and **Network UPS**; the home WiFi is on the **WiFi** page.

**MQTT.** Enter your broker's address, and a user name and password if it wants them. In Home Assistant (2024.11 or newer), set up its MQTT integration first; the battery then shows up as a device with charge, voltage, current, power, temperatures and more. *Power* is the power at that moment and *Average power* the average since the last message, which is the better one for adding up energy. Other programs read the same values as JSON from the topic `babelbms-xxxx/state`, every 10 seconds. You can change the first part of the topic and the seconds, leave Home Assistant out, and let the broker keep the last reading for programs that connect later. The connection isn't encrypted, so use a broker on your own network.

**Network UPS.** Switch it on, then add a network UPS (or "NUT server") on the device that should shut down in time, with the board's network address. If it asks, the UPS is called `ups`, the port is 3493, and any user name and password work. You can set one, and then no device reads the battery without it. As for the computer above, you choose when the devices see a power cut and at which level they shut down. Two devices can stay connected at the same time.

Nobody has tried either with a real board yet. Test the shutdown before you rely on it.

## Good to know

- **Switching to another BMS:** pick it on the setup app's **BMS** page, under **Bluetooth**. Holding **BOOT** for 3 seconds forgets the current one; the board then waits until you pair another.
- **If the BMS goes away,** the computer shows the battery as missing (on external power) after 30 seconds and a VESC, inverter or autopilot stops getting battery data after 5 seconds. Home Assistant shows it as unavailable, and devices that use the network UPS lose it; one that was already on battery then shuts down, as with any UPS. The board never makes up values, and it keeps trying to reconnect.
- **Your BMS phone app still works.** Over Bluetooth, the board holds the BMS's only connection. Once you switch on **The BMS's phone app** on the setup app's **BMS** page, it offers the app a stand-in with the same service under its own name (**BabelBMS-xxxx** unless you rename it). Connect the app there and it reads and changes the BMS through the board. A JBD app asks for a PIN: by default the one that unlocks the BMS, or one you set. Some apps list only names they know (such as `JK-…` or `DL-…`); give the stand-in such a name if yours doesn't find it. A **JBD on the wired UART** works too, even one without Bluetooth: set a PIN there, as the BMS has none of its own to ask for. A wired Daly doesn't.
- **Locked JBD modules** are unlocked with the PIN you set in the app, or with the common factory PINs. JK, Daly and ANT need no PIN.
- **VESC defaults:** node ID 10, 500 kbit/s, 10 updates per second.
- **Solar inverters** charge the pack up to the voltage and current you enter, so take those from the datasheets of your cells and BMS. While the BMS blocks charging or discharging, the board tells the inverter that none is allowed. This is new and hasn't been tried on an inverter yet: watch the first full charge.

## Contributing

Help is welcome: hardware tests, bug reports, BMS captures, docs and code, written by hand or with an AI agent as long as you have verified it. [Contributing](CONTRIBUTING.md) explains how. Pull requests go against `main`.

## More

- [Wiring](docs/wiring.md): which pins you can use, the CAN transceiver and the LED colours
- [Development](docs/development.md): building, flashing from a terminal, the code layout and releases
- [Research](docs/research.md): the BMS protocols and how each OS shows the battery
- [Backlog](docs/backlog.md): what is still to do

## License

BabelBMS is free for any noncommercial use under the [PolyForm Noncommercial License 1.0.0](LICENSE.md): use it, change it and share it, for hobby projects, study, research, or in schools, charities and public institutions. Commercial use, such as selling boards with this firmware on them, is not allowed.

The source is open to everyone, but because of that limit this is "source available" rather than open source as the OSI defines it. The vendored libraries in `firmware/esp32/vendor` and `tools/web/vendor` keep their own licenses.
