import { expect, test } from "bun:test";
import init, * as bindings from "../www/pkg/divecomputer_wasm.js";

await init({ module_or_path: await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm", import.meta.url)).arrayBuffer() });

// Synthetic i770R L-HR record, not a hardware capture. See the Pelagic spec.
function record() {
  const bytes = new Uint8Array(128);
  const view = new DataView(bytes.buffer);
  bytes[0] = 0x25;
  bytes[1] = 0x89;
  bytes[8] = 11;
  bytes[9] = 29;
  bytes[10] = 6;
  bytes[0x18] = 0x80;
  [21, 32, 50, 100].forEach((oxygen, i) => { bytes[0x30 + i * 2] = oxygen; });
  view.setUint16(74, 3000, true);
  bytes[79] = 77;
  for (let i = 0; i < 2; i++) {
    const offset = 80 + i * 16;
    bytes[offset] = 1;
    view.setUint16(offset + 2, (i + 1) * 160, true);
    view.setUint16(offset + 4, 2900 - i * 100, true);
    view.setUint16(offset + 6, 20, true);
    view.setUint16(offset + 8, 40, true);
    bytes[offset + 11] = 68;
  }
  view.setUint16(112, 12, true);
  view.setUint16(116, 320, true);
  bytes[118] = 60;
  return bytes;
}
const metadata = { family: "pelagic-atom2", modelCode: 0x4651, referenceYear: 2026, serial: "123456" };

test("new WebAssembly bindings expose executable family routes", () => {
  expect(typeof bindings.parseDeviceDive).toBe("function");
  expect(typeof bindings.downloadDevice).toBe("function");
  expect(bindings.bluetoothProfiles().map((profile) => profile.family)).toEqual([
    "mclean-extreme", "tusa-dc-solar-link", "hw-ostc3", "hw-ostc3", "shearwater", "pelagic-atom2", "pelagic-atom2", "suunto-eonsteel", "halcyon-symbios", "divesystem-idive", "uwatec-smart", "mares-genius", "garmin-descent", "garmin-descent", "garmin-descent", "garmin-descent", "pelagic-i330r", "seac-screen", "divesoft-freedom", "cressi-goa", "mares-iconhd", "deepblu-cosmiq", "deepsix-excursion", "oceans-s1",
  ]);
});

test("i770R parsing preserves explicit serial and saved decade context", () => {
  const parsed = bindings.parseDeviceDive(record(), metadata);
  expect(parsed.start).toBe("2026-11-29T21:25:00");
  expect(parsed.device.serial).toBe(metadata.serial);
  expect(parsed.samples.length).toBe(2);
  expect(bindings.parseDeviceDive(record(), { ...metadata, referenceYear: 2036 }).start)
    .toBe("2036-11-29T21:25:00");
  for (const key of ["modelCode", "referenceYear"]) {
    const missing = { ...metadata };
    delete missing[key];
    expect(() => bindings.parseDeviceDive(record(), missing)).toThrow();
  }
  expect(() => bindings.parseDeviceDive(record(), { ...metadata, family: "unknown" })).toThrow();
});

test("i770R exports use saved identity and date in both open formats", () => {
  const first = JSON.parse(bindings.exportDeviceDiveJson([record()], metadata));
  expect(first.dives[0].started_at).toBe("2026-11-29T21:25:00");
  const second = JSON.parse(bindings.exportDeviceDiveJson([record()], { ...metadata, serial: "654321" }));
  expect(first.dives[0].uuid).not.toBe(second.dives[0].uuid);
  const xml = bindings.exportDeviceUddf([record()], metadata);
  expect(xml).toContain("2026-11-29T21:25:00");
  const roundTrip = JSON.parse(bindings.convertUddfToDiveJson(xml).text);
  expect(roundTrip.dives[0].started_at).toBe("2026-11-29T21:25:00");
  expect(() => bindings.exportDeviceDiveJson([record()], { ...metadata, serial: undefined })).toThrow();
});

// Published minimal FIT record vector plus a sport definition to identify a dive.
function garminRecord() {
  const records = [0x40,0,0,12,0,1,0,1,0,0,53,
    0x41,0,0,20,0,3,253,4,0x86,92,4,0x86,13,1,1,
    1,0x20,0xa5,0xbd,0x40,0x39,0x30,0,0,18];
  const crc = (bytes) => { let value = 0; for (const byte of bytes) { value ^= byte; for (let bit = 0; bit < 8; bit++) value = (value >>> 1) ^ ((value & 1) ? 0xa001 : 0); } return [value & 255, value >>> 8]; };
  const bytes = [12,0x20,0x54,8,records.length,0,0,0,46,70,73,84,...records];
  return Uint8Array.from([...bytes,...crc(bytes)]);
}
test("Garmin FIT files parse and export through actual generic Wasm bindings", () => {
  const raw = garminRecord();
  const metadata = { family: "garmin-descent", serial: "123456" };
  const parsed = bindings.parseDeviceDive(raw, metadata);
  expect(parsed.start).toBe("2024-06-01T10:00:00");
  expect(parsed.utc_offset).toBe(0);
  expect(parsed.samples.length).toBe(1);
  expect(parsed.samples[0].depth).toBeCloseTo(12.345);
  const exported = JSON.parse(bindings.exportDeviceDiveJson([raw], metadata));
  expect(exported.dives.length).toBe(1);
  expect(bindings.exportDeviceUddf([raw], metadata)).toContain("2024-06-01T10:00:00");
});

test("real Wasm reuses a connected GATT server when opening the protocol link", async () => {
  let connectCalls = 0;
  let serviceCalls = 0;
  const device = {
    name: "FQ001124",
    gatt: {
      connected: true,
      disconnect() { this.connected = false; },
      async connect() { connectCalls++; throw new Error("redundant connect"); },
      async getPrimaryService() { serviceCalls++; throw new Error("service lookup reached"); },
    },
  };
  await expect(bindings.downloadDevice(device, "pelagic-atom2", null, null)).rejects.toThrow("service lookup reached");
  expect(connectCalls).toBe(0);
  expect(serviceCalls).toBe(1);
  expect(device.gatt.connected).toBe(false);
});

// BB payload values are from a user-supplied i770R backup. The header, date,
// identity and ordinary samples stay synthetic; the private backup is not a fixture.
test("i770R binary surface seconds include non-BCD values and correct valid-looking values", () => {
  for (const [minutes, seconds] of [[0, 0x1b], [1, 0x1c], [0, 0x11], [4, 0x2c]]) {
    const base = record();
    const bytes = new Uint8Array(base.length + 16);
    bytes.set(base.slice(0, 80));
    bytes.set([0xbb, minutes, seconds], 80);
    bytes.set(base.slice(80), 96);
    const parsed = bindings.parseDeviceDive(bytes, metadata);
    const surfaceSamples = Math.floor((minutes * 60 + seconds) / 2);
    expect(parsed.samples.length).toBe(surfaceSamples + 2);
    expect(parsed.samples[surfaceSamples].time).toBe((surfaceSamples + 1) * 2000);
    expect(parsed.samples.slice(0, surfaceSamples).every(sample => sample.depth === 0)).toBe(true);
  }
});
