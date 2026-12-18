// Web Bluetooth glue (Chrome, Edge, Opera; not Firefox or Safari).
// The page never sees a device's MAC address: browsers hide it.

const JBD_SERVICE = 0xff00;
const JBD_NOTIFY = 0xff01;
const JBD_WRITE = 0xff02;
const JK_SERVICE = 0xffe0;

export function bluetoothAvailable() {
  return typeof navigator !== "undefined" && !!navigator.bluetooth;
}

// Shows the browser's device chooser filtered to JBD / JK BMSes.
// Resolves to { device, name, kind } with kind 1 (JBD), 2 (JK) or 0 (unknown).
export async function pickBms() {
  const device = await navigator.bluetooth.requestDevice({
    filters: [
      { services: [JBD_SERVICE] },
      { services: [JK_SERVICE] },
      { namePrefix: "JK" },
    ],
    optionalServices: [JBD_SERVICE, JK_SERVICE],
  });
  let kind = 0;
  try {
    const server = await device.gatt.connect();
    try {
      await server.getPrimaryService(JBD_SERVICE);
      kind = 1;
    } catch (_) {
      try {
        await server.getPrimaryService(JK_SERVICE);
        kind = 2;
      } catch (_) {}
    }
  } finally {
    if (device.gatt.connected) device.gatt.disconnect();
  }
  return { device, name: device.name || "", kind };
}

// A JBD UART link: write frames, read notifications one by one.
export class JbdLink {
  constructor() {
    this.queue = [];
    this.waiters = [];
  }

  async open(device) {
    this.device = device;
    const server = await device.gatt.connect();
    const service = await server.getPrimaryService(JBD_SERVICE);
    this.tx = await service.getCharacteristic(JBD_WRITE);
    const rx = await service.getCharacteristic(JBD_NOTIFY);
    rx.addEventListener("characteristicvaluechanged", (e) => {
      const v = e.target.value;
      const bytes = new Uint8Array(v.buffer.slice(v.byteOffset, v.byteOffset + v.byteLength));
      const w = this.waiters.shift();
      if (w) w(bytes);
      else this.queue.push(bytes);
    });
    await rx.startNotifications();
  }

  async send(bytes) {
    if (this.tx.properties.writeWithoutResponse && this.tx.writeValueWithoutResponse) {
      await this.tx.writeValueWithoutResponse(bytes);
    } else {
      await this.tx.writeValue(bytes);
    }
  }

  // Resolves to the next notification, or null after timeoutMs.
  next(timeoutMs) {
    if (this.queue.length) return Promise.resolve(this.queue.shift());
    return new Promise((resolve) => {
      const w = (bytes) => {
        clearTimeout(timer);
        resolve(bytes);
      };
      const timer = setTimeout(() => {
        this.waiters = this.waiters.filter((x) => x !== w);
        resolve(null);
      }, timeoutMs);
      this.waiters.push(w);
    });
  }

  close() {
    if (this.device && this.device.gatt.connected) this.device.gatt.disconnect();
  }
}
