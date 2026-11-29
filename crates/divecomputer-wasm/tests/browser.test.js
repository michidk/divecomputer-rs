import { afterAll, expect, spyOn, test } from "bun:test";
import { Window } from "happy-dom";
import init, { convertDiveJsonToUddf, convertUddfToDiveJson, parseShearwaterDive } from "../www/pkg/divecomputer_wasm.js";
import { checkFile, MAX_FILE_BYTES, outputName, readSavedDives, sourceFormat } from "../www/files.js";

await init({ module_or_path: await Bun.file(new URL("../www/pkg/divecomputer_wasm_bg.wasm", import.meta.url)).arrayBuffer() });

const uddf = `<uddf version="3.2.3"><profiledata><repetitiongroup><dive id="one">
<informationbeforedive><datetime>2026-04-19T08:12:00+02:00</datetime><surfacepressure>500000</surfacepressure></informationbeforedive>
<informationafterdive><greatestdepth>18.4</greatestdepth></informationafterdive>
</dive></repetitiongroup></profiledata></uddf>`;
const empty = '{"format":"divejson","version":"1.0","exported_at":"2026-04-19T10:00:00Z"}';

test("real WebAssembly converts a dive in both directions and reports decisions", () => {
  const json = convertUddfToDiveJson(uddf);
  expect(json.dive_count).toBe(1);
  expect(JSON.parse(json.text).dives[0].max_depth).toBe(18.4);
  expect(json.notes.some((note) => note.code === "surface_pressure_out_of_range")).toBe(true);
  expect(json.notes.every((note) => typeof note.kind === "string" && typeof note.message === "string")).toBe(true);
  const xml = convertDiveJsonToUddf(json.text);
  expect(xml.dive_count).toBe(1);
  expect(xml.text).toContain("<greatestdepth>18.4</greatestdepth>");
  expect(JSON.parse(convertUddfToDiveJson(xml.text).text).dives[0].max_depth).toBe(18.4);
});

test("invalid documents cannot produce a download", () => {
  expect(() => convertDiveJsonToUddf('{"format":"divejson","format":"divejson"}')).toThrow();
  expect(() => convertDiveJsonToUddf('{"format":"other"}')).toThrow();
  expect(() => convertUddfToDiveJson('<other/>')).toThrow();
  expect(() => convertUddfToDiveJson('<uddf>')).toThrow();
  expect(() => convertUddfToDiveJson('<!DOCTYPE uddf><uddf/>')).toThrow();
  expect(convertDiveJsonToUddf(empty).dive_count).toBe(0);
});

test("file detection handles a BOM and rejects unsupported input and oversize files", () => {
  expect(sourceFormat(`\ufeff \n${uddf}`)).toBe("uddf");
  expect(sourceFormat(empty)).toBe("divejson");
  expect(() => sourceFormat("csv,data")).toThrow();
  expect(() => checkFile({ size: 0 })).toThrow();
  expect(() => checkFile({ size: MAX_FILE_BYTES + 1 })).toThrow();
  expect(outputName("holiday.dives.json", "uddf")).toBe("holiday.dives.uddf");
});

test("raw imports validate hex and reparse bytes rather than trusting stored summaries", () => {
  const saved = JSON.stringify({ dives: [{ fingerprint: "00000001", data: "0102", dive: { max_depth: 999 } }] });
  const imported = readSavedDives(saved, parseShearwaterDive);
  expect(imported.dives[0].data).toEqual(new Uint8Array([1, 2]));
  expect(imported.dives[0].dive).toBeUndefined();
  expect(imported.dives[0].parseError).toBeString();
  expect(() => readSavedDives(saved.replace('"0102"', '"xyz"'), parseShearwaterDive)).toThrow();
  expect(() => readSavedDives(saved.replace('"00000001"', '"00"'), parseShearwaterDive)).toThrow();
  expect(() => readSavedDives(empty, parseShearwaterDive)).toThrow();
  expect(() => readSavedDives("null", parseShearwaterDive)).toThrow();
});

const window = new Window({ settings: { disableJavaScriptFileLoading: true, disableCSSFileLoading: true, disableComputedStyleRendering: true } });
afterAll(() => window.happyDOM.abort());
async function select(input, text, name) {
  Object.defineProperty(input, "files", { configurable: true, value: [{ name, size: text.length, text: async () => text }] });
  input.dispatchEvent(new window.Event("change"));
  await new Promise((resolve) => setTimeout(resolve, 0));
}

test("converter UI switches output formats and removes stale downloads after failure", async () => {
  window.document.body.innerHTML = await Bun.file(new URL("../www/convert.html", import.meta.url)).text();
  globalThis.document = window.document;
  await import("../www/converter.js");
  const input = document.getElementById("source");
  expect(input.disabled).toBe(false);
  await select(input, uddf, "holiday.uddf");
  expect(document.getElementById("save").textContent).toBe("Download DiveJSON");
  expect(document.getElementById("result").hidden).toBe(false);
  expect(document.getElementById("notes").children.length).toBeGreaterThan(0);
  await select(input, empty, "empty.json");
  expect(document.getElementById("save").textContent).toBe("Download UDDF");
  let blob;
  let filename;
  const createUrl = spyOn(URL, "createObjectURL").mockImplementation((value) => {
    blob = value;
    return "blob:test";
  });
  const click = spyOn(window.HTMLAnchorElement.prototype, "click").mockImplementation(function () {
    filename = this.download;
  });
  try {
    document.getElementById("save").click();
    expect(filename).toBe("empty.uddf");
    expect(await blob.text()).toContain("<uddf");
    await select(input, '{"not":"divejson"}', "bad.json");
    document.getElementById("save").click();
    expect(createUrl).toHaveBeenCalledTimes(1);
  } finally {
    createUrl.mockRestore();
    click.mockRestore();
  }
  expect(document.getElementById("status").textContent).toContain("Conversion failed");
  expect(document.getElementById("result").hidden).toBe(true);
});

test("downloader supports raw import when Web Bluetooth is unavailable", async () => {
  window.document.body.innerHTML = await Bun.file(new URL("../www/index.html", import.meta.url)).text();
  globalThis.document = window.document;
  Object.defineProperty(globalThis, "navigator", { configurable: true, value: {} });
  await import("../www/downloader.js");
  const input = document.getElementById("import");
  expect(input.disabled).toBe(false);
  expect(document.getElementById("download").disabled).toBe(true);
  await select(input, JSON.stringify({ dives: [{ fingerprint: "00000001", data: "0102" }] }), "raw.json");
  expect(document.getElementById("dives").hidden).toBe(false);
  expect(document.querySelectorAll("tbody tr").length).toBe(1);
  expect(document.getElementById("save").hidden).toBe(false);
  expect(document.getElementById("save-uddf").hidden).toBe(true);
  await select(input, "{}", "bad.json");
  expect(document.getElementById("status").textContent).toContain("Import failed");
  expect(document.getElementById("save").hidden).toBe(true);
});

async function loadDownloader(bluetooth, scenario) {
  window.document.body.innerHTML = await Bun.file(new URL("../www/index.html", import.meta.url)).text();
  globalThis.document = window.document;
  Object.defineProperty(globalThis, "navigator", { configurable: true, value: { bluetooth } });
  await import(`../www/downloader.js?scenario=${scenario}`);
}

test("missing adapter shows an alert beside the disabled connect button and raw imports keep it disabled", async () => {
  const bluetooth = new window.EventTarget();
  bluetooth.getAvailability = async () => false;
  await loadDownloader(bluetooth, "missing-adapter");
  const button = document.getElementById("download");
  const alert = document.getElementById("connection-error");
  expect(button.disabled).toBe(true);
  expect(alert.hidden).toBe(false);
  expect(alert.getAttribute("role")).toBe("alert");
  expect(alert.textContent).toContain("Bluetooth adapter unavailable");
  expect(button.previousElementSibling === alert).toBe(true);
  await select(document.getElementById("import"), JSON.stringify({ dives: [{ fingerprint: "00000001", data: "0102" }] }), "raw.json");
  expect(button.disabled).toBe(true);
  expect(alert.hidden).toBe(false);
  const recovered = new window.Event("availabilitychanged");
  recovered.value = true;
  bluetooth.dispatchEvent(recovered);
  expect(button.disabled).toBe(false);
  expect(alert.hidden).toBe(true);
});

test("adapter failure in the picker disables connect until availability recovers", async () => {
  const bluetooth = new window.EventTarget();
  bluetooth.getAvailability = async () => true;
  bluetooth.requestDevice = async () => { throw new DOMException("Bluetooth adapter not available.", "NotFoundError"); };
  await loadDownloader(bluetooth, "picker-adapter-error");
  const button = document.getElementById("download");
  button.click();
  expect(button.disabled).toBe(true);
  await new Promise((resolve) => setTimeout(resolve, 0));
  expect(button.disabled).toBe(true);
  expect(document.getElementById("connection-error").hidden).toBe(false);
  expect(document.getElementById("import").disabled).toBe(false);
});

test("dismissing the picker leaves connect available for another attempt", async () => {
  const bluetooth = new window.EventTarget();
  bluetooth.getAvailability = async () => true;
  let requests = 0;
  bluetooth.requestDevice = async () => {
    requests += 1;
    throw new DOMException("User cancelled the requestDevice() chooser.", "NotFoundError");
  };
  await loadDownloader(bluetooth, "picker-cancelled");
  const button = document.getElementById("download");
  button.click();
  await new Promise((resolve) => setTimeout(resolve, 0));
  expect(button.disabled).toBe(false);
  expect(document.getElementById("connection-error").hidden).toBe(true);
  expect(document.getElementById("status").classList.contains("error")).toBe(false);
  expect(document.getElementById("status").textContent).toContain("If you just allowed Bluetooth access");
  expect(document.getElementById("import").disabled).toBe(false);
  button.click();
  await new Promise((resolve) => setTimeout(resolve, 0));
  expect(requests).toBe(2);
  expect(button.disabled).toBe(false);
});


test("known-device discovery includes i770R and unsupported protocols stop before a download starts", async () => {
  let options;
  let service;
  let disconnected = false;
  const device = {
    name: "Aqualung",
    gatt: {
      connect: async () => ({ getPrimaryService: async (uuid) => {
        service = uuid;
        throw new DOMException("No matching service", "NotFoundError");
      } }),
      disconnect: () => { disconnected = true; },
    },
  };
  const bluetooth = new window.EventTarget();
  bluetooth.getAvailability = async () => true;
  bluetooth.requestDevice = async (requested) => { options = requested; return device; };
  await loadDownloader(bluetooth, "unsupported-protocol");
  const button = document.getElementById("download");
  button.click();
  await new Promise((resolve) => setTimeout(resolve, 0));
  expect(options.acceptAllDevices).toBeUndefined();
  expect(options.filters).toContainEqual({ namePrefix: "FQ" });
  expect(options.filters).toContainEqual({ services: ["cb3c4555-d670-4670-bc20-b61dbc851e9a"] });
  expect(options.filters).toContainEqual({ services: [service] });
  for (const unrelated of ["Nanoleaf A19 791", "KICKR CORE 2151", ""]) {
    expect(options.filters.some((filter) => filter.namePrefix && unrelated.startsWith(filter.namePrefix))).toBe(false);
  }
  expect(options.optionalServices).toContain(service);
  expect(document.getElementById("status").textContent).toContain("download protocol is not implemented yet");
  expect(document.getElementById("save").hidden).toBe(true);
  expect(button.disabled).toBe(false);
  expect(disconnected).toBe(true);
});


test("show all devices bypasses known-device filters for the next picker request", async () => {
  const requests = [];
  const bluetooth = new window.EventTarget();
  bluetooth.getAvailability = async () => true;
  bluetooth.requestDevice = async (options) => {
    requests.push(options);
    throw new DOMException("User cancelled the requestDevice() chooser.", "NotFoundError");
  };
  await loadDownloader(bluetooth, "all-devices-override");
  const button = document.getElementById("download");
  const checkbox = document.getElementById("show-all-devices");
  expect(checkbox.checked).toBe(false);
  button.click();
  await new Promise((resolve) => setTimeout(resolve, 0));
  checkbox.checked = true;
  button.click();
  await new Promise((resolve) => setTimeout(resolve, 0));
  expect(requests[0].filters.length).toBeGreaterThan(0);
  expect(requests[1].filters).toBeUndefined();
  expect(requests[1].acceptAllDevices).toBe(true);
  expect(requests[1].optionalServices).toEqual(requests[0].optionalServices);
});

test("a disconnected retry preserves the previous raw backup and its save button", async () => {
  const bluetooth = new window.EventTarget();
  bluetooth.getAvailability = async () => true;
  bluetooth.requestDevice = async () => ({
    name: "FQ001124",
    gatt: {
      connected: false,
      connect: async () => { throw new DOMException("GATT Server is disconnected. Cannot perform GATT operations.", "NetworkError"); },
      disconnect() {},
    },
  });
  await loadDownloader(bluetooth, "disconnected-retry");
  await select(document.getElementById("import"), JSON.stringify({ dives: [{ fingerprint: "00000001", data: "0102" }] }), "raw.json");
  document.getElementById("download").click();
  for (let i = 0; i < 150 && document.getElementById("download").disabled; i++) {
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  expect(document.getElementById("save").hidden).toBe(false);
  expect(document.querySelectorAll("tbody tr").length).toBe(1);
  expect(document.getElementById("status").textContent).toContain("Previous 1 dives are still available");
  expect(document.getElementById("status").textContent).toContain("Bluetooth upload mode");
  expect(document.getElementById("download").disabled).toBe(false);
});
