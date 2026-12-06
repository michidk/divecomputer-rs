// Synthetic Deep Six sessions exercise the compiled Wasm driver, not physical hardware.
import { afterAll, beforeAll, expect, test } from "bun:test";
import init, { downloadDevice, parseDeviceDive, exportDeviceDiveJson } from "../www/pkg/divecomputer_wasm.js";
import { readSavedDives } from "../www/files.js";
import { backup } from "./support/serial.js";
import { Characteristic } from "./support/gatt.js";
await init({ module_or_path: await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm", import.meta.url)).arrayBuffer() });
const original = Object.getOwnPropertyDescriptor(globalThis, "BluetoothRemoteGATTCharacteristic");
beforeAll(() => Object.defineProperty(globalThis, "BluetoothRemoteGATTCharacteristic", { configurable: true, value: Characteristic }));
afterAll(() => { if (original) Object.defineProperty(globalThis, "BluetoothRemoteGATTCharacteristic", original); else delete globalThis.BluetoothRemoteGATTCharacteristic; });
const serviceUuid = "f000ffe0-ab12-45ec-84c8-46483f4626e9";
const characteristicUuid = "f000ffe1-ab12-45ec-84c8-46483f4626e9";
function frame(group, command, direction, payload = []) {
  const bytes = [group, command, direction, payload.length, ...payload];
  bytes.push(255 ^ (bytes.reduce((a, b) => a + b, 0) & 255));
  return bytes;
}
function record(modern, second) {
  const header = new Uint8Array(modern ? 129 : 156), view = new DataView(header.buffer);
  header.set([24, 6, 12, 14, 30, second], 12);
  const profile = modern ? [1, 0, 2, 1, 0, 0xd0, 7, 0, 200, 0] : [2, 0, 0xd0, 7, 200, 0];
  view.setUint32(8, profile.length, true);
  if (modern) {
    header[2] = 129; header[3] = 1; header[5] = 10;
    view.setUint32(0x13, 10, true); view.setUint16(0x1d, 2000, true);
    view.setUint16(0x1f, 200, true); view.setUint16(0x21, 2000, true);
    header.set(new TextEncoder().encode("D01-6A"), 0x23);
    view.setUint16(0x2d, 1000, true); header[127] = 30; header[128] = 85;
  } else {
    header[0x12] = 12; view.setUint32(0x14, 10, true); view.setUint32(0x18, 10, true);
    view.setUint16(0x1c, 2000, true); view.setUint16(0x20, 200, true);
    header.set(new TextEncoder().encode("D01-5B"), 0x30); view.setUint32(0x38, 1000, true);
  }
  return Uint8Array.from([...header, ...profile]);
}
function simulated({ modern = false, badChecksum = false, badHeader = false, badSerial = false, failAfterFirst = false, failSubscribe = false } = {}) {
  const characteristic = new Characteristic(), commands = [], requested = [], raws = [record(modern, 1), record(modern, 2)];
  characteristic.properties = { read: true, write: true, writeWithoutResponse: true, notify: true };
  characteristic.failSubscribe = failSubscribe;
  const software = Array.from(new TextEncoder().encode(modern ? "D01-6A" : "D01-5B"));
  const serial = Array.from(new TextEncoder().encode(badSerial ? "ABC12345678X" : "ABC001234567"));
  function respond(bytes) { for (let offset = 0; offset < bytes.length; offset += 17) characteristic.push(bytes.slice(offset, offset + 17)); }
  characteristic.exchange = bytes => {
    const [group, command, direction] = bytes, payload = Array.from(bytes.slice(4, -1));
    expect(Array.from(bytes)).toEqual(frame(group, command, direction, payload)); commands.push([group, command]);
    let reply;
    if (group === 0xb0 && command === 0x28) reply = [];
    else if (group === 0xa0 && command === 1) {
      // Coalesced frame boundaries can also fall inside fragmented notifications.
      respond([...frame(0xa1, 1, 1, [1, 2, 3, 4, 5, 6]), ...frame(0xa1, 2, 1, software), ...frame(0xa1, 3, 1, serial)]);
      return;
    } else if (group === 0xa0 && [2, 3].includes(command)) return;
    else if ((group === 0xa0 && command === 4) || (group === 0xc0 && command === 5)) reply = [2, 0];
    else if (group === 0xc0 && command === 6) reply = [9, 0, 0, 0];
    else if (group === 0xc0 && command === 8) { expect(payload).toEqual([9, 0, 0, 0]); reply = [3, 0, 0, 0]; }
    else if (group === 0xc0 && command === 2) {
      const number = payload[0] + 256 * payload[1]; requested.push(number);
      if (failAfterFirst && requested.length === 2) throw new Error("radio unplugged");
      const raw = raws[number === (modern ? 9 : 2) ? 1 : 0];
      reply = Array.from(raw.slice(0, modern ? 129 : 156)); if (badHeader) reply = reply.slice(0, 20);
    } else if (group === 0xc0 && command === 3) {
      const number = payload[0] + 256 * payload[1]; expect(payload.slice(2)).toEqual([0, 0, 0, 0]);
      reply = [...raws[number === (modern ? 9 : 2) ? 1 : 0].slice(modern ? 129 : 156), 0xff, 0xff];
    } else throw new Error(`Unexpected command ${group}/${command}`);
    const response = frame(group + 1, command, direction, reply);
    if (badChecksum && command === 0x28) response[response.length - 1] ^= 1;
    respond(response);
  };
  const gatt = { connected: true, disconnect() { this.connected = false; }, async getPrimaryService(uuid) {
    expect(uuid).toBe(serviceUuid);
    return { async getCharacteristic(uuid) { expect(uuid).toBe(characteristicUuid); return characteristic; } };
  } };
  return { device: { name: "CENTAURI", gatt }, characteristic, commands, requested, raws };
}
function cleaned(fake) { expect(fake.characteristic.listeners).toBe(0); expect(fake.device.gatt.connected).toBe(false); }
test("Deep Six legacy and modern BLE downloads retain identity, valid parsed raws and backups", async () => {
  for (const modern of [false, true]) {
    const fake = simulated({ modern }), result = await downloadDevice(fake.device, "deepsix-excursion", null, null);
    expect(result).toMatchObject({ family: "deepsix-excursion", serial: "001234567", firmware: modern ? "D01-6A" : "D01-5B", modelCode: null });
    expect(fake.requested).toEqual(modern ? [9, 3] : [2, 1]); expect(result.dives).toHaveLength(2);
    const raw = result.dives[0]; expect(raw.data).toEqual(fake.raws[1]); expect(raw.metadata.serial).toBe("001234567");
    expect(raw.parseError).toBeUndefined(); expect(raw.dive.samples[0].temperature).toBe(20);
    expect(readSavedDives(backup(result), parseDeviceDive).dives[0].dive).toEqual(raw.dive);
    expect(JSON.parse(exportDeviceDiveJson(result.dives.map(raw => raw.data), result)).dives).toHaveLength(2); cleaned(fake);
  }
}, 10000);
test("Deep Six fingerprints and callback stops avoid older header requests", async () => {
  for (const modern of [false, true]) {
    const fake = simulated({ modern }), result = await downloadDevice(fake.device, "deepsix-excursion", fake.raws[1].slice(12, 18), null);
    expect(result.dives).toHaveLength(0); expect(fake.requested).toEqual([modern ? 9 : 2]); cleaned(fake);
    const stopped = simulated({ modern }), received = [];
    await expect(downloadDevice(stopped.device, "deepsix-excursion", null, raw => { received.push(raw); throw new Error("stop download"); })).rejects.toThrow("stop download");
    expect(received).toHaveLength(1); expect(stopped.requested).toEqual([modern ? 9 : 2]); cleaned(stopped);
  }
}, 10000);
test("Deep Six rejects checksum, malformed identity/header and subscription failures with cleanup", async () => {
  for (const options of [{ badChecksum: true }, { badHeader: true }, { badSerial: true }, { failSubscribe: true }]) {
    const fake = simulated(options);
    await expect(downloadDevice(fake.device, "deepsix-excursion", null, null)).rejects.toThrow(); cleaned(fake);
  }
}, 10000);
test("Deep Six keeps delivered raw backups when later transport or callback work fails", async () => {
  for (const failAfterFirst of [true, false]) {
    const fake = simulated({ failAfterFirst }), received = [];
    await expect(downloadDevice(fake.device, "deepsix-excursion", null, raw => {
      received.push(raw); if (!failAfterFirst) throw new Error("consumer failed");
    })).rejects.toThrow(failAfterFirst ? "radio unplugged" : "consumer failed");
    expect(received).toHaveLength(1); expect(received[0].data).toEqual(fake.raws[1]);
    expect(readSavedDives(backup({ family: "deepsix-excursion", serial: "001234567", dives: received }), parseDeviceDive).dives[0].dive).toEqual(received[0].dive); cleaned(fake);
  }
}, 10000);
