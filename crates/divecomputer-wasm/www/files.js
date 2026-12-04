// File handling shared by the browser tools. No network requests carry dive data.
export const MAX_FILE_BYTES = 64 * 1024 * 1024;

export function checkFile(file) {
  if (!file || file.size === 0) throw new Error("Choose a non-empty file.");
  if (file.size > MAX_FILE_BYTES) throw new Error("Choose a file smaller than 64 MiB.");
}

export function sourceFormat(text) {
  const start = text.trimStart();
  if (start.startsWith("<")) return "uddf";
  if (start.startsWith("{")) return "divejson";
  throw new Error("Choose a DiveJSON document or a UDDF XML file.");
}

export function outputName(name, extension) {
  return `${name.replace(/\.[^.]+$/, "") || "dives"}.${extension}`;
}

export function save(text, type, name) {
  const url = URL.createObjectURL(new Blob([text], { type }));
  const link = document.createElement("a");
  link.href = url;
  link.download = name;
  document.body.append(link);
  link.click();
  link.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export function readSavedDives(text, parse) {
  const saved = JSON.parse(text);
  if (!saved || !Array.isArray(saved.dives) || !saved.dives.length) {
    throw new Error("Choose a raw JSON backup saved by the downloader. Use the converter for DiveJSON or UDDF.");
  }
  const bytes = (hex, label, exactLength) => {
    if (typeof hex !== "string" || !/^(?:[0-9a-f]{2})+$/i.test(hex) || (exactLength && hex.length !== exactLength * 2)) {
      throw new Error(`Invalid ${label}: expected ${exactLength ? `${exactLength} bytes of ` : ""}hexadecimal data.`);
    }
    return Uint8Array.from(hex.match(/../g), (byte) => Number.parseInt(byte, 16));
  };
  const family = saved.family === undefined ? "shearwater" : saved.family;
  const lengths = new Map([["shearwater", 4], ["pelagic-atom2", 0], ["suunto-eonsteel", 4], ["deepblu-cosmiq", 6], ["garmin-descent", 4], ["halcyon-symbios", 4], ["divesystem-idive", 4], ["uwatec-smart", 4], ["citizen-aqualand", 0], ["diverite-nitekq", 0], ["mclean-extreme", 0], ["tecdiving-divecomputereu", 0], ["zeagle-n2ition3", 0], ["mares-genius", 4], ["deepsix-excursion", 0]]);
  const fingerprintLength = lengths.get(family);
  if (fingerprintLength === undefined) throw new Error("Unknown backup protocol family.");
  if (family === "pelagic-atom2" && (!Number.isInteger(saved.modelCode) || saved.modelCode < 0 || saved.modelCode > 65535)) {
    throw new Error("Pelagic backups require a numeric modelCode.");
  }
  if (family === "pelagic-atom2" && (!Number.isInteger(saved.referenceYear) || saved.referenceYear < 2010 || saved.referenceYear > 9999)) {
    throw new Error("Pelagic backups require a referenceYear between 2010 and 9999.");
  }
  const metadata = { ...saved, family };
  const dives = saved.dives.map((entry, index) => {
    if (!entry || typeof entry !== "object") throw new Error(`Invalid dive ${index + 1}.`);
    const data = bytes(entry.data, `data for dive ${index + 1}`);
    const fingerprint = bytes(entry.fingerprint, `fingerprint for dive ${index + 1}`, fingerprintLength);
    if (family === "pelagic-atom2" && ![8, 16, 32].includes(fingerprint.length)) {
      throw new Error("Invalid Pelagic fingerprint: expected a complete 8, 16 or 32 byte logbook entry.");
    }
    try {
      return { data, fingerprint, dive: parse(data, metadata) };
    } catch (error) {
      return { data, fingerprint, parseError: error.message };
    }
  });
  return { ...saved, family, deviceName: saved.device, dives };
}
