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

const maresProfile = {
  service: "544e326b-5b72-c6b0-1c46-41c1bc448118",
  write: "99a91ebd-b21f-1689-bb43-681f1f55e966",
  notify: "1d1aae28-d2a8-91a1-1242-9d2973fbe571",
};

// Fixed mode deliberately fragments replies. Variable mode must keep each
// response notification whole and wait for AA before sending object arguments.
for (const [product, code, variable] of [["Genius", 0x1c, false], ["Sirius", 0x2f, true]]) {
  test(`Mares ${product} browser route selects its version-defined carriage`, async () => {
    const version = new Uint8Array(140);
    version.set(new TextEncoder().encode(product), 0x46);
    const serial = new Uint8Array(16);
    serial.set(new TextEncoder().encode("001234"), 10);
    const header = new Uint8Array(184);
    header.set([1, 0]);
    header.set(le32(0x7e777bce), 8);
    header.set([1, 0], 32);
    header.set([250, 0], 34);
    header.set(le32(0x15 | (0x4f << 7) | (1 << 21)), 84);
    const objects = [
      [0x2000, 2, le32(code), true],
      [0x2000, 4, Array.from(serial), false],
      [0x2008, 1, [1, 0], true],
      [0x3000, 2, Array.from(header), false],
      [0x3000, 3, null, false],
    ];
    let awaitingArgs = false;
    let remaining = [];
    let toggle = 0;
    const selected = device(maresProfile, "Mares", (request) => {
      if (awaitingArgs) {
        awaitingArgs = false;
        const [index, sub, value, expedited] = objects.shift();
        expect(Array.from(request)).toEqual([0x40, index & 255, index >>> 8, sub, ...new Array(12).fill(0)]);
        let reply = [value === null ? 0x80 : expedited ? 0x42 : 0x41, index & 255, index >>> 8, sub];
        reply.push(...(value === null ? le32(0x08000020) : expedited ? value : le32(value.length)));
        reply = [...reply, ...new Array(16 - reply.length).fill(0)];
        if (value && !expedited) { remaining = value; toggle = 0; }
        return [...reply, 0xea];
      }
      expect(request).toHaveLength(2);
      expect(request[1]).toBe(request[0] ^ 0xa5);
      if (request[0] === 0xc2) return [0xaa, ...version, 0xea];
      if (request[0] === 0xbf) { awaitingArgs = true; return [0xaa]; }
      expect(request[0]).toBe(toggle ? 0xfe : 0xac);
      const payload = remaining.slice(0, variable ? 241 : 124);
      remaining = remaining.slice(payload.length);
      const flag = (toggle << 4) | (remaining.length === 0 ? 1 : 0);
      toggle ^= 1;
      return [0xaa, flag, ...payload, 0xea];
    }, variable ? 244 : 19);
    const received = [];
    const result = await downloadDevice(selected, "mares-genius", null, (raw) => received.push(raw));
    expect(objects).toHaveLength(0);
    expect(remaining).toHaveLength(0);
    expect(awaitingArgs).toBe(false);
    expect(selected.gatt.connected).toBe(false);
    expect(result.model).toBe(product);
    expect(result.modelCode).toBe(code);
    expect(result.serial).toBe("001234");
    expect(received).toHaveLength(1);
    expect(received[0].parseError).toBeUndefined();
    expect(readSavedDives(backup(result), parseDeviceDive).dives[0].dive).toEqual(received[0].dive);
    expect(JSON.parse(exportDeviceDiveJson([header], result)).dives).toHaveLength(1);
    expect(() => exportDeviceDiveJson([header], { ...result, serial: null })).toThrow();
  });
}

test("shared Mares service rejects a binary-memory product before object commands", async () => {
  const version = new Uint8Array(140);
  version.set(new TextEncoder().encode("Smart"), 0x46);
  let requests = 0;
  const selected = device(maresProfile, "Mares Smart", (request) => {
    requests++;
    expect(Array.from(request)).toEqual([0xc2, 0x67]);
    return [0xaa, ...version, 0xea];
  }, 20);
  await expect(downloadDevice(selected, "mares-genius", null, null)).rejects.toThrow("no Genius-generation BLE carriage");
  expect(requests).toBe(1);
  expect(selected.gatt.connected).toBe(false);
});

test("VTX browser download uses raw GATT, B1 reads and no E5 access handshake", async () => {
  const profile = {
    service: "da2b84f1-6279-48de-bdc0-afbea0226079",
    notify: "18cda784-4bd3-4370-85bb-bfed91ec86af",
    write: "bf03260c-7205-4c25-af43-93b1c299d159",
  };
  const memory = new Uint8Array(0x40000).fill(0xff);
  memory.fill(0, 0, 16);
  memory.set([0x45, 0x57, 0, 0x11, 0x24], 8);
  memory.set([0, 9, 0, 9], 0x44);
  const raw = new Uint8Array(128);
  raw.set([0x25, 0x89]);
  raw.set([0, 1, 6, 1], 4); // inclusive profile pages 0x100..0x106
  raw.set([11, 29, 26], 8);
  raw[0x2a] = 21;
  raw[0x39] = 4; // one gas
  raw[79] = 77;
  memory.set(raw.slice(0, 16), 0x900);
  memory.set(raw.slice(16), 0x1000);
  const requests = [];
  const reply = (data) => [0x5a, ...data, data.reduce((sum, byte) => (sum + byte) & 255, 0)];
  const selected = device(profile, "EW001124", (request) => {
    requests.push(Array.from(request));
    if (request[0] === 0x84) {
      expect(Array.from(request)).toEqual([0x84]);
      return reply(new TextEncoder().encode("OCEANVTX \0\0 2048"));
    }
    if (request[0] === 0x6a) {
      expect(Array.from(request)).toEqual([0x6a, 5, 0xa5, 0]);
      return [0xa5];
    }
    expect(request).toHaveLength(3);
    expect(request[0]).toBe(0xb1);
    const address = ((request[1] << 8) | request[2]) * 16;
    return reply(memory.slice(address, address + 16));
  }, 7);
  const received = [];
  const result = await downloadDevice(selected, "pelagic-atom2", null, (raw) => received.push(raw));
  expect(selected.gatt.connected).toBe(false);
  expect(result.modelCode).toBe(0x4557);
  expect(result.serial).toBe("001124");
  expect(requests.filter((r) => r[0] === 0xb1)).toHaveLength(10);
  expect(received).toHaveLength(1);
  expect(received[0].parseError).toBeUndefined();
  expect(received[0].data).toEqual(raw);
  expect(readSavedDives(backup(result), parseDeviceDive).dives[0].dive).toEqual(received[0].dive);
  expect(JSON.parse(exportDeviceDiveJson([raw], result)).dives).toHaveLength(1);
});
