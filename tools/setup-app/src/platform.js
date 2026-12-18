// Browser APIs the Rust side can't easily reach: Web Serial and the File
// System Access API (writing the firmware onto the board's UF2 drive).
// Both are Chrome / Edge / Opera only.

const USB_VID = 0x1209;
const USB_PID = 0x0001;

export function serialAvailable() {
  return typeof navigator !== "undefined" && !!navigator.serial;
}

export function driveAvailable() {
  return typeof window !== "undefined" && "showDirectoryPicker" in window;
}

// The board's USB serial port, read as text lines.
export class Board {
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

// Asks for the board's UF2 drive and returns { dir, info } where info is
// the text of INFO_UF2.TXT.
export async function pickDrive() {
  const dir = await window.showDirectoryPicker({ id: "bms-hid-uf2", mode: "readwrite" });
  let info;
  try {
    const f = await (await dir.getFileHandle("INFO_UF2.TXT")).getFile();
    info = await f.text();
  } catch (_) {
    throw new Error("That folder isn't the board's USB drive (it has no INFO_UF2.TXT).");
  }
  return { dir, info };
}

// Writes the firmware onto the drive. The board flashes the blocks as they
// arrive and restarts when the last one is in, which can make the final
// steps of the write fail: that is reported as "restarted".
export async function writeFirmware(dir, name, bytes) {
  const handle = await dir.getFileHandle(name, { create: true });
  const w = await handle.createWritable();
  await w.write(bytes);
  try {
    await w.close();
    return "written";
  } catch (_) {
    return "restarted";
  }
}
