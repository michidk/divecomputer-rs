import { expect, test } from "bun:test";
import init, { parseDeviceDive, parseDeviceDives, exportDeviceDiveJson, exportDeviceUddf, convertUddfToDiveJson } from "../www/pkg/divecomputer_wasm.js";
import { readSavedDives } from "../www/files.js";
import { apneaFit } from "./support/garmin.js";
await init({ module_or_path: await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm", import.meta.url)).arrayBuffer() });
const metadata = { family: "garmin-descent", serial: "123456" };

test("Garmin indexed apnea export and raw-backup import preserve individual recordings", () => {
  const raw = apneaFit(), dives = parseDeviceDives(raw, metadata);
  expect(dives).toHaveLength(2);
  expect(dives.map(dive => dive.start)).toEqual(["2024-06-01T11:00:10", "2024-06-01T11:00:30"]);
  expect(dives.map(dive => dive.max_depth)).toEqual([12,17]);
  expect(dives.map(dive => dive.duration)).toEqual([10000,10000]);
  expect(dives.map(dive => dive.samples.map(sample => sample.time))).toEqual([[0,5000,10000],[0,5000,10000]]);
  expect(parseDeviceDive(raw, metadata).samples).toHaveLength(9);
  const json = JSON.parse(exportDeviceDiveJson([raw], metadata));
  expect(json.dives).toHaveLength(2); expect(json.dives[0].uuid).not.toBe(json.dives[1].uuid);
  const roundTrip = JSON.parse(convertUddfToDiveJson(exportDeviceUddf([raw], metadata)).text);
  expect(roundTrip.dives).toHaveLength(2);
  const saved = JSON.stringify({ ...metadata, dives: [{ fingerprint: "20a5bd40", data: Buffer.from(raw).toString("hex") }] });
  const restored = readSavedDives(saved, parseDeviceDives);
  expect(restored.dives).toHaveLength(1); expect(restored.dives[0].recordings).toEqual(dives);
  expect(restored.dives[0].data).toEqual(raw);
});

test("multi-recording parsing preserves metadata identity validation", () => {
  expect(() => parseDeviceDives(apneaFit(), { ...metadata, serial: "" })).toThrow("serial");
  expect(() => parseDeviceDives(apneaFit(), { ...metadata, parserContext: { family: "suunto-d9", helo2ExtraBlock: false, extendedGasEvent: false } })).toThrow();
});
