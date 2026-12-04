import { afterAll, beforeAll, expect, test } from "bun:test";
import init, { downloadDevice, exportDeviceDiveJson, parseDeviceDive } from "../www/pkg/divecomputer_wasm.js";
import { readSavedDives } from "../www/files.js";

await init({ module_or_path: await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm", import.meta.url)).arrayBuffer() });

// Synthetic GATT exchanges, not captures or hardware attestations. The real Wasm
// binding, browser packet backend, family session and parser all execute here.
class Characteristic extends EventTarget {
  async startNotifications() { return this; }
  async writeValueWithResponse(bytes) { this.write(Uint8Array.from(bytes)); }
  push(bytes) {
    this.value = new DataView(Uint8Array.from(bytes).buffer);
    this.dispatchEvent(new Event("characteristicvaluechanged"));
  }
}
const original = Object.getOwnPropertyDescriptor(globalThis, "BluetoothRemoteGATTCharacteristic");
beforeAll(() => Object.defineProperty(globalThis, "BluetoothRemoteGATTCharacteristic", { configurable: true, value: Characteristic }));
afterAll(() => {
  if (original) Object.defineProperty(globalThis, "BluetoothRemoteGATTCharacteristic", original);
  else delete globalThis.BluetoothRemoteGATTCharacteristic;
});
function device(profile, name, exchange, packetSize, prefix = []) {
  const notify = new Characteristic();
  const write = new Characteristic();
  const gatt = {
    connected: true,
    disconnect() { this.connected = false; },
    async getPrimaryService(uuid) {
      expect(uuid).toBe(profile.service);
      return { async getCharacteristic(uuid) {
        if (uuid === profile.write) return write;
        expect(uuid).toBe(profile.notify);
        return notify;
      } };
    },
  };
  write.write = (request) => {
    const reply = exchange(request);
    for (let offset = 0; offset < reply.length; offset += packetSize) {
      notify.push([...prefix, ...reply.slice(offset, offset + packetSize)]);
    }
  };
  return { name, gatt };
}
const idiveProfile = {
  service: "49535343-fe7d-4ae5-8fa9-9fafd205e455",
  write: "49535343-8841-43f4-a8d4-ecbe34729bb3",
  notify: "49535343-1e4d-4bd9-ba61-23c647249616",
};
const smartProfile = {
  service: "fdcdeaaa-295d-470e-bf15-04217b7aa0a0",
  write: "a188b7dd-debb-449a-852d-c243d46b4b1a",
  notify: "aa0c68f0-ea9c-493d-8112-62879e72af68",
};
const le32 = (n) => [n & 255, (n >>> 8) & 255, (n >>> 16) & 255, (n >>> 24) & 255];
function frame(payload) {
  const packet = [0x55, payload.length, ...payload];
  let crc = 0xffff;
  for (const byte of packet) {
    crc ^= byte << 8;
    for (let i = 0; i < 8; i++) crc = ((crc << 1) ^ ((crc & 0x8000) ? 0x1021 : 0)) & 0xffff;
  }
  return [...packet, crc >>> 8, crc & 255];
}
const hex = (bytes) => Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
function backup(result) {
  return JSON.stringify({ ...result, dives: result.dives.map((raw) => ({ data: hex(raw.data), fingerprint: hex(raw.fingerprint) })) });
}

test("Ratio browser download uses UART framing and saves offline parser context", async () => {
  const firmware = 40_000_000;
  const identity = [0x60, 0, ...le32(firmware), ...le32(12345), ...new Array(16).fill(0)];
  const header = new Uint8Array(54);
  header.set(le32(500_000_000), 7);
  header.set([0x10, 0x27], 11);
  header.set(le32(firmware), 42);
  header[48] = 30;
  const script = [
    [[0x11, 0xed], identity],
    [[0x78, 0x8d], [1, 0, 1, 0]],
    [[0x79, 1, 0], Array.from(header)],
  ];
  const selected = device(idiveProfile, "RATIO-12345", (request) => {
    const [expected, reply] = script.shift();
    expect(Array.from(request)).toEqual(frame(expected));
    return frame([expected[0], ...reply, 6]);
  }, 20);
  const received = [];
  const result = await downloadDevice(selected, "divesystem-idive", null, (raw) => received.push(raw));
  expect(script).toHaveLength(0);
  expect(selected.gatt.connected).toBe(false);
  expect(result.serial).toBe("12345");
  expect(result.parserContext).toEqual({ family: "divesystem-idive", firmware });
  expect(received).toHaveLength(1);
  expect(received[0].parseError).toBeUndefined();
  expect(received[0].metadata.parserContext).toEqual(result.parserContext);
  const restored = readSavedDives(backup(result), parseDeviceDive);
  expect(restored.dives[0].dive).toEqual(received[0].dive);
  expect(JSON.parse(exportDeviceDiveJson([header], result)).dives).toHaveLength(1);
  expect(() => parseDeviceDive(header, { ...result, parserContext: undefined })).toThrow();
  expect(() => parseDeviceDive(header, { ...result, parserContext: { family: "uwatec-smart", deviceTicks: 1, hostUnixMillis: 0 } })).toThrow("conflicts");
});

test("Uwatec browser download skips IrDA handshake and restores clock metadata", async () => {
  const raw = new Uint8Array(84);
  raw.set([0xa5, 0xa5, 0x5a, 0x5a]);
  raw.set(le32(raw.length), 4);
  raw.set(le32(100), 8);
  const script = [
    [[1, 0x10], [0x50]],
    [[1, 0x14], le32(12345)],
    [[1, 0x1a], le32(200)],
    [[9, 0xc6, ...le32(0), 0x10, 0x27, 0, 0], le32(raw.length)],
    [[9, 0xc4, ...le32(0), 0x10, 0x27, 0, 0], [...le32(raw.length + 4), ...raw]],
  ];
  const selected = device(smartProfile, "Luna 2.0", (request) => {
    const [expected, reply] = script.shift();
    expect(Array.from(request)).toEqual(expected);
    return reply;
  }, 19, [0]);
  const received = [];
  const result = await downloadDevice(selected, "uwatec-smart", null, (raw) => received.push(raw));
  expect(script).toHaveLength(0);
  expect(selected.gatt.connected).toBe(false);
  expect(result.parserContext.family).toBe("uwatec-smart");
  expect(result.parserContext.deviceTicks).toBe(200);
  expect(Number.isSafeInteger(result.parserContext.hostUnixMillis)).toBe(true);
  expect(received[0].parseError).toBeUndefined();
  expect(received[0].metadata.parserContext).toEqual(result.parserContext);
  const restored = readSavedDives(backup(result), parseDeviceDive);
  expect(restored.dives[0].dive).toEqual(received[0].dive);
  expect(JSON.parse(exportDeviceDiveJson([raw], result)).dives).toHaveLength(1);
  expect(() => exportDeviceDiveJson([raw], { ...result, serial: null })).toThrow();
  expect(() => parseDeviceDive(raw, { ...result, modelCode: 0x150 })).toThrow("8-bit");
});

test("legacy Smart parsing uses the saved clock rather than today's browser clock", () => {
  const raw = new Uint8Array(92);
  raw.set([0xa5, 0xa5, 0x5a, 0x5a]);
  raw.set(le32(raw.length), 4);
  raw.set(le32(100), 8);
  const metadata = { family: "uwatec-smart", modelCode: 0x10, serial: "12345",
    parserContext: { family: "uwatec-smart", deviceTicks: 200, hostUnixMillis: 1_700_000_000_000 } };
  const parsed = parseDeviceDive(raw, metadata);
  expect(parsed.start).toBe("2023-11-14T22:12:30");
  expect(parsed.utc_offset).toBe(0);
  expect(() => parseDeviceDive(raw, { ...metadata, parserContext: null })).toThrow();
});
