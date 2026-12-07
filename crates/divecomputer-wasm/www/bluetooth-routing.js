// Shared service and device-name facts: docs/spec/families/{divesystem-idive,mclean-extreme}.md.
const microchipService = "49535343-fe7d-4ae5-8fa9-9fafd205e455";

export async function resolveBluetoothFamily(server, profiles, name = "") {
  const families = new Set();
  const accessibleServices = new Set();
  for (const service of new Set(profiles.map(profile => profile.service))) {
    try {
      await server.getPrimaryService(service);
      accessibleServices.add(service);
    } catch (error) {
      if (error.name !== "NotFoundError") throw error;
    }
  }
  for (const profile of profiles) {
    if (accessibleServices.has(profile.service)) {
      // Nordic UART alone does not identify a dive computer.
      if (profile.family === "deepblu-cosmiq" && !/^COSMIQ$/i.test(name)) continue;
      if (profile.family === "oceans-s1" && !/^S1/i.test(name)) continue;
      // Both Mares families use the same version-query router in the browser binding.
      families.add(profile.family === "mares-iconhd" ? "mares-genius" : profile.family);
    }
  }
  if (families.size === 0) {
    throw new Error("The selected device's download protocol is not implemented yet.");
  }
  if (families.size === 1) return families.values().next().value;
  if (accessibleServices.has(microchipService)
      && families.size === 2
      && families.has("mclean-extreme") && families.has("divesystem-idive")) {
    if (/^(DS|IX5M|RATIO-)[0-9]+$/i.test(name)) return "divesystem-idive";
    if (/^McLean Extreme$/i.test(name)) return "mclean-extreme";
  }
  throw new Error("The selected device's download protocol is ambiguous. Its Bluetooth services and advertised name do not identify one supported protocol.");
}
