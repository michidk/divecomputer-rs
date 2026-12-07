// Real Wasm over synthetic S1 traffic, not a device capture.
import { afterAll, beforeAll, expect, test } from "bun:test";
import init, { downloadDevice, parseDeviceDive, exportDeviceDiveJson, exportDeviceUddf } from "../www/pkg/divecomputer_wasm.js";
import { readSavedDives } from "../www/files.js";
import { backup } from "./support/serial.js";
import { Characteristic } from "./support/gatt.js";
await init({ module_or_path: await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm", import.meta.url)).arrayBuffer() });
const original = Object.getOwnPropertyDescriptor(globalThis, "BluetoothRemoteGATTCharacteristic");
beforeAll(() => Object.defineProperty(globalThis, "BluetoothRemoteGATTCharacteristic", {configurable: true, value: Characteristic}));
afterAll(() => { if (original) Object.defineProperty(globalThis, "BluetoothRemoteGATTCharacteristic", original); else delete globalThis.BluetoothRemoteGATTCharacteristic; });
const encode = text => new TextEncoder().encode(text);
const profile = (number, timestamp) => `divelog v1,10s/sample\ndive ${number},0,32,${timestamp}\n120,24,1\n350,23,0\nenddive 350,20\n`;
function block(text) {
  const payload = new Uint8Array(512).fill(10); payload.set(encode(text));
  let crc = 0;
  for (const byte of payload) { crc ^= byte << 8; for (let bit = 0; bit < 8; bit++) crc = ((crc << 1) ^ ((crc & 0x8000) ? 0x1021 : 0)) & 65535; }
  return Uint8Array.from([1, 1, 254, ...payload, crc >>> 8, crc & 255]);
}
function simulated({corrupt = false, coalesced = false, longReply = false} = {}) {
  const notify = new Characteristic(), write = new Characteristic(), commands = [], controls = [];
  notify.properties = {notify: true}; write.properties = {write: true, writeWithoutResponse: true};
  let request = "", transfer, phase;
  const raws = [encode(profile(12, 1700000000)), encode(profile(11, 1699999000))];
  const push = bytes => { for (let i = 0; i < bytes.length; i += 17) notify.push(bytes.slice(i, i + 17)); };
  write.writeValueWithResponse = async bytes => {
    expect(notify.listeners).toBe(1); expect(bytes.length).toBeLessThanOrEqual(20);
    request += new TextDecoder().decode(bytes);
    if (!request.endsWith("\n")) return;
    const command = request.trim(); request = ""; commands.push(command);
    if (command === "version") { push(encode(longReply ? "version>ok " + "a".repeat(256) + "\n" : "version>ok 1.6 2a4f\r\n")); return; }
    let text;
    if (command === "dllist") text = "divelog v1,10s/sample\ndive 12,0,32,1700000000\nenddive 350,20\ndive 11,0,32,1699999000\nenddive 350,20\nendlog\n";
    else { expect(["dlget 12 13", "dlget 11 12"]).toContain(command); text = new TextDecoder().decode(raws[command.includes("12 13") ? 0 : 1]) + "endlog\n"; }
    transfer = block(text); if (corrupt) transfer[100] ^= 1; phase = "start";
    const line = encode(command.split(" ")[0] + ">xmr\r\n");
    if (coalesced) { push(Uint8Array.from([...line, ...transfer.slice(0, 7)])); transfer = transfer.slice(7); }
    else push(line);
  };
  write.writeValueWithoutResponse = async bytes => {
    expect(bytes.length).toBe(1); controls.push(bytes[0]);
    if (phase === "start") { expect(bytes[0]).toBe(0x43); phase = "block"; push(transfer); }
    else if (phase === "block") { expect(bytes[0]).toBe(6); phase = "end"; notify.push([4]); }
    else { expect(phase).toBe("end"); expect(bytes[0]).toBe(6); phase = null; }
  };
  const device = {name: "S1-1234", gatt: {connected: true, disconnect() {this.connected = false;}, async getPrimaryService(uuid) {
    expect(uuid).toBe("6e400001-b5a3-f393-e0a9-e50e24dcca9e");
    return { async getCharacteristic(id) { if (id === "6e400002-b5a3-f393-e0a9-e50e24dcca9e") return write; expect(id).toBe("6e400003-b5a3-f393-e0a9-e50e24dcca9e"); return notify; } };
  }}};
  return {device, notify, commands, controls, raws};
}
function cleaned(fake) { expect(fake.notify.listeners).toBe(0); expect(fake.device.gatt.connected).toBe(false); }
for (const coalesced of [false, true]) test(`S1 uses both write modes and restores fragmented downloads, coalesced=${coalesced}`, async () => {
  const fake = simulated({coalesced}), result = await downloadDevice(fake.device, "oceans-s1", null, null);
  expect(result).toMatchObject({family: "oceans-s1", serial: null, modelCode: null, firmware: "1.6 2a4f"});
  expect(fake.commands).toEqual(["version", "dllist", "dlget 12 13", "dlget 11 12"]);
  expect(fake.controls).toEqual([0x43,6,6,0x43,6,6,0x43,6,6]);
  expect(result.dives).toHaveLength(2); expect(result.dives[0].data).toEqual(fake.raws[0]);
  expect(result.dives[0].parseError).toBeUndefined(); expect(result.dives[0].dive.samples).toHaveLength(2);
  expect(result.dives[0].fingerprint).toEqual(Uint8Array.from([0,0,0,0,0x65,0x53,0xf1,0]));
  expect(readSavedDives(backup(result), parseDeviceDive).dives[0].dive).toEqual(result.dives[0].dive);
  expect(JSON.parse(exportDeviceDiveJson(result.dives.map(raw => raw.data), result)).dives).toHaveLength(2);
  expect(exportDeviceUddf(result.dives.map(raw => raw.data), result)).toContain("<uddf"); cleaned(fake);
});
test("S1 fingerprint and consumer failure stop before further profile commands", async () => {
  const fake = simulated(), result = await downloadDevice(fake.device, "oceans-s1", Uint8Array.from([0,0,0,0,0x65,0x53,0xf1,0]), null);
  expect(result.dives).toHaveLength(0); expect(fake.commands).toEqual(["version", "dllist"]); cleaned(fake);
  const stopped = simulated(); let saved;
  await expect(downloadDevice(stopped.device, "oceans-s1", null, raw => { saved = raw; throw new Error("consumer failed"); })).rejects.toThrow("consumer failed");
  expect(stopped.commands).toEqual(["version", "dllist", "dlget 12 13"]);
  expect(readSavedDives(backup({...saved.metadata, dives: [saved]}), parseDeviceDive).dives[0].dive.samples).toHaveLength(2); cleaned(stopped);
});
test("S1 CRC and command limits fail with cleanup and no corrupt-block ACK", async () => {
  for (const options of [{corrupt: true}, {longReply: true}]) {
    const fake = simulated(options);
    await expect(downloadDevice(fake.device, "oceans-s1", null, null)).rejects.toThrow(options.corrupt ? "CRC" : "256 bytes");
    expect(fake.controls).toEqual(options.corrupt ? [0x43] : []); cleaned(fake);
  }
});
test("S1 subscription failure removes listener and disconnects", async () => {
  const fake = simulated(); fake.notify.failSubscribe = true;
  await expect(downloadDevice(fake.device, "oceans-s1", null, null)).rejects.toThrow("subscription rejected");
  expect(fake.commands).toEqual([]); cleaned(fake);
});
