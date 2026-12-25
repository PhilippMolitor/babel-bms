// Browser APIs the Rust side can't easily reach: Web Serial, WebSockets,
// uploads with progress, and esptool-js for installing firmware.
//
// The page talks to the board through a "link": an object with open(reuse),
// send(line), close() that calls onLine(text) per received line and
// onClose() when the board goes away. Two links have that shape:
// - `SerialLink`: the board's USB serial port (Web Serial: Chrome, Edge or
//   Opera on a computer), when the page comes from GitHub Pages;
// - `WsLink`: a WebSocket to the board, when the board serves the page
//   itself on its WiFi hotspot (any browser, phones included).

// The USB IDs to look for come from the Rust side (`src/usb.rs`) as JSON
// lists of Web Serial filters: the board running BabelBMS, the board in its
// ROM download mode, and the ID both share on the ESP32-C3 (asked HELLO to
// tell which it is).

function matches(port, filters) {
  const i = port.getInfo();
  return filters.some(
    (f) => i.usbVendorId === f.usbVendorId && i.usbProductId === f.usbProductId,
  );
}

export function serialAvailable() {
  return typeof navigator !== "undefined" && !!navigator.serial;
}

// How long a port with the shared ID has to answer HELLO.
const HELLO_WAIT_MS = 1500;

export class SerialLink {
  constructor(onLine, onClose, appFilters, downloadFilters, sharedFilters) {
    this.onLine = onLine;
    this.onClose = onClose;
    this.appFilters = JSON.parse(appFilters);
    this.downloadFilters = JSON.parse(downloadFilters);
    this.sharedFilters = JSON.parse(sharedFilters);
    // Set while asking a port with the shared ID for HELLO.
    this.onHello = null;
    this.port = null;
    this.writer = null;
  }

  // reuse: try a port this site was already allowed to use before asking.
  // Resolves true once open, false when reuse found no board, and
  // "download" when the picked board is in its download mode: it has no
  // setup console then, only the firmware installer can use it.
  async open(reuse) {
    let port = null;
    if (reuse) {
      const known = await navigator.serial.getPorts();
      port =
        known.find((p) => matches(p, this.appFilters)) ||
        known.find((p) => matches(p, this.sharedFilters)) ||
        null;
      if (!port) return false;
    } else {
      // The download mode is listed too: a board waiting there would
      // otherwise leave the picker empty, with nothing to say why.
      port = await navigator.serial.requestPort({
        filters: [...this.appFilters, ...this.downloadFilters],
      });
      if (!matches(port, this.appFilters) && !matches(port, this.sharedFilters)) {
        return "download";
      }
    }
    await port.open({ baudRate: 115200 });
    // Both lines at once: on USB-Serial-JTAG, RTS without DTR resets the chip.
    await port.setSignals({ dataTerminalReady: true, requestToSend: true });
    this.port = port;
    this.writer = port.writable.getWriter();
    this.readLoop();
    if (matches(port, this.appFilters)) return true;
    // The shared ID: an ESP32-C3 running BabelBMS answers HELLO, the ROM
    // download mode doesn't.
    const hello = new Promise((resolve) => {
      this.onHello = resolve;
      setTimeout(() => resolve(false), HELLO_WAIT_MS);
    });
    try {
      await this.send("HELLO\n");
    } catch (_) {}
    const answered = await hello;
    this.onHello = null;
    if (answered) return true;
    await this.close();
    return reuse ? false : "download";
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
              if (line.startsWith("HELLO ") && this.onHello) this.onHello(true);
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

// The page's own origin as a WebSocket URL to the board's console.
function wsUrl() {
  const u = new URL("ws", document.baseURI);
  u.protocol = u.protocol === "https:" ? "wss:" : "ws:";
  return u.href;
}

export class WsLink {
  constructor(onLine, onClose) {
    this.onLine = onLine;
    this.onClose = onClose;
    this.ws = null;
  }

  // Connects to the board that served this page. `reuse` has no meaning here.
  open(_reuse) {
    return new Promise((resolve, reject) => {
      const ws = new WebSocket(wsUrl());
      let opened = false;
      ws.onopen = () => {
        opened = true;
        this.ws = ws;
        resolve(true);
      };
      ws.onmessage = (ev) => {
        for (const line of String(ev.data).split("\n")) {
          const l = line.replace(/\r$/, "");
          if (l) this.onLine(l);
        }
      };
      ws.onclose = () => {
        this.ws = null;
        if (opened) {
          this.onClose();
          return;
        }
        // The board wants the password again: the reload brings its login page.
        fetch(new URL("api/info", document.baseURI), { cache: "no-store" })
          .then((r) => {
            if (r.status === 401) location.reload();
          })
          .catch(() => {});
        reject(new Error("The board doesn't answer. Is this device still on its WiFi?"));
      };
    });
  }

  async send(line) {
    if (!this.ws) throw new Error("not connected");
    this.ws.send(line);
  }

  async close() {
    const ws = this.ws;
    this.ws = null;
    if (ws) ws.close();
  }
}

// The link for how this page was opened.
export function makeLink(onboard, onLine, onClose, appFilters, downloadFilters, sharedFilters) {
  return onboard
    ? new WsLink(onLine, onClose)
    : new SerialLink(onLine, onClose, appFilters, downloadFilters, sharedFilters);
}

// The board's `/api/info` when it serves this page itself, else null.
export async function onboardInfo() {
  try {
    const r = await fetch(new URL("api/info", document.baseURI), { cache: "no-store" });
    if (!r.ok) return null;
    const info = await r.json();
    return info && info.onboard ? JSON.stringify(info) : null;
  } catch (_) {
    return null;
  }
}

// Sends a firmware image to the board over WiFi. onProgress(sent, total)
// reports the upload; resolves when the board accepted it.
export function uploadFirmware(bytes, onProgress) {
  return new Promise((resolve, reject) => {
    const x = new XMLHttpRequest();
    x.open("POST", new URL("api/update", document.baseURI));
    x.upload.onprogress = (e) => {
      if (e.lengthComputable) onProgress(e.loaded, e.total);
    };
    x.onload = () => {
      if (x.status === 200) resolve(x.responseText);
      else if (x.status === 401) reject(new Error("The board wants its password. Reload this page to log in."));
      else reject(new Error(x.responseText.trim() || `HTTP ${x.status}`));
    };
    x.onerror = () => reject(new Error("The upload broke off. Is this device still on the board's WiFi?"));
    x.send(bytes);
  });
}

// The bytes of a file the user picked in an <input type=file>.
export async function readFile(file) {
  return new Uint8Array(await file.arrayBuffer());
}

// Hands the browser a text to download as a file.
export function saveFile(name, text) {
  const url = URL.createObjectURL(new Blob([text], { type: "application/toml" }));
  const link = document.createElement("a");
  link.href = url;
  link.download = name;
  document.body.append(link);
  link.click();
  link.remove();
  // Safari reads it only after the click is through.
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
}

// Asks for the board in ROM download mode. Must run straight from a click.
// `filters` is a JSON list of Web Serial filters; an empty list shows every
// serial port, for a board behind a bridge nobody listed.
export async function pickRomPort(filters) {
  const f = JSON.parse(filters);
  return await navigator.serial.requestPort(f.length ? { filters: f } : {});
}

// The chip an image is built for, from the chip id in its first image
// header (byte 12; the merged image starts with the bootloader's header).
const IMAGE_CHIPS = { 5: "ESP32-C3", 9: "ESP32-S3" };

function imageChip(bytes) {
  if (bytes.length < 16 || bytes[0] !== 0xe9) return null;
  return IMAGE_CHIPS[bytes[12] | (bytes[13] << 8)] ?? null;
}

// "Update this board" sets a flag that keeps the chip in download mode, and
// only losing power clears it: a reset alone would come back to download mode.
// esptool clears it before its reset, esptool-js 0.7.1 doesn't. Bit 0 of
// RTC_CNTL_OPTION1, per chip.
const DOWNLOAD_FLAG_REG = { "ESP32-C3": 0x600080f4, "ESP32-S3": 0x6000812c };

// Restarts the board into the firmware just written. esptool-js 0.7.1's
// "hard_reset" only lowers RTS, which its USB-Serial-JTAG download-mode
// entry already left low: the chip stayed in download mode until it was
// unplugged. RTS with DTR low resets it; DTR still low when RTS drops picks
// a normal boot. On a USB-UART bridge's auto-reset circuit the same pulse
// holds EN low with IO0 high.
async function restartIntoFirmware(transport) {
  await transport.setDTR(false);
  await transport.setRTS(true);
  await new Promise((resolve) => setTimeout(resolve, 100));
  await transport.setRTS(false);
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
    // An image for another chip would leave the board unable to boot.
    const want = offset === 0 ? imageChip(bytes) : null;
    if (!want) {
      throw new Error("That file is not a BabelBMS image for a chip this app knows.");
    }
    if (!chip.startsWith(want)) {
      throw new Error(`That chip is an ${chip}, but this image is for an ${want}. Pick the board you have.`);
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
    await loader.writeReg(DOWNLOAD_FLAG_REG[want], 0, 1);
    await restartIntoFirmware(transport);
  } finally {
    try {
      await transport.disconnect();
    } catch (_) {}
  }
}

/**
 * Copies a text; whether it worked. The clipboard API is only there on
 * https and localhost, and the board serves this page over plain http: there
 * the old way through a selection still works.
 */
export async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    const area = document.createElement("textarea");
    area.value = text;
    area.style.position = "fixed";
    area.style.opacity = "0";
    const focused = document.activeElement;
    document.body.append(area);
    area.select();
    const done = document.execCommand("copy");
    area.remove();
    focused?.focus();
    return done;
  }
}
