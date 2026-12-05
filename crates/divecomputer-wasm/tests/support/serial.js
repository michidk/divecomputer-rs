import { expect } from "bun:test";
// A browser-shaped serial port, exercising real stream readers/writers and Wasm.
export class Port {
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
export const hex = (bytes) => Array.from(bytes, (b) => b.toString(16).padStart(2,"0")).join("");
export function backup(result) {
  return JSON.stringify({...result, dives:result.dives.map((r)=>({data:hex(r.data),fingerprint:hex(r.fingerprint)}))});
}

export function crc3740(bytes, initial = 0xffff) {
  let value = initial;
  for (const byte of bytes) {
    value ^= byte << 8;
    for (let bit=0;bit<8;bit++) value = ((value<<1) ^ ((value&0x8000) ? 0x1021 : 0)) & 0xffff;
  }
  return value;
}

