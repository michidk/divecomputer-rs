import { checkFile, readSavedDives, save } from "./files.js";
import { diveComputerFilters } from "./bluetooth-discovery.js";
import { storageChoices } from "./storage-profiles.js";
import { usbChoices, usbFilters } from "./usb-profiles.js";
import { hidChoices } from "./hid-profiles.js";
import { connectGatt } from "./bluetooth-connection.js";
const status = document.getElementById("status");
const downloadButton = document.getElementById("download");
const selectButton = document.getElementById("select-device");
const serialButton = document.getElementById("serial-download");
const serialModel = document.getElementById("serial-model");
const ostcBleModel = document.getElementById("ostc-ble-model");
const usbButton = document.getElementById("usb-download");
const usbModel = document.getElementById("usb-model");
const usbDensity = document.getElementById("usb-density");
const hidButton = document.getElementById("hid-download");
const hidModel = document.getElementById("hid-model");
const storageModel = document.getElementById("storage-model");
const storageFiles = document.getElementById("storage-files");
try {
  const bindings = await import("./pkg/divecomputer_wasm.js");
  await bindings.default();
  const shearwaterServiceUuid = bindings.shearwaterServiceUuid;
  // Keep the previous generated build usable while source changes await a rebuild.
  const profiles = bindings.bluetoothProfiles?.() ?? [{ family: "shearwater", service: shearwaterServiceUuid() }];
  const parseDeviceDive = (data, metadata) => bindings.parseDeviceDives
    ? bindings.parseDeviceDives(data, metadata)
    : bindings.parseDeviceDive ? bindings.parseDeviceDive(data, metadata)
      : legacyBinding("parseShearwaterDive", metadata, data);
  const downloadDevice = bindings.downloadDevice ?? ((device, _family, fingerprint, callback) => bindings.downloadShearwater(device, fingerprint, callback));
  const exportDeviceDiveJson = bindings.exportDeviceDiveJson ?? ((dives, metadata) => legacyBinding("exportDiveJson", metadata, dives));
  const exportDeviceUddf = bindings.exportDeviceUddf ?? ((dives, metadata) => legacyBinding("exportUddf", metadata, dives));
  function legacyBinding(name, metadata, data) {
    if (metadata.family !== "shearwater") throw new Error("This protocol needs the updated browser build. Its raw data has been preserved.");
    return bindings[name](data);
  }
  const importFile = document.getElementById("import");
  importFile.disabled = false;
  const connectionError = document.getElementById("connection-error");
  let bluetoothAvailable = Boolean(navigator.bluetooth);
  const serialChoices = bindings.serialProfiles?.() ?? [];
  const ostcBleChoices = serialChoices.filter(choice => choice.metadata.family === "hw-ostc3");
  ostcBleChoices.forEach((choice, index) => {
    const option = document.createElement("option");
    option.value = String(index);
    option.textContent = choice.label;
    ostcBleModel.append(option);
  });
  const serialAvailable = Boolean(navigator.serial?.requestPort && bindings.downloadSerialDevice && serialChoices.length);
  serialChoices.forEach((choice, index) => {
    const option = document.createElement("option");
    option.value = String(index);
    option.textContent = choice.label;
    serialModel.append(option);
  });
  document.getElementById("serial-help").textContent = serialAvailable
    ? "Uses Web Serial in Chrome or Edge on desktop. Downloads stay on this device."
    : "Serial downloads need a desktop browser with Web Serial and a current downloader build.";
  const usbAvailable = Boolean(navigator.usb?.requestDevice && bindings.downloadUsbDevice);
  usbChoices.forEach((choice, index) => {
    const option = document.createElement("option");
    option.value = String(index);
    option.textContent = choice.label;
    usbModel.append(option);
  });
  document.getElementById("usb-help").textContent = usbAvailable
    ? "Uses WebUSB in Chrome or Edge. Close other apps using the Cobalt."
    : "Cobalt downloads need a browser with WebUSB and a current downloader build.";
  const hidAvailable = Boolean(navigator.hid?.requestDevice && bindings.downloadHidDevice);
  hidChoices.forEach((choice, index) => {
    const option = document.createElement("option");
    option.value = String(index);
    option.textContent = choice.label;
    hidModel.append(option);
  });
  document.getElementById("hid-help").textContent = hidAvailable
    ? "Uses WebHID in Chrome or Edge on desktop. Close other apps using the USB computer."
    : "USB HID downloads need a desktop browser with WebHID and a current downloader build.";
  const storageAvailable = Boolean(bindings.downloadFileDevice);
  storageChoices.forEach((choice, index) => {
    const option = document.createElement("option");
    option.value = String(index);
    option.textContent = choice.label;
    storageModel.append(option);
  });
  let busy = false;
  let selectedDevice = null;
  const pairedAccessCodes = new Map();
  const updateConnectButton = () => {
    usbModel.disabled = usbDensity.disabled = busy || !usbAvailable;
    usbButton.disabled = busy || !usbAvailable || usbModel.value === "" || !Number.isFinite(usbDensity.valueAsNumber) || usbDensity.valueAsNumber <= 0;
    storageModel.disabled = busy || !storageAvailable;
    storageFiles.disabled = busy || !storageAvailable || storageModel.value === "";
    hidModel.disabled = busy || !hidAvailable;
    hidButton.disabled = busy || !hidAvailable || hidModel.value === "";
    document.querySelectorAll("#ostc-options input, #ostc-options select, #suunto-options input, #suunto-options select").forEach((input) => { input.disabled = busy; });
    document.querySelectorAll("#solar-ble-controls input, #solar-ble-controls select").forEach(input => {input.disabled = busy || !bluetoothAvailable || !bindings.downloadSolarDevice;});
    ostcBleModel.disabled = busy || !bluetoothAvailable || !bindings.downloadOstcDevice;
    serialModel.disabled = busy || !serialAvailable;
    serialButton.disabled = busy || !serialAvailable || serialModel.value === "";
    selectButton.disabled = busy || !bluetoothAvailable;
    downloadButton.disabled = busy || !bluetoothAvailable || !selectedDevice;
  };
  storageModel.addEventListener("change", updateConnectButton);
  hidModel.addEventListener("change", updateConnectButton);
  usbModel.addEventListener("change", updateConnectButton);
  usbDensity.addEventListener("input", updateConnectButton);
  function updateOstcOptions() {
    const choice = serialChoices[Number(serialModel.value)];
    document.getElementById("suunto-options").hidden = serialModel.value === "" || choice?.metadata.family !== "suunto-d9";
    const serialOstc = serialModel.value !== "" && ["hw-ostc-legacy", "hw-ostc3"].includes(choice?.metadata.family);
    document.getElementById("ostc-options").hidden = !serialOstc && ostcBleModel.value === "";
    updateConnectButton();
  }
  serialModel.addEventListener("change", updateOstcOptions);
  ostcBleModel.addEventListener("change", updateOstcOptions);
  const setBluetoothAvailability = (available, message = "") => {
    bluetoothAvailable = available;
    connectionError.textContent = message;
    connectionError.hidden = !message;
    updateConnectButton();
  };
  const adapterUnavailable = "Bluetooth adapter unavailable. Check Bluetooth in your system and browser, then reload this page to check again. You can still reopen a raw JSON backup below.";

  const saveButton = document.getElementById("save");
  const saveDiveJsonButton = document.getElementById("save-divejson");
  const saveUddfButton = document.getElementById("save-uddf");
  const table = document.getElementById("dives");
  const rows = table.querySelector("tbody");
  let result = null;

  const hex = (bytes) => Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
  const setStatus = (text, isError = false) => {
    status.textContent = text;
    status.classList.toggle("error", isError);
  };

  function recordingCount(records) {
    return records.reduce((count, raw) => count + (raw.recordings?.length ?? 1), 0);
  }
  function addRow(raw) {
    for (const parsed of raw.recordings ?? [raw.dive]) {
      addRecordingRow({ ...raw, dive: parsed }, rows.children.length);
    }
  }
  function addRecordingRow(dive, index) {
    const start = dive.dive?.start?.replace("T", " ") ?? "Unknown";
    const row = rows.insertRow();
    const parsed = dive.dive;
    const summary = parsed
      ? [
          parsed.max_depth == null ? "" : `${parsed.max_depth.toFixed(1)} m`,
          parsed.duration == null ? "" : `${Math.round(parsed.duration / 60000)} min`,
          parsed.mode ?? "",
          parsed.samples.length,
        ]
      : [`Parse error: ${dive.parseError}`, "", "", ""];
    for (const text of [index + 1, start, hex(dive.fingerprint), dive.data.length, ...summary]) {
      row.insertCell().textContent = text;
    }
  }

  setStatus("Downloads and file processing stay on this device.");
  if (!navigator.bluetooth) {
    setBluetoothAvailability(false, "This browser has no Web Bluetooth. Use a browser with Web Bluetooth support, such as Chrome or Edge on desktop or Android.");
  } else {
    try {
      if (navigator.bluetooth.getAvailability) {
        const available = await navigator.bluetooth.getAvailability();
        setBluetoothAvailability(available, available ? "" : adapterUnavailable);
      } else {
        updateConnectButton();
      }
    } catch {
      updateConnectButton();
    }
    navigator.bluetooth.addEventListener?.("availabilitychanged", (event) => {
      setBluetoothAvailability(event.value, event.value ? "" : adapterUnavailable);
    });
  }

  importFile.addEventListener("change", async () => {
    result = null;
    saveButton.hidden = saveDiveJsonButton.hidden = saveUddfButton.hidden = true;
    rows.replaceChildren();
    table.hidden = true;
    importFile.disabled = true;
    busy = true;
    updateConnectButton();
    try {
      const file = importFile.files[0];
      checkFile(file);
      result = readSavedDives(await file.text(), (data, metadata) => parseDeviceDive(data, metadata));
      result.dives.forEach(addRow);
      table.hidden = false;
      saveButton.hidden = false;
      saveDiveJsonButton.hidden = saveUddfButton.hidden = !result.dives.some((dive) => dive.dive);
      const failed = result.dives.filter((dive) => !dive.dive).length;
      setStatus(`Opened ${recordingCount(result.dives)} dives from ${file.name}.${failed ? ` ${failed} could not be parsed; their raw data is preserved in the JSON download.` : ""}`);
    } catch (error) {
      result = null;
      setStatus(`Import failed: ${error.message}`, true);
    } finally {
      importFile.disabled = false;
      busy = false;
      updateConnectButton();
    }
  });

  selectButton.addEventListener("click", async () => {
    if (busy || !bluetoothAvailable) return;
    busy = true;
    updateConnectButton();
    importFile.disabled = true;
    let device;
    try {
      device = await navigator.bluetooth.requestDevice({
        ...(document.getElementById("show-all-devices").checked
          ? { acceptAllDevices: true }
          : { filters: diveComputerFilters(shearwaterServiceUuid(), profiles) }),
        optionalServices: profiles.map((profile) => profile.service),
      });
    } catch (error) {
      busy = false;
      importFile.disabled = false;
      if (error.message === "Bluetooth adapter not available.") {
        setBluetoothAvailability(false, adapterUnavailable);
      } else {
        const pickerCancelled = error.name === "NotFoundError" && error.message === "User cancelled the requestDevice() chooser.";
        setStatus(pickerCancelled
          ? "No dive computer was selected. If you just allowed Bluetooth access, click Select device again to try opening the device picker. Put your dive computer in Bluetooth upload or pairing mode, then select it in the picker."
          : `Could not open the device picker: ${error.message}`, !pickerCancelled);
        updateConnectButton();
      }
      return;
    }

    selectedDevice = device;
    document.getElementById("selected-device").textContent = `Selected: ${device.name || "Unnamed Bluetooth device"}`;
    setStatus("Device selected. Put it in Bluetooth upload mode, then click Connect and download.");
    busy = false;
    importFile.disabled = false;
    updateConnectButton();
  });

  downloadButton.addEventListener("click", async () => {
    if (busy || !bluetoothAvailable || !selectedDevice) return;
    const device = selectedDevice;
    busy = true;
    updateConnectButton();
    importFile.disabled = true;
    const previousResult = result;
    beginDownload();
    setStatus(`Checking ${device.name || "dive computer"}…`);
    let phase = "Bluetooth connection";
    try {
      const server = await connectGatt(device, setStatus);
      phase = "Device service discovery";
      setStatus(`Finding the download service on ${device.name || "dive computer"}…`);
      let family;
      for (const { family: candidate, service } of profiles) {
        try {
          await server.getPrimaryService(service);
          family = candidate;
          break;
        } catch (error) {
          if (error.name !== "NotFoundError") throw error;
        }
      }
      if (!family) throw new Error("The selected device's download protocol is not implemented yet.");
      phase = "Device download";
      setStatus(`Starting download from ${device.name || "dive computer"}…`);
      if (family === "tusa-dc-solar-link") {
        const model = document.getElementById("solar-model").value;
        const markers = document.getElementById("solar-markers").value;
        const indexOffset = document.getElementById("solar-offset").valueAsNumber;
        if (!model || !markers || !Number.isInteger(indexOffset) || indexOffset < 1 || indexOffset > 255 || !bindings.downloadSolarDevice) {
          document.getElementById("solar-ble-controls").open = true;
          throw new Error("Choose the Solar Link model, marker interpretation and index-entry offset, then connect again.");
        }
        const metadata = {family, parserContext: {family, model, markers, indexOffset}};
        result = await bindings.downloadSolarDevice(device, metadata, null, receiveDive(device.name, family));
      } else if (family === "hw-ostc3") {
        const choice = ostcBleModel.value === "" ? null : ostcBleChoices[Number(ostcBleModel.value)];
        if (!choice || !bindings.downloadOstcDevice) {
          document.getElementById("ostc-ble-controls").open = true;
          throw new Error("Choose your OSTC generation in OSTC Bluetooth generation and log settings, then connect again.");
        }
        result = await bindings.downloadOstcDevice(device, serialMetadata(choice), null, receiveDive(device.name, family));
      } else if (family === "pelagic-i330r") {
        const key = device.id || device;
        result = await bindings.downloadI330rDevice(
          device, pairedAccessCodes.get(key) ?? null,
          () => globalThis.prompt("Enter the six-digit PIN shown on your dive computer. Pairing lasts until you reload this page."),
          code => pairedAccessCodes.set(key, Uint8Array.from(code)),
          null, receiveDive(device.name, family),
        );
      } else {
        result = await downloadDevice(device, family, null, receiveDive(device.name, family));
      }
      completeDownload(device.name);
    } catch (error) {
      restorePrevious(previousResult);
      const disconnected = device.gatt?.connected === false || /GATT Server is disconnected/i.test(error.message);
      const retry = disconnected ? " Put the dive computer back in Bluetooth upload mode, keep it nearby, then click Connect and download again." : "";
      setStatus(`${phase} failed: ${error.message}${retry}${preservedMessage(previousResult)}`, true);
    } finally {
      device.gatt?.disconnect();
      busy = false;
      updateConnectButton();
      importFile.disabled = false;
    }
  });

  function beginDownload() {
    result = null;
    saveButton.hidden = saveDiveJsonButton.hidden = saveUddfButton.hidden = true;
    rows.replaceChildren();
    table.hidden = false;
  }
  function updateSaveButtons() {
    saveButton.hidden = !result?.dives?.length;
    saveDiveJsonButton.hidden = saveUddfButton.hidden = !result?.dives?.some((dive) => dive.dive);
  }
  function receiveDive(deviceName, family) {
    let count = 0;
    return (dive) => {
      if (dive.metadata || family === "shearwater") {
        result ??= { ...(dive.metadata ?? { family }), deviceName, incomplete: true, dives: [] };
        result.dives.push(dive);
        updateSaveButtons();
      }
      addRow(dive);
      count += dive.recordings?.length ?? 1;
      setStatus(`Downloading… ${count} dive${count === 1 ? "" : "s"} so far`);
    };
  }
  function completeDownload(deviceName) {
    result.deviceName = deviceName;
    const cleanup = result.cleanupWarning ? ` ${result.cleanupWarning}. The downloaded logs are available to save.` : "";
    setStatus(`${result.model}, serial ${result.serial ?? "unknown"}, firmware ${result.firmware || "unknown"}: ${recordingCount(result.dives)} dives downloaded.${cleanup}`, Boolean(result.cleanupWarning));
    updateSaveButtons();
  }
  function restorePrevious(previousResult) {
    if (!result?.dives?.length && previousResult) {
      result = previousResult;
      rows.replaceChildren();
      result.dives.forEach(addRow);
      updateSaveButtons();
    }
  }
  function preservedMessage(previousResult) {
    return result?.incomplete
      ? ` ${recordingCount(result.dives)} dives received before interruption. Use Save raw dives (JSON) to keep them, including parser errors.`
      : previousResult ? ` Previous ${recordingCount(previousResult.dives)} dives are still available to save.` : "";
  }
  function serialMetadata(choice) {
    if (choice.metadata.family === "suunto-d9") {
      const gasEvent = document.getElementById("suunto-gas-event").value;
      return { ...choice.metadata, parserContext: {family:"suunto-d9",
        helo2ExtraBlock:document.getElementById("suunto-helo2-block").checked,
        extendedGasEvent:gasEvent === "" ? null : gasEvent === "true",
      }};
    }
    if (!["hw-ostc-legacy", "hw-ostc3"].includes(choice.metadata.family)) return choice.metadata;
    const correction = document.getElementById("ostc-old-length").value;
    return { ...choice.metadata, parserContext: { ...choice.metadata.parserContext,
      options: {
        datePolicy: document.getElementById("ostc-date").value || null,
        tankPressureUnit: document.getElementById("ostc-pressure").value || null,
        tolerateMissingPpo2: document.getElementById("ostc-ppo2").checked,
        suppressGnssPlaceholder: document.getElementById("ostc-gnss").checked,
      },
      ...(choice.metadata.family === "hw-ostc3" ? {pre093ExtraSubtract: correction === "" ? null : correction === "true"} : {}),
    } };
  }
  serialButton.addEventListener("click", async () => {
    if (busy || !serialAvailable || serialModel.value === "") return;
    const choice = serialChoices[Number(serialModel.value)];
    if (!choice) return;
    busy = true;
    updateConnectButton();
    importFile.disabled = true;
    const previousResult = result;
    let phase = "Serial port selection";
    try {
      // Invoke the chooser in this click handler before awaiting any other work.
      const port = await navigator.serial.requestPort();
      phase = "Serial download";
      beginDownload();
      setStatus(`Starting download from ${choice.label}…`);
      const metadata = serialMetadata(choice);
      result = await bindings.downloadSerialDevice(port, metadata, null, receiveDive(choice.label, metadata.family));
      completeDownload(choice.label);
    } catch (error) {
      restorePrevious(previousResult);
      const cancelled = phase === "Serial port selection" && error.name === "NotFoundError";
      setStatus(cancelled ? "No serial port was selected. Choose port and download to try again." : `${phase} failed: ${error.message}${preservedMessage(previousResult)}`, !cancelled);
    } finally {
      busy = false;
      updateConnectButton();
      importFile.disabled = false;
    }
  });

  usbButton.addEventListener("click", async () => {
    if (busy || !usbAvailable || usbModel.value === "" || !Number.isFinite(usbDensity.valueAsNumber) || usbDensity.valueAsNumber <= 0) return;
    const choice = usbChoices[Number(usbModel.value)];
    if (!choice) return;
    const metadata = {family:"atomics-cobalt",parserContext:{family:"atomics-cobalt",densityKgM3:usbDensity.valueAsNumber,short:choice.short,log:choice.log}};
    busy = true;
    updateConnectButton();
    importFile.disabled = true;
    const previousResult = result;
    let phase = "Cobalt USB selection";
    try {
      const device = await navigator.usb.requestDevice({filters:usbFilters});
      phase = "Cobalt USB download";
      beginDownload();
      setStatus(`Starting download from ${choice.label}…`);
      result = await bindings.downloadUsbDevice(device, metadata, null, receiveDive(choice.label, metadata.family));
      completeDownload(choice.label);
    } catch (error) {
      restorePrevious(previousResult);
      const cancelled = phase === "Cobalt USB selection" && error.name === "NotFoundError";
      setStatus(cancelled ? "No Cobalt was selected. Choose USB device and download to try again." : `${phase} failed: ${error.message}${preservedMessage(previousResult)}`, !cancelled);
    } finally {
      busy = false;
      updateConnectButton();
      importFile.disabled = false;
    }
  });

  hidButton.addEventListener("click", async () => {
    if (busy || !hidAvailable || hidModel.value === "") return;
    const choice = hidChoices[Number(hidModel.value)];
    if (!choice) return;
    busy = true;
    updateConnectButton();
    importFile.disabled = true;
    const previousResult = result;
    let phase = "USB device selection";
    try {
      const devices = await navigator.hid.requestDevice({filters:choice.filters});
      if (!devices.length) {
        setStatus("No USB device was selected. Choose USB device and download to try again.");
        return;
      }
      phase = "USB HID download";
      beginDownload();
      setStatus(`Starting download from ${choice.label}…`);
      result = await bindings.downloadHidDevice(devices[0], choice.handshake, null, receiveDive(choice.label, choice.family));
      completeDownload(choice.label);
    } catch (error) {
      restorePrevious(previousResult);
      const cancelled = phase === "USB device selection" && error.name === "NotFoundError";
      setStatus(cancelled ? "No USB device was selected. Choose USB device and download to try again." : `${phase} failed: ${error.message}${preservedMessage(previousResult)}`, !cancelled);
    } finally {
      busy = false;
      updateConnectButton();
      importFile.disabled = false;
    }
  });

  storageFiles.addEventListener("change", async () => {
    if (busy || !storageAvailable || storageModel.value === "" || !storageFiles.files?.length) return;
    const choice = storageChoices[Number(storageModel.value)];
    if (!choice) return;
    busy = true;
    updateConnectButton();
    importFile.disabled = true;
    const previousResult = result;
    try {
      beginDownload();
      setStatus(`Reading files from ${choice.label}…`);
      result = await bindings.downloadFileDevice(Array.from(storageFiles.files), choice.metadata, null, receiveDive(choice.label, choice.metadata.family));
      completeDownload(choice.label);
    } catch (error) {
      restorePrevious(previousResult);
      setStatus(`Folder import failed: ${error.message}${preservedMessage(previousResult)}`, true);
    } finally {
      busy = false;
      updateConnectButton();
      importFile.disabled = false;
      storageFiles.value = "";
    }
  });

  saveButton.addEventListener("click", () => {
    const json = JSON.stringify({
      incomplete: result.incomplete ?? false,
      cleanupWarning: result.cleanupWarning,
      family: result.family,
      modelCode: result.modelCode,
      referenceYear: result.referenceYear,
      parserContext: result.parserContext,
      device: result.deviceName,
      model: result.model,
      serial: result.serial,
      firmware: result.firmware,
      dives: result.dives.map((dive) => ({ fingerprint: hex(dive.fingerprint), data: hex(dive.data), dive: dive.dive, parseError: dive.parseError })),
    }, null, 2);
    save(json, "application/json", `${result.family}-${result.serial}.json`);
  });

  function saveExport(format, exporter, type, extension) {
    // Dives that failed to parse cannot be exported; the raw JSON save keeps them.
    const parsed = result.dives.filter((dive) => dive.dive);
    try {
      const text = exporter(parsed.map((dive) => dive.data), result);
      save(text, type, `${result.family}-${result.serial}.${extension}`);
      const skipped = result.dives.length - parsed.length;
      setStatus(`Saved ${recordingCount(parsed)} dives as ${format}${skipped ? `; ${skipped} that failed to parse were left out` : ""}.`);
    } catch (error) {
      setStatus(`${format} export failed: ${error.message}`, true);
    }
  }
  saveDiveJsonButton.addEventListener("click", () => saveExport("DiveJSON", exportDeviceDiveJson, "application/vnd.dive+json", "divejson"));
  saveUddfButton.addEventListener("click", () => saveExport("UDDF", exportDeviceUddf, "application/xml", "uddf"));
} catch (error) {
  usbButton.disabled = usbModel.disabled = usbDensity.disabled = selectButton.disabled = serialButton.disabled = serialModel.disabled = hidButton.disabled = hidModel.disabled = storageModel.disabled = storageFiles.disabled = true;
  downloadButton.disabled = true;
  document.getElementById("import").disabled = true;
  status.classList.add("error");
  status.textContent = `The downloader could not load. Reload the page to try again. ${error.message}`;
}
