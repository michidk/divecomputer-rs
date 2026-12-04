import { expect, test } from "bun:test";
import init, { downloadSerialDevice, parseDeviceDive, exportDeviceDiveJson } from "../www/pkg/divecomputer_wasm.js";
import { readSavedDives } from "../www/files.js";
await init({ module_or_path: await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm", import.meta.url)).arrayBuffer() });

// A browser-shaped serial port, exercising real stream readers/writers and Wasm.
class Port {
  events = [];
  async open(options) {
    this.events.push(["open", options]);
    this.readable = new ReadableStream({ start: (controller) => { this.controller = controller; }, cancel: () => { this.events.push(["cancel"]); } });
    this.writable = new WritableStream({ write: (bytes) => this.exchange(Uint8Array.from(bytes)), close: () => { this.events.push(["writer-close"]); } });
  }
  async setSignals(signals) { this.events.push(["signals", signals]); }
  async close() {
    expect(this.readable.locked).toBe(false);
    expect(this.writable.locked).toBe(false);
    this.events.push(["close"]);
  }
  push(bytes) { for (let i = 0; i < bytes.length; i += 9) this.controller.enqueue(Uint8Array.from(bytes.slice(i, i + 9))); }
}
function frame(payload) {
  const checksum = (-payload.reduce((a, b) => a + b, 0)) & 255;
  return [2, payload.length & 255, payload.length >>> 8, ...payload, checksum, 3];
}
function zeagleRecord() {
  const bytes = new Uint8Array(35);
  for (const [offset, digits] of [[1,[1,2,3]], [5,[2,3,4]], [8,[2,6]], [10,[11]], [11,[2,9]], [22,[1,8,5]], [25,[1,2,0]], [28,[1,2]], [30,[3,0]], [46,[2,1]], [44,[3,2]], [42,[15,0]]]) {
    digits.forEach((value,i) => { const n=offset+i; bytes[n>>1] = (n%2) ? (bytes[n>>1]&240)|value : (bytes[n>>1]&15)|(value<<4); });
  }
  bytes.set([0x21,0x23,0xff],32);
  return bytes;
}
const hex = (bytes) => Array.from(bytes, (b) => b.toString(16).padStart(2,"0")).join("");

test("Web Serial downloads Zeagle, retains partial chunks and releases both stream locks", async () => {
  const raw = zeagleRecord();
  const memory = new Uint8Array(32768).fill(255);
  memory.set(raw,0x3fa0);
  memory.set([0xa0,0x3f],0x7ec0);
  memory.set([0,0,0xc3,0x3f],0x7f3c);
  const port = new Port();
  let requests = 0;
  port.exchange = (request) => {
    requests++;
    const payload = Array.from(request.slice(3,-2));
    expect(Array.from(request)).toEqual(frame(payload));
    port.push(request); // cable echoes each command
    if (payload[0] === 0x41) port.push(frame(new Array(8).fill(0)));
    else {
      expect(payload[0]).toBe(0x4d);
      const address = payload[1] | (payload[2] << 8);
      port.push(frame([0,...memory.slice(address,address+64)]));
    }
  };
  const received = [];
  const result = await downloadSerialDevice(port, { family:"zeagle-n2ition3", serial:"test-serial" }, null, (dive) => received.push(dive));
  expect(requests).toBe(513);
  expect(port.events[0]).toEqual(["open", { baudRate:4800, dataBits:8, parity:"none", stopBits:1, flowControl:"none", bufferSize:4096 }]);
  expect(port.events.slice(-3)).toEqual([["cancel"],["writer-close"],["close"]]);
  expect(received).toHaveLength(1);
  expect(received[0].parseError).toBeUndefined();
  expect(received[0].dive.start).toBe("2026-11-29T12:30:00");
  const saved = JSON.stringify({...result, dives:result.dives.map((r)=>({data:hex(r.data),fingerprint:hex(r.fingerprint)}))});
  expect(readSavedDives(saved,parseDeviceDive).dives[0].dive).toEqual(received[0].dive);
  expect(JSON.parse(exportDeviceDiveJson([raw],result)).dives).toHaveLength(1);
});

test("Web Serial closes streams after a malformed device reply", async () => {
  const port = new Port();
  port.exchange = (request) => { port.push(new Array(request.length+13).fill(0)); };
  await expect(downloadSerialDevice(port,{family:"zeagle-n2ition3"},null,null)).rejects.toThrow("echo");
  expect(port.events.slice(-3)).toEqual([["cancel"],["writer-close"],["close"]]);
});

test("serial routes reject unsupported families before opening a port", async () => {
  const port = new Port();
  await expect(downloadSerialDevice(port,{family:"made-up"},null,null)).rejects.toThrow("not implemented");
  expect(port.events).toEqual([]);
});
