import { afterAll, beforeAll, expect, test } from "bun:test";
import init, { downloadDevice, exportDeviceDiveJson, bluetoothProfiles } from "../www/pkg/divecomputer_wasm.js";
import { Characteristic } from "./support/gatt.js";
import { crc, le16, le32, apneaFit } from "./support/garmin.js";
await init({ module_or_path: await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm", import.meta.url)).arrayBuffer() });
const original = Object.getOwnPropertyDescriptor(globalThis, "BluetoothRemoteGATTCharacteristic");
beforeAll(() => Object.defineProperty(globalThis, "BluetoothRemoteGATTCharacteristic", { configurable: true, value: Characteristic }));
afterAll(() => { if (original) Object.defineProperty(globalThis, "BluetoothRemoteGATTCharacteristic", original); else delete globalThis.BluetoothRemoteGATTCharacteristic; });
const service = "6a4e2800-667b-11e3-949a-0800200c9a66";
function frame(kind, payload) {
  const raw = [...le16(payload.length + 6), ...le16(kind), ...payload]; raw.push(...le16(crc(raw)));
  const encoded = [0]; let marker = 0, count = 1;
  for (const byte of raw) {
    if (byte === 0) { encoded[marker] = count; marker = encoded.length; encoded.push(0); count = 1; }
    else { encoded.push(byte); if (++count === 255) { encoded[marker] = count; marker = encoded.length; encoded.push(0); count = 1; } }
  }
  encoded[marker] = count; return [0, ...encoded, 0];
}
function decode(encoded) {
  const raw = [];
  for (let position = 0; position < encoded.length;) {
    const count = encoded[position++]; raw.push(...encoded.slice(position, position + count - 1)); position += count - 1;
    if (count < 255 && position < encoded.length) raw.push(0);
  }
  expect(crc(raw)).toBe(0); expect(raw[0] | raw[1] << 8).toBe(raw.length);
  return [raw[2] | raw[3] << 8, raw.slice(4, -2)];
}
function fit() {
  const records = [0x40,0,0,12,0,1,0,1,0,0,53, 0x41,0,0,20,0,3,253,4,0x86,92,4,0x86,13,1,1, 1,...le32(0x40bda520),...le32(12345),18];
  const bytes = [12,0x20,0x54,8,...le32(records.length),46,70,73,84,...records]; return [...bytes,...le16(crc(bytes))];
}
function simulated({ reliable = false, channel = 0, shared = false, status = 0, apnea = false } = {}) {
  const notify = new Characteristic(), write = shared ? notify : new Characteristic(); write.properties = { write: true };
  const data = apnea ? Array.from(apneaFit()) : fit(), requests = [], writes = [], host = [], management = [], handle = reliable ? 0x83 : 0x21;
  let received = 0, sent = 0;
  const identity = [2,0,0,0,0,0,0,0,1,0,0,64,0,0,0];
  function header(sequence = 0) { return [0xb0 | received >>> 2, (received & 3) << 6 | sequence]; }
  function respond(kind, payload) {
    const bytes = frame(kind, payload), maximum = reliable ? 18 : 19;
    for (let offset = 0; offset < bytes.length; offset += maximum) {
      const prefix = reliable ? header(sent++ & 63) : [handle]; notify.push([...prefix, ...bytes.slice(offset, offset + maximum)]);
    }
  }
  function file(bytes) {
    respond(5000, [...le16(5002),0,0,...le32(bytes.length)]);
    respond(5004, [1,...le16(crc(bytes)),...le32(0),...bytes]);
  }
  function command(kind, payload) {
    requests.push(kind);
    if (kind === 5002) {
      const index = payload[0] | payload[1] << 8;
      if (index === 0) file([7,0,128,4,0,0,0,0,...le32(data.length),...le32(0x40bda520)]);
      else { expect(index).toBe(7); file(data); }
    } else expect([5000,5007,5024,5030,5031,5050]).toContain(kind);
  }
  write.exchange = bytes => {
    bytes = Array.from(bytes); writes.push(bytes); expect(bytes.length).toBeLessThanOrEqual(20);
    if (bytes[0] === 0) {
      management.push(bytes[1]); expect(bytes.slice(2, 12)).toEqual([2,0,0,0,0,0,0,0,1,0]);
      if (bytes[1] === 0) {
        expect(bytes[12]).toBe(2);
        notify.push([0,1,...bytes.slice(2,12),status,...(status ? [] : [handle,Number(reliable),1])]);
        if (!status) { respond(5024, identity); respond(5050, [0]); }
      } else {
        expect(bytes[1]).toBe(2); expect(bytes[12]).toBe(handle); notify.push([0,3,...bytes.slice(2,13),0]);
      }
      return;
    }
    const payload = bytes.slice(reliable ? 2 : 1);
    if (reliable) {
      expect((bytes[0] >> 4) & 7).toBe(3);
      if (!payload.length) return;
      expect(bytes[1] & 63).toBe(received & 63); received = received + 1 & 63; notify.push(header());
    } else expect(bytes[0]).toBe(handle);
    for (const byte of payload) { if (byte !== 0) host.push(byte); else if (host.length) { const message = decode(host.splice(0)); command(...message); } }
  };
  const gatt = {
    connected: true,
    disconnect() { this.connected = false; },
    async connect() { this.connected = true; return this; },
    async getPrimaryService(uuid) {
      if (uuid !== service) throw new DOMException("service absent", "NotFoundError");
      return { async getCharacteristic(uuid) {
        if (uuid === `6a4e281${channel}-667b-11e3-949a-0800200c9a66`) return notify;
        if (!shared && uuid === `6a4e282${channel}-667b-11e3-949a-0800200c9a66`) return write;
        throw new DOMException("characteristic absent", "NotFoundError");
      } };
    },
  };
  return { device: { name: "Garmin", gatt }, notify, requests, writes, management, data };
}
for (const options of [{}, { reliable: true }, { channel: 3 }, { shared: true, channel: 2 }]) test(`Garmin multi-link actual Wasm download ${JSON.stringify(options)}`, async () => {
  const fake = simulated(options), result = await downloadDevice(fake.device, "garmin-descent", null, null);
  expect(result.dives).toHaveLength(1); expect(result.dives[0].parseError).toBeUndefined();
  expect(result.dives[0].dive.samples[0].depth).toBeCloseTo(12.345);
  expect(Array.from(result.dives[0].data)).toEqual(fake.data);
  expect(JSON.parse(exportDeviceDiveJson([result.dives[0].data], result)).dives).toHaveLength(1);
  expect(fake.requests.filter(kind => kind === 5002)).toHaveLength(2); expect(fake.management).toEqual([0,2]);
  expect(fake.notify.listeners).toBe(0); expect(fake.device.gatt.connected).toBe(false);
});
test("Garmin multilink permissions, authentication rejection and callback cleanup", async () => {
  expect(bluetoothProfiles().some(profile => profile.family === "garmin-descent" && profile.service === service)).toBe(true);
  const denied = simulated({ status: 2 });
  await expect(downloadDevice(denied.device, "garmin-descent", null, null)).rejects.toThrow("rejected");
  expect(denied.requests).toHaveLength(0); expect(denied.notify.listeners).toBe(0); expect(denied.device.gatt.connected).toBe(false);
  const fake = simulated({ reliable: true });
  await expect(downloadDevice(fake.device, "garmin-descent", null, () => { throw new Error("consumer failed"); })).rejects.toThrow("consumer failed");
  expect(fake.management).toEqual([0,2]); expect(fake.notify.listeners).toBe(0); expect(fake.device.gatt.connected).toBe(false);
});

test("Garmin apnea download keeps one raw activity and exposes both recordings", async () => {
  const fake = simulated({ reliable: true, apnea: true });
  const result = await downloadDevice(fake.device, "garmin-descent", null, null);
  expect(result.dives).toHaveLength(1);
  expect(result.dives[0].recordings).toHaveLength(2);
  expect(result.dives[0].recordings.map(dive => dive.number)).toEqual([41,42]);
  expect(JSON.parse(exportDeviceDiveJson([result.dives[0].data], result)).dives).toHaveLength(2);
  expect(fake.management).toEqual([0,2]); expect(fake.notify.listeners).toBe(0);
});
