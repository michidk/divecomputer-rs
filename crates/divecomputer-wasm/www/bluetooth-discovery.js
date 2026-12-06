// Discovery identifiers from docs/spec/transports/ble.md, section 3.
// Recognition does not imply that the device's download protocol is implemented.
const namePrefixes = [
  "Predator", "Petrel", "NERD", "Perdix", "Teric", "Peregrine", "Tern",
  "ER", "EZ", "EW", "FG", "FH", "FI", "FQ", "FR", "FS", "FT", "FU", "FV", "GB", "GC", "GI", "GK", "GA", "GD", "GM",
  "Mares bluelink pro", "Mares Genius", "Sirius", "Quad Ci", "Quad2", "Puck",
  "OSTC", "FROG", "BM+SR",
  "G2", "G3", "Galileo 3", "Aladin", "HUD", "A1", "A2", "Luna",
  "EON", "Suunto D5", "Descent",
  "IQ1204", "SPROXX", "Z1", "DS", "IX5M", "RATIO-",
  "EXCURSION", "Crest-CR4", "CENTAURI", "ALPHA", "COSMIQ",
  "1_", "2_", "3_", "4_", "5_", "6_", "9_", "a_",
  "S1", "Freedom", "Liberty", "H01", "H07", "Tablet", "McLean Extreme",
];

const services = [
  "cb3c4555-d670-4670-bc20-b61dbc851e9a", // Pelagic Atom 2, including Aqualung i770R.
  "da2b84f1-6279-48de-bdc0-afbea0226079", // Oceanic VTX.
  "ca7b0001-f785-4c38-b599-c7c5fbadb034", // Aqualung i330R / Apeks DSX.
  "544e326b-5b72-c6b0-1c46-41c1bc448118", // Mares.
  "fdcdeaaa-295d-470e-bf15-04217b7aa0a0", // Scubapro / Uwatec.
  "98ae7120-e62e-11e3-badd-0002a5d5c51b", // Suunto EON.
  "6a4e2401-667b-11e3-949a-0800200c9a66", // Garmin Descent Mk1.
  "6a4e8022-667b-11e3-949a-0800200c9a66", // Garmin Descent Mk2.
  "c4acde54-23a2-4008-99ae-8c4297647a12", // Tusa / Scubapro Z1.
];

export function diveComputerFilters(shearwaterService, profiles = []) {
  return [
    ...namePrefixes.map((namePrefix) => ({ namePrefix })),
    // Generic Nordic UART also belongs to unrelated devices; COSMIQ is selected by name.
    ...[...new Set([shearwaterService, ...services, ...profiles.map((profile) => profile.service)])]
      .filter((service) => service !== "6e400001-b5a3-f393-e0a9-e50e24dcca9e")
      .map((service) => ({ services: [service] })),
  ];
}
