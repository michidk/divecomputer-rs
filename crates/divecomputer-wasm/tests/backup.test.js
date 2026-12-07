import { expect, test } from "bun:test";
import { readSavedDives } from "../www/files.js";

const backup = (metadata, fingerprint) => JSON.stringify({
  ...metadata, dives: [{ data: "01020304", fingerprint }],
});

test("legacy backups retain Shearwater parsing metadata", () => {
  const seen = [];
  const result = readSavedDives(backup({}, "00000001"), (...args) => {
    seen.push(args);
    return { start: "2026-11-29T12:00:00" };
  });
  expect(result.family).toBe("shearwater");
  expect(seen[0][1].family).toBe("shearwater");
  expect(seen[0][1].referenceYear).toBeUndefined();
});

test("Pelagic backup preserves model and full logbook fingerprint", () => {
  const result = readSavedDives(backup({ family: "pelagic-atom2", modelCode: 0x4651, referenceYear: 2026, serial: "001124" }, "ab".repeat(16)), (data, metadata) => ({ ...metadata, dives: undefined, length: data.length }));
  expect(result.dives[0].fingerprint.length).toBe(16);
  expect(result.dives[0].dive.modelCode).toBe(0x4651);
  expect(result.dives[0].dive.referenceYear).toBe(2026);
  expect(result.dives[0].dive.serial).toBe("001124");
  expect(() => readSavedDives(backup({ family: "pelagic-atom2", modelCode: 0x4651 }, "ab".repeat(16)), () => ({}))).toThrow("referenceYear");
  expect(() => readSavedDives(backup({ family: "pelagic-atom2" }, "ab".repeat(16)), () => ({}))).toThrow("modelCode");
});

test("unknown protocols cannot silently parse as Shearwater", () => {
  for (const family of ["unknown", "__proto__", "constructor", null, 123]) {
    expect(() => readSavedDives(backup({ family }, "00000001"), () => ({}))).toThrow("Unknown");
  }
});

test("Suunto records retain raw data when their parser fails", () => {
  const result = readSavedDives(backup({ family: "suunto-eonsteel" }, "00000001"), () => { throw new Error("truncated SBEM"); });
  expect(result.dives[0].parseError).toBe("truncated SBEM");
  expect(Array.from(result.dives[0].data)).toEqual([1, 2, 3, 4]);
});


test("COSMIQ and Deep Six backups keep their six-byte date fingerprints", () => {
  for (const family of ["deepblu-cosmiq", "deepsix-excursion"]) {
    const result = readSavedDives(backup({ family }, "e9071d0b0c08"), (_data, metadata) => ({ family: metadata.family }));
    expect(result.dives[0].fingerprint.length).toBe(6);
    expect(result.dives[0].dive.family).toBe(family);
    expect(() => readSavedDives(backup({ family }, "00000001"), () => ({}))).toThrow("fingerprint");
  }
});

test("Garmin and Halcyon backups preserve family context and fingerprint widths", () => {
  for (const family of ["garmin-descent", "halcyon-symbios"]) {
    const result = readSavedDives(backup({family, serial:null}, "00000001"), (_data, metadata) => ({family:metadata.family}));
    expect(result.dives[0].dive.family).toBe(family);
    expect(() => readSavedDives(backup({family}, "0102"), () => ({}))).toThrow("fingerprint");
  }
});

test("Ratio and Uwatec backups retain firmware and clock policies", () => {
  for (const parserContext of [
    { family: "divesystem-idive", firmware: 40000000 },
    { family: "uwatec-smart", deviceTicks: 200, hostUnixMillis: 1700000000000 },
  ]) {
    const metadata = { family: parserContext.family, modelCode: 0x60, serial: "12345", parserContext };
    const restored = readSavedDives(backup(metadata, "00000001"), (_bytes, context) => ({ parserContext: context.parserContext }));
    expect(restored.dives[0].dive.parserContext).toEqual(parserContext);
    expect(() => readSavedDives(backup(metadata, "0001"), () => ({}))).toThrow("fingerprint");
  }
});

test("Oceans backups retain eight-byte timestamp fingerprints without inventing a serial", () => {
  const restored = readSavedDives(backup({family: "oceans-s1", serial: null}, "000000006553f100"), (_bytes, metadata) => ({serial: metadata.serial}));
  expect(restored.dives[0].fingerprint.length).toBe(8);
  expect(restored.dives[0].dive.serial).toBeNull();
  expect(() => readSavedDives(backup({family: "oceans-s1"}, "00000001"), () => ({}))).toThrow("fingerprint");
});
