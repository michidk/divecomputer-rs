import { afterAll, expect, spyOn, test } from "bun:test";
import { Window } from "happy-dom";
import init, { convertDiveJsonToUddf, convertUddfToDiveJson, parseShearwaterDive } from "../www/pkg/divecomputer_wasm.js";
import * as bindings from "../www/pkg/divecomputer_wasm.js";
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
  const button = document.getElementById("select-device");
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
  const button = document.getElementById("select-device");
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
  const button = document.getElementById("select-device");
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
  const button = document.getElementById("select-device");
  button.click();
  await new Promise((resolve) => setTimeout(resolve, 0));
  document.getElementById("download").click();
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
  const button = document.getElementById("select-device");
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
  document.getElementById("select-device").click();
  await new Promise((resolve) => setTimeout(resolve, 0));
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

test("an interrupted download saves received raw records with their parsing metadata", async () => {
  const metadata = { family: "pelagic-atom2", modelCode: 0x4651, serial: "001124", referenceYear: 2026 };
  const raw = { metadata, fingerprint: new Uint8Array(16).fill(0xab), data: new Uint8Array([0xbb, 0x1b, 0x1c]), parseError: "invalid BCD digit" };
  const download = spyOn(bindings, "downloadDevice").mockImplementation(async (_device, _family, _fingerprint, callback) => {
    callback(raw);
    throw new Error("GATT Server is disconnected");
  });
  const bluetooth = new window.EventTarget();
  bluetooth.getAvailability = async () => true;
  bluetooth.requestDevice = async () => ({ name: "FQ001124", gatt: {
    connected: true,
    async getPrimaryService(uuid) { if (uuid !== "cb3c4555-d670-4670-bc20-b61dbc851e9a") throw new DOMException("missing", "NotFoundError"); return {}; },
    disconnect() {},
  } });
  let blob;
  const createUrl = spyOn(URL, "createObjectURL").mockImplementation((value) => { blob = value; return "blob:test"; });
  const click = spyOn(window.HTMLAnchorElement.prototype, "click").mockImplementation(() => {});
  try {
    await loadDownloader(bluetooth, "partial-download");
  document.getElementById("select-device").click();
  await new Promise((resolve) => setTimeout(resolve, 0));
    document.getElementById("download").click();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(document.getElementById("save").hidden).toBe(false);
    expect(document.getElementById("status").textContent).toContain("1 dives received before interruption");
    expect(document.querySelectorAll("tbody tr").length).toBe(1);
    document.getElementById("save").click();
    const saved = JSON.parse(await blob.text());
    expect(saved).toMatchObject({ ...metadata, incomplete: true });
    expect(saved.dives[0].data).toBe("bb1b1c");
    expect(saved.dives[0].parseError).toBe("invalid BCD digit");
    expect(readSavedDives(JSON.stringify(saved), () => { throw new Error("still malformed"); }).dives[0].data).toEqual(raw.data);
    download.mockImplementation(async (_device, _family, _fingerprint, callback) => {
      callback(raw);
      return { ...metadata, model: "i770R", firmware: "test", dives: [raw], cleanupWarning: "Final device close failed: disconnected" };
    });
    document.getElementById("download").click();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(document.getElementById("status").textContent).toContain("1 dives downloaded");
    expect(document.getElementById("status").textContent).toContain("Final device close failed");
    expect(document.getElementById("save").hidden).toBe(false);
    document.getElementById("save").click();
    expect(JSON.parse(await blob.text()).incomplete).toBe(false);

  } finally { download.mockRestore(); createUrl.mockRestore(); click.mockRestore(); }
});

test("selection and connection are separate, with connection retries reusing the selected device", async () => {
  let selections = 0;
  let connections = 0;
  const bluetooth = new window.EventTarget();
  bluetooth.getAvailability = async () => true;
  bluetooth.requestDevice = async () => { selections++; return { name: "FQ001124", gatt: {
    async connect() { connections++; throw new DOMException("permission rejected", "SecurityError"); },
    disconnect() {},
  } }; };
  await loadDownloader(bluetooth, "separate-selection");
  const select = document.getElementById("select-device");
  const connect = document.getElementById("download");
  expect(select).not.toBeNull();
  expect(select.disabled).toBe(false);
  expect(connect.disabled).toBe(true);
  select.click();
  await new Promise((resolve) => setTimeout(resolve, 0));
  expect(selections).toBe(1);
  expect(connections).toBe(0);
  expect(document.getElementById("selected-device").textContent).toContain("FQ001124");
  expect(connect.disabled).toBe(false);
  for (let i = 0; i < 2; i++) {
    connect.click();
    await new Promise((resolve) => setTimeout(resolve, 0));
  }
  expect(selections).toBe(1);
  expect(connections).toBe(2);
});

test("serial picker uses compiled models, disables all connection controls, and saves interrupted downloads", async () => {
  const choices = bindings.serialProfiles();
  expect(choices.some((choice)=>choice.metadata.modelCode===0x4651)).toBe(true);
  expect(choices.find((choice)=>choice.label==="Suunto EON (legacy)").metadata.parserContext.model).toBe("eon");
  const metadata = {family:"cressi-leonardo",modelCode:1,serial:"1234"};
  const raw = {metadata,data:new Uint8Array([1,2]),fingerprint:new Uint8Array(5).fill(1),parseError:"fixture"};
  let release;
  let selections = 0;
  const serial = {requestPort:()=> { selections++; return Promise.resolve({}); }};
  const download = spyOn(bindings,"downloadSerialDevice").mockImplementation(async (_port,selected,_fp,callback)=> {
    expect(selected.family).toBe("cressi-leonardo");
    callback(raw);
    await new Promise((resolve)=>{release=resolve;});
    throw new Error("cable disconnected");
  });
  let blob;
  const createUrl = spyOn(URL,"createObjectURL").mockImplementation((value)=>{blob=value;return "blob:test";});
  const click = spyOn(window.HTMLAnchorElement.prototype,"click").mockImplementation(()=>{});
  try {
    window.document.body.innerHTML = await Bun.file(new URL("../www/index.html",import.meta.url)).text();
    globalThis.document=window.document;
    Object.defineProperty(globalThis,"navigator",{configurable:true,value:{serial,bluetooth:{getAvailability:async()=>true}}});
    await import("../www/downloader.js?scenario=serial-download");
    const model=document.getElementById("serial-model");
    const button=document.getElementById("serial-download");
    expect(model.disabled).toBe(false);
    expect(button.disabled).toBe(true);
    model.value=String(choices.findIndex((choice)=>choice.metadata.family==="cressi-leonardo"));
    model.dispatchEvent(new window.Event("change"));
    expect(button.disabled).toBe(false);
    button.click();
    expect(selections).toBe(1);
    expect(document.getElementById("select-device").disabled).toBe(true);
    expect(model.disabled).toBe(true);
    await new Promise((resolve)=>setTimeout(resolve,0));
    expect(document.getElementById("save").hidden).toBe(false);
    release();
    await new Promise((resolve)=>setTimeout(resolve,0));
    expect(button.disabled).toBe(false);
    expect(document.getElementById("status").textContent).toContain("1 dives received before interruption");
    document.getElementById("save").click();
    expect(JSON.parse(await blob.text())).toMatchObject({...metadata,incomplete:true});
    serial.requestPort=()=>Promise.reject(new DOMException("No port selected","NotFoundError"));
    button.click();
    await new Promise((resolve)=>setTimeout(resolve,0));
    expect(document.getElementById("status").textContent).toContain("No serial port was selected");
    expect(document.querySelectorAll("tbody tr")).toHaveLength(1);
    expect(document.getElementById("save").hidden).toBe(false);
    expect(button.disabled).toBe(false);
  } finally {download.mockRestore();createUrl.mockRestore();click.mockRestore();}
});

test("OSTC serial options are explicit and saved in the downloader request",async()=> {
  const choices=bindings.serialProfiles();
  const download=spyOn(bindings,"downloadSerialDevice").mockImplementation(async(_port,metadata)=> {
    expect(metadata.parserContext).toMatchObject({family:"hw-ostc3",options:{datePolicy:"dive-time",tankPressureUnit:"decibar",tolerateMissingPpo2:true},pre093ExtraSubtract:false});
    return {...metadata,model:"OSTC",serial:"1",dives:[]};
  });
  try {
    window.document.body.innerHTML=await Bun.file(new URL("../www/index.html",import.meta.url)).text();globalThis.document=window.document;
    Object.defineProperty(globalThis,"navigator",{configurable:true,value:{serial:{requestPort:async()=>({})}}});
    await import("../www/downloader.js?scenario=ostc-options");
    const model=document.getElementById("serial-model");model.value=String(choices.findIndex((choice)=>choice.metadata.family==="hw-ostc3"));model.dispatchEvent(new window.Event("change"));
    expect(document.getElementById("ostc-options").hidden).toBe(false);
    document.getElementById("ostc-date").value="dive-time";document.getElementById("ostc-pressure").value="decibar";
    document.getElementById("ostc-ppo2").checked=true;document.getElementById("ostc-old-length").value="false";
    document.getElementById("serial-download").click();
    expect(document.getElementById("ostc-date").disabled).toBe(true);
    await new Promise((resolve)=>setTimeout(resolve,0));expect(download).toHaveBeenCalledTimes(1);
    expect(document.getElementById("ostc-date").disabled).toBe(false);
    expect(document.getElementById("status").textContent).toContain("0 dives downloaded");
  } finally {download.mockRestore();}
});

test("HID chooser runs in the click gesture and keeps interrupted USB downloads", async () => {
  const metadata={family:"uwatec-smart",modelCode:0x32,serial:"12345"};
  const raw={metadata,data:new Uint8Array([1,2]),fingerprint:new Uint8Array(4),parseError:"fixture"};
  let selections=0,release;
  const hid={requestDevice:({filters})=>{selections++;expect(filters).toContainEqual({vendorId:0x2e6c,productId:0x3201});return Promise.resolve([{}]);}};
  const download=spyOn(bindings,"downloadHidDevice").mockImplementation(async(_device,handshake,_fp,callback)=>{
    expect(handshake).toBe("required");callback(raw);await new Promise(resolve=>{release=resolve;});throw new Error("USB disconnected");
  });
  try {
    window.document.body.innerHTML=await Bun.file(new URL("../www/index.html",import.meta.url)).text();globalThis.document=window.document;
    Object.defineProperty(globalThis,"navigator",{configurable:true,value:{hid}});
    await import("../www/downloader.js?scenario=hid-download");
    const model=document.getElementById("hid-model"),button=document.getElementById("hid-download");
    expect(model.disabled).toBe(false);expect(button.disabled).toBe(true);model.value="1";model.dispatchEvent(new window.Event("change"));button.click();expect(selections).toBe(1);expect(model.disabled).toBe(true);
    await new Promise(resolve=>setTimeout(resolve,0));release();await new Promise(resolve=>setTimeout(resolve,0));
    expect(document.getElementById("status").textContent).toContain("USB disconnected");expect(document.getElementById("status").textContent).toContain("1 dives received");expect(document.getElementById("save").hidden).toBe(false);expect(button.disabled).toBe(false);
  } finally {download.mockRestore();}
});

test("folder import chooses the explicit parser context and exports received files",async()=> {
  let selected;
  const download=spyOn(bindings,"downloadFileDevice").mockImplementation(async(files,metadata,_fp,callback)=>{
    selected=metadata;expect(files).toHaveLength(1);const raw={metadata,data:new Uint8Array([1,2]),fingerprint:new Uint8Array(4),parseError:"fixture"};callback(raw);return {...metadata,model:"Black",serial:null,firmware:"",dives:[raw]};
  });
  try {
    window.document.body.innerHTML=await Bun.file(new URL("../www/index.html",import.meta.url)).text();globalThis.document=window.document;
    Object.defineProperty(globalThis,"navigator",{configurable:true,value:{}});await import("../www/downloader.js?scenario=storage-import");
    const model=document.getElementById("storage-model"),input=document.getElementById("storage-files");expect(input.disabled).toBe(true);model.value="3";model.dispatchEvent(new window.Event("change"));expect(input.disabled).toBe(false);
    Object.defineProperty(input,"files",{configurable:true,value:[{name:"SUMMARY.BIN"}]});input.dispatchEvent(new window.Event("change"));await new Promise(resolve=>setTimeout(resolve,0));
    expect(selected).toEqual({family:"xdeep-black",parserContext:{family:"xdeep-black",timing:"tick-seconds"}});expect(document.getElementById("save").hidden).toBe(false);expect(document.querySelectorAll("tbody tr")).toHaveLength(1);expect(input.disabled).toBe(false);
  }finally{download.mockRestore();}
});

test("i330R browser pairing caches access only in memory for the selected device",async()=>{
  const service="ca7b0001-f785-4c38-b599-c7c5fbadb034",device={id:"paired-fixture",name:"GD123456",gatt:{connected:true,async connect(){this.connected=true;return this;},disconnect(){this.connected=false;},async getPrimaryService(uuid){if(uuid!==service)throw new DOMException("missing","NotFoundError");return {};}}};
  const bluetooth={getAvailability:async()=>true,requestDevice:async()=>device};let calls=0,prompts=0;
  const original=Object.getOwnPropertyDescriptor(globalThis,"prompt");Object.defineProperty(globalThis,"prompt",{configurable:true,value:()=>{prompts++;return "012345";}});
  const download=spyOn(bindings,"downloadI330rDevice").mockImplementation(async(_device,code,requestPin,saveCode,_fp,callback)=>{
    calls++;if(calls===1){expect(code).toBeNull();expect(await requestPin()).toBe("012345");saveCode(new Uint8Array(16).fill(7));}else expect(code).toEqual(new Uint8Array(16).fill(7));
    const metadata={family:"pelagic-i330r",modelCode:0x4744,serial:"123456"},raw={metadata,data:new Uint8Array([1,2]),fingerprint:new Uint8Array(64),parseError:"fixture"};callback(raw);return {...metadata,model:"i330R",dives:[raw]};
  });
  try {
    await loadDownloader(bluetooth,"i330r-pairing");document.getElementById("select-device").click();await new Promise(resolve=>setTimeout(resolve,0));
    for(let i=0;i<2;i++){document.getElementById("download").click();await new Promise(resolve=>setTimeout(resolve,0));}
    expect(calls).toBe(2);expect(prompts).toBe(1);expect(document.getElementById("save").hidden).toBe(false);
  }finally{download.mockRestore();if(original)Object.defineProperty(globalThis,"prompt",original);else delete globalThis.prompt;}
});


test("Cobalt chooser runs in the user gesture and saves the density policy",async()=>{
  let selections=0;
  const usb={requestDevice:({filters})=>{selections++;expect(filters).toEqual([{vendorId:0x0471,productId:0x0888}]);return Promise.resolve({});}};
  const download=spyOn(bindings,"downloadUsbDevice").mockImplementation(async(_device,metadata,_fingerprint,callback)=>{
    expect(metadata.parserContext).toEqual({family:"atomics-cobalt",densityKgM3:1000,short:"continue64",log:"dives"});
    callback({metadata,data:new Uint8Array([1,2]),fingerprint:new Uint8Array(6),parseError:"fixture"});throw new Error("USB disconnected");
  });
  try{
    window.document.body.innerHTML=await Bun.file(new URL("../www/index.html",import.meta.url)).text();globalThis.document=window.document;
    Object.defineProperty(globalThis,"navigator",{configurable:true,value:{usb}});await import("../www/downloader.js?scenario=cobalt-usb");
    const model=document.getElementById("usb-model"),density=document.getElementById("usb-density"),button=document.getElementById("usb-download");
    expect(button.disabled).toBe(true);model.value="1";model.dispatchEvent(new window.Event("change"));density.value="0";density.dispatchEvent(new window.Event("input"));expect(button.disabled).toBe(true);
    density.value="1000";density.dispatchEvent(new window.Event("input"));expect(button.disabled).toBe(false);button.click();expect(selections).toBe(1);expect(density.disabled).toBe(true);
    await new Promise(resolve=>setTimeout(resolve,0));expect(document.getElementById("status").textContent).toContain("1 dives received");expect(document.getElementById("save").hidden).toBe(false);expect(button.disabled).toBe(false);
  }finally{download.mockRestore();}
});

test("OSTC Bluetooth requires a generation and saves the selected interpretation options",async()=>{
  const service="0000fefb-0000-1000-8000-00805f9b34fb";
  const device={name:"OSTC",gatt:{connected:false,async connect(){this.connected=true;return this;},disconnect(){this.connected=false;},async getPrimaryService(uuid){if(uuid!==service)throw new DOMException("absent","NotFoundError");return {};}}};
  const bluetooth={getAvailability:async()=>true,requestDevice:async()=>device};
  let received;
  const download=spyOn(bindings,"downloadOstcDevice").mockImplementation(async(_device,metadata)=>{received=metadata;return {...metadata,model:"OSTC",serial:"12345",firmware:"",dives:[]};});
  try{
    await loadDownloader(bluetooth,"ostc-generation");
    document.getElementById("select-device").click();await new Promise(resolve=>setTimeout(resolve,0));
    document.getElementById("download").click();await new Promise(resolve=>setTimeout(resolve,0));
    expect(download).not.toHaveBeenCalled();expect(document.getElementById("status").textContent).toContain("Choose your OSTC generation");
    expect(document.getElementById("ostc-ble-controls").open).toBe(true);
    const model=document.getElementById("ostc-ble-model");model.value="1";model.dispatchEvent(new window.Event("change"));
    expect(document.getElementById("ostc-options").hidden).toBe(false);
    document.getElementById("ostc-date").value="dive-time";document.getElementById("ostc-pressure").value="decibar";
    document.getElementById("download").click();await new Promise(resolve=>setTimeout(resolve,0));
    expect(download).toHaveBeenCalledTimes(1);expect(received.family).toBe("hw-ostc3");
    expect(received.parserContext.options.datePolicy).toBe("dive-time");expect(received.parserContext.options.tankPressureUnit).toBe("decibar");
    expect(document.getElementById("status").textContent).toContain("0 dives downloaded");
  }finally{download.mockRestore();}
});

test("Solar Link Bluetooth requires explicit provisional choices",async()=>{
  const service="c4acde54-23a2-4008-99ae-8c4297647a12";
  const device={name:"Z1",gatt:{connected:false,async connect(){this.connected=true;return this;},disconnect(){this.connected=false;},async getPrimaryService(uuid){if(uuid!==service)throw new DOMException("absent","NotFoundError");return {};}}};
  const bluetooth={getAvailability:async()=>true,requestDevice:async()=>device};let received;
  const download=spyOn(bindings,"downloadSolarDevice").mockImplementation(async(_device,metadata)=>{received=metadata;return {...metadata,model:"Z1",serial:null,firmware:"",dives:[]};});
  try{
    await loadDownloader(bluetooth,"solar-options");document.getElementById("select-device").click();await new Promise(resolve=>setTimeout(resolve,0));
    document.getElementById("download").click();await new Promise(resolve=>setTimeout(resolve,0));expect(download).not.toHaveBeenCalled();expect(document.getElementById("solar-ble-controls").open).toBe(true);
    document.getElementById("solar-model").value="z1";document.getElementById("solar-markers").value="skip";
    document.getElementById("download").click();await new Promise(resolve=>setTimeout(resolve,0));expect(download).toHaveBeenCalledTimes(1);expect(received.parserContext).toEqual({family:"tusa-dc-solar-link",model:"z1",markers:"skip",indexOffset:1});
  }finally{download.mockRestore();}
});


test("Suunto serial interpretation choices are sent and locked during downloads",async()=> {
  const choices=bindings.serialProfiles();let release,received;
  const download=spyOn(bindings,"downloadSerialDevice").mockImplementation(async(_port,metadata)=> {
    received=metadata;await new Promise(resolve=>{release=resolve;});return {...metadata,dives:[]};
  });
  try {
    window.document.body.innerHTML=await Bun.file(new URL("../www/index.html",import.meta.url)).text();globalThis.document=window.document;
    Object.defineProperty(globalThis,"navigator",{configurable:true,value:{serial:{requestPort:async()=>({})}}});
    await import("../www/downloader.js?scenario=suunto-options");
    const model=document.getElementById("serial-model"),options=document.getElementById("suunto-options");
    expect(options.hidden).toBe(true);
    model.value=String(choices.findIndex(choice=>choice.metadata.family==="suunto-d9"));model.dispatchEvent(new window.Event("change"));
    expect(options.hidden).toBe(false);
    const block=document.getElementById("suunto-helo2-block"),gas=document.getElementById("suunto-gas-event");
    expect(gas.value).toBe("");block.checked=true;gas.value="true";
    document.getElementById("serial-download").click();
    expect(block.disabled).toBe(true);expect(gas.disabled).toBe(true);
    await new Promise(resolve=>setTimeout(resolve,0));
    expect(received.parserContext).toEqual({family:"suunto-d9",helo2ExtraBlock:true,extendedGasEvent:true});
    release();await new Promise(resolve=>setTimeout(resolve,0));
    expect(block.disabled).toBe(false);expect(gas.disabled).toBe(false);
    model.value=String(choices.findIndex(choice=>choice.metadata.family==="cressi-leonardo"));model.dispatchEvent(new window.Event("change"));
    expect(options.hidden).toBe(true);
  } finally {download.mockRestore();}
});

test("raw Garmin apnea activity displays two rows while preserving one raw file", async () => {
  const { apneaFit } = await import("./support/garmin.js");
  window.document.body.innerHTML = await Bun.file(new URL("../www/index.html", import.meta.url)).text();
  globalThis.document = window.document;
  Object.defineProperty(globalThis, "navigator", { configurable: true, value: {} });
  await import("../www/downloader.js?indexed-apnea");
  const raw = apneaFit();
  const saved = JSON.stringify({ family: "garmin-descent", serial: "123456", dives: [{ fingerprint: "20a5bd40", data: Buffer.from(raw).toString("hex") }] });
  await select(document.getElementById("import"), saved, "apnea.json");
  const rows = document.querySelectorAll("#dives tbody tr");
  expect(rows).toHaveLength(2);
  expect(rows[0].cells[0].textContent).toBe("1");
  expect(rows[1].cells[0].textContent).toBe("2");
  expect(rows[0].textContent).toContain("2024-06-01 11:00:10");
  expect(rows[1].textContent).toContain("2024-06-01 11:00:30");
  expect(document.getElementById("status").textContent).toContain("Opened 2 dives");
  expect(document.getElementById("save-divejson").hidden).toBe(false);
});
