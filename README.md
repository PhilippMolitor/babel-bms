# BabelBMS

BabelBMS turns a small ESP32-S3 or ESP32-C3 board into a translator for your battery's BMS. It reads the BMS over Bluetooth (or, for JBD and older Daly boards, over a wired and isolated UART) and passes what it learns on:

- **To your computer.** Plug the board in over USB and Windows shows the pack as a system battery, macOS and Linux (after a one-time UPower setup) as a UPS, with percentage, charging state, low-battery warnings and automatic shutdown. You choose when the computer is told it runs on the pack, or switch the battery off.
- **To a small display.** A monochrome OLED or a color LCD on the board shows charge, voltage, current, graphs and more, in a layout you arrange in the setup app.
- **To a VESC motor controller.** Wire it to the CAN bus and the VESC sees a VESC BMS, with cell voltages, current, temperatures and charge, and can limit current by them.

There is nothing to configure by hand. The board finds your BMS, pairs once and remembers it. Cell count, capacity and temperature sensors come from the BMS itself.

> **Status:** the firmware builds and its logic is tested, but it has not yet run on real hardware.

![The setup app with a board connected](docs/images/web-app.png)

## What you need

- An **ESP32-S3 SuperMini** board (4 MB flash), or an Espressif **ESP32-S3-DevKitC-1** (any flash size; plug into the port marked USB).
- Or an **ESP32-C3 SuperMini** (4 MB flash) for the VESC side only: the C3 has no USB device support, so your computer sees no battery. Setup over USB and WiFi works the same.
- A BMS with Bluetooth, one of:
  - **JBD** (also sold as Xiaoxiang or Jiabaida) with its Bluetooth module,
  - **JK** (Jikong) on firmware 10.x or newer, including the PB series,
  - **Daly** smart BMS with its Bluetooth module,
  - **ANT** BMS from 2021 on (shows up as `ANT-BLE…`).
- Or, without Bluetooth: a **JBD** or older **Daly** BMS on its UART port, wired through a **digital isolator** (ADuM1201 or similar). The BMS's UART ground is the pack's B−: a direct wire defeats its protection when the computer runs from the same pack. See [wiring](docs/wiring.md#wired-uart-to-the-bms-optional).
- For a display (optional): a small OLED or color LCD, see [the list](docs/wiring.md#display-optional).
- For a VESC: an **SN65HVD230** CAN transceiver board. See [wiring](docs/wiring.md).

## Get started

1. **Install the firmware.** Open the [setup app](https://babel-bms.molitor.dev/) in Chrome or Edge. Hold the board's **BOOT** button while you plug it in, then click **Install** and pick "USB JTAG/serial debug unit". No other tools needed.
2. **Pair with your BMS.** Close the BMS phone app (a BMS accepts only one Bluetooth connection), then plug the board in. It picks the closest BMS that answers and remembers it. To choose a specific one or enter a JBD PIN, use the setup app. Afterwards the phone app reaches the BMS through the board (see below).
3. **Done.** Your computer now shows a battery. The board reconnects by itself on every start.

The LED tells you what the board is doing: blue while it looks for a BMS, yellow while it connects, green when data is flowing. The full list is in [wiring](docs/wiring.md#status-led).

## The setup app

The [setup app](https://babel-bms.molitor.dev/) works in Chrome or Edge with the board on USB. With it you can:

- pick a BMS and enter its PIN, or switch to the wired UART link,
- name the Bluetooth stand-in phone apps connect to, and set its PIN,
- choose how the computer sees the pack (see below),
- watch live data: charge, voltage, current, every cell and every temperature,
- switch charging and discharging off and on (JBD, JK, Daly and ANT, over Bluetooth or UART). Discharging off cuts the pack's output, the computer's power too if the pack runs it, so the app asks first,
- switch the BMS's balancing off and on (JK),
- choose a display and arrange what it shows: drag numbers, bars, gauges and graphs around on a pixel-exact preview, and set their size, colors, decimals, smoothing and update rate,
- set up VESC CAN (node ID, speed, update rate) and see whether the VESC answers,
- update the firmware. Your settings are kept.

**No computer nearby?** Press the board's **RESET** button three times quickly. It opens a WiFi network called **BabelBMS-xxxx**. Join it with your phone and the same app opens, in any browser. You can rename the network and give it a password in the app. It switches off by itself after 10 minutes with nobody connected.

## The battery on your computer

The **Computer** tab sets what the computer is told. Windows treats the pack like a laptop battery. macOS and Linux treat it as a UPS, and to them "on battery" means the mains failed: macOS alerts that the computer runs on UPS power and should shut down. So you choose when the board says the computer runs on the pack:

- **Only when low** (default): the computer sees external power and the charge until the pack reaches the warning level, then battery power, so it still warns and shuts down in time. Best on macOS and Linux.
- **Whenever the pack discharges:** like a laptop battery, with time remaining. Best on Windows.
- **Never:** the charge is shown, but the computer never warns or shuts down because of the pack.

On **Linux**, UPower shows the board as a UPS only once it knows its USB IDs. Install [`contrib/linux/90-babel-bms.hwdb`](contrib/linux/90-babel-bms.hwdb) once, as its first lines describe.

The warning level (default 20 %) and the shutdown level (default 5 %) are set there too. Switching the battery off restarts the board, and the computer then sees no battery at all.

## Good to know

- **Switching to another BMS:** hold **BOOT** for 3 seconds, or pick it in the setup app.
- **If the BMS goes away,** the computer shows the battery as missing (on external power) after 30 seconds and the VESC stops getting data after 5 seconds. The board never makes up values, and it keeps trying to reconnect.
- **Your BMS phone app still works.** The board holds the BMS's only Bluetooth connection, so it offers the app a stand-in with the same service under its own name (**BabelBMS-xxxx** unless you rename it in the setup app's BMS tab). Connect the app there and it reads and changes the BMS through the board. A JBD app asks for a PIN: by default the one that unlocks the BMS, or one you set. Some apps list only names they know (such as `JK-…` or `DL-…`); give the stand-in such a name if yours doesn't find it. This works while the board reaches the BMS over Bluetooth, not over the wired UART.
- **Locked JBD modules** are unlocked with the PIN you set in the app, or with the common factory PINs. JK, Daly and ANT need no PIN.
- **VESC defaults:** node ID 10, 500 kbit/s, 10 updates per second.

## More

- [Wiring](docs/wiring.md): pins, the CAN transceiver and the LED colours
- [Development](docs/development.md): building, flashing from a terminal, the code layout and releases
- [Plan](docs/PLAN.md): protocol research and how each OS shows the battery
- [Backlog](docs/backlog.md): what is still to do

## License

BabelBMS is free for any noncommercial use under the [PolyForm Noncommercial License 1.0.0](LICENSE.md): use it, change it and share it, for hobby projects, study, research, or in schools, charities and public institutions. Commercial use, such as selling boards with this firmware on them, is not allowed.

The source is open to everyone, but because of that limit this is "source available" rather than open source as the OSI defines it. The vendored libraries in `firmware/esp32/vendor` and `tools/web/vendor` keep their own licenses.
