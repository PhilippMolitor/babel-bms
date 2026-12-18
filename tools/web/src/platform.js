// Browser APIs the Rust side can't easily reach: Web Serial, and esptool-js
// for installing firmware. Both need Chrome, Edge or Opera on a computer.
//
// The page talks to the board through a "link": an object with open(),
// send(line), close() that calls onLine(text) per received line and
// onClose() when the board goes away. `SerialLink` is the board's USB serial
// port. The on-board web UI (WiFi hotspot) will add a WebSocket link with the
// same shape, so the rest of the page doesn't care which one it has.

// The board's USB IDs while BabelBMS runs (pid.codes test IDs for now).
const USB_VID = 0x1209;
const USB_PID = 0x0001;
// The ESP32-S3 ROM download mode: Espressif's USB-Serial-JTAG.
const ROM_VID = 0x303a;
const ROM_PID = 0x1001;

export function serialAvailable() {
  return typeof navigator !== "undefined" && !!navigator.serial;
}

export class SerialLink {
  constructor(onLine, onClose) {
    this.onLine = onLine;
    this.onClose = onClose;
    this.port = null;
    this.writer = null;
  }

  // reuse: try a port this site was already allowed to use before asking.
  async open(reuse) {
    let port = null;
    if (reuse) {
      const known = await navigator.serial.getPorts();
      port = known.find((p) => {
        const i = p.getInfo();
        return i.usbVendorId === USB_VID && i.usbProductId === USB_PID;
      }) || null;
      if (!port) return false;
    } else {
      port = await navigator.serial.requestPort({
        filters: [{ usbVendorId: USB_VID, usbProductId: USB_PID }],
      });
    }
    await port.open({ baudRate: 115200 });
    await port.setSignals({ dataTerminalReady: true, requestToSend: true });
    this.port = port;
    this.writer = port.writable.getWriter();
    this.readLoop();
    return true;
  }

  async readLoop() {
    const decoder = new TextDecoder();
    let buf = "";
    try {
      while (this.port && this.port.readable) {
        const reader = this.port.readable.getReader();
        this.reader = reader;
        try {
          for (;;) {
            const { value, done } = await reader.read();
            if (done) break;
            buf += decoder.decode(value, { stream: true });
            let i;
            while ((i = buf.indexOf("\n")) >= 0) {
              const line = buf.slice(0, i).replace(/\r$/, "");
              buf = buf.slice(i + 1);
              if (line) this.onLine(line);
            }
          }
        } finally {
          reader.releaseLock();
        }
      }
    } catch (_) {
      // Unplugged or the board restarted.
    }
    this.port = null;
    this.onClose();
  }

  async send(line) {
    if (!this.writer) throw new Error("not connected");
    await this.writer.write(new TextEncoder().encode(line));
  }

  async close() {
    const port = this.port;
    this.port = null;
    try {
      if (this.reader) await this.reader.cancel();
    } catch (_) {}
    try {
      if (this.writer) this.writer.releaseLock();
    } catch (_) {}
    try {
      if (port) await port.close();
    } catch (_) {}
  }
}

// Asks for the board in ROM download mode. Must run straight from a click.
export async function pickRomPort() {
  return await navigator.serial.requestPort({
    filters: [{ usbVendorId: ROM_VID, usbProductId: ROM_PID }],
  });
}

// Writes `bytes` at `offset` with esptool-js, then restarts the board.
// onProgress(written, total) and onLog(text) report along the way.
export async function flashImage(port, bytes, offset, onProgress, onLog) {
  // Loaded on demand: it is large and only this step needs it.
  const { ESPLoader, Transport } = await import(
    new URL("esptool.js", document.baseURI).href
  );
  const transport = new Transport(port, false);
  const terminal = {
    clean() {},
    writeLine(text) {
      onLog(text);
    },
    write(text) {
      onLog(text);
    },
  };
  const loader = new ESPLoader({ transport, baudrate: 921600, terminal });
  try {
    const chip = await loader.main("default_reset");
    if (!chip.startsWith("ESP32-S3")) {
      throw new Error(`That chip is an ${chip}, not an ESP32-S3.`);
    }
    await loader.writeFlash({
      fileArray: [{ data: bytes, address: offset }],
      flashMode: "keep",
      flashFreq: "keep",
      flashSize: "keep",
      eraseAll: false,
      compress: true,
      reportProgress: (_file, written, total) => onProgress(written, total),
    });
    await loader.after("hard_reset");
  } finally {
    try {
      await transport.disconnect();
    } catch (_) {}
  }
}
