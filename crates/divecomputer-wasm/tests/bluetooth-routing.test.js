import { expect, test } from "bun:test";
import { resolveBluetoothFamily } from "../www/bluetooth-routing.js";

const sharedService = "49535343-fe7d-4ae5-8fa9-9fafd205e455";
const sharedProfiles = [
  { family: "mclean-extreme", service: sharedService },
  { family: "divesystem-idive", service: sharedService },
];

function fakeGatt(services) {
  const calls = [];
  return {
    calls,
    async getPrimaryService(service) {
      calls.push(service);
      if (!services.includes(service)) throw new DOMException("Missing service", "NotFoundError");
      return { uuid: service };
    },
  };
}

test("shared Microchip service resolves documented device names independently of profile order", async () => {
  for (const profiles of [sharedProfiles, [...sharedProfiles].reverse()]) {
    for (const name of ["IX5M1234", "RATIO-5678", "ds123", "ratio-001"]) {
      const server = fakeGatt([sharedService]);
      expect(await resolveBluetoothFamily(server, profiles, name)).toBe("divesystem-idive");
      expect(server.calls).toEqual([sharedService]);
    }
    for (const name of ["McLean Extreme", "mclean extreme", "MCLEAN EXTREME"]) {
      expect(await resolveBluetoothFamily(fakeGatt([sharedService]), profiles, name)).toBe("mclean-extreme");
    }
  }
});

test("unknown or malformed names cannot select an ambiguous shared service", async () => {
  for (const name of [undefined, "", "Unknown", "RATIO-", "RATIO-123suffix", "IX3M123", "McLean Extreme 2"]) {
    await expect(resolveBluetoothFamily(fakeGatt([sharedService]), sharedProfiles, name)).rejects.toThrow("ambiguous");
  }
});

test("Mares shared service uses the existing version-based download route", async () => {
  const profiles = [
    { family: "mares-iconhd", service: "mares" },
    { family: "mares-genius", service: "mares" },
  ];
  for (const candidates of [profiles, [...profiles].reverse()]) {
    expect(await resolveBluetoothFamily(fakeGatt(["mares"]), candidates, "Mares bluelink pro")).toBe("mares-genius");
  }
});

test("unique routes preserve their family including OSTC metadata dispatch", async () => {
  const profiles = [
    ...sharedProfiles,
    { family: "hw-ostc3", service: "ostc" },
    { family: "shearwater", service: "shearwater" },
  ];
  for (const family of ["hw-ostc3", "shearwater"]) {
    const service = profiles.find(profile => profile.family === family).service;
    expect(await resolveBluetoothFamily(fakeGatt([service]), profiles, "Unknown")).toBe(family);
  }
});

test("multiple accessible Garmin service variants are one family", async () => {
  const profiles = ["garmin-a", "garmin-b"].map(service => ({ family: "garmin-descent", service }));
  expect(await resolveBluetoothFamily(fakeGatt(["garmin-a", "garmin-b"]), profiles)).toBe("garmin-descent");
});

test("unknown devices fail clearly and discovery permission failures propagate", async () => {
  await expect(resolveBluetoothFamily(fakeGatt([]), sharedProfiles)).rejects.toThrow("not implemented yet");
  const denied = new DOMException("Permission denied", "SecurityError");
  await expect(resolveBluetoothFamily({ async getPrimaryService() { throw denied; } }, sharedProfiles)).rejects.toBe(denied);
});

test("unrelated accessible protocols never select whichever profile comes first", async () => {
  const profiles = [
    { family: "shearwater", service: "shearwater" },
    { family: "hw-ostc3", service: "ostc" },
  ];
  for (const candidates of [profiles, [...profiles].reverse()]) {
    await expect(resolveBluetoothFamily(fakeGatt(["shearwater", "ostc"]), candidates)).rejects.toThrow("ambiguous");
  }
});

test("generic Nordic UART requires the documented COSMIQ name for automatic dispatch", async () => {
  const service = "6e400001-b5a3-f393-e0a9-e50e24dcca9e";
  const profiles = [{family:"deepblu-cosmiq",service}];
  for (const name of [undefined, "", "UART development board", "COSMIQ renamed"]) {
    await expect(resolveBluetoothFamily(fakeGatt([service]),profiles,name)).rejects.toThrow();
  }
  for (const name of ["COSMIQ", "cosmiq", "Cosmiq"]) {
    expect(await resolveBluetoothFamily(fakeGatt([service]),profiles,name)).toBe("deepblu-cosmiq");
  }
  const combined = [{family:"shearwater",service:"shearwater"},...profiles];
  expect(await resolveBluetoothFamily(fakeGatt([service,"shearwater"]),combined,"Perdix")).toBe("shearwater");
});

test("shared Nordic UART selects S1 or COSMIQ by documented names", async () => {
  const service = "6e400001-b5a3-f393-e0a9-e50e24dcca9e";
  const profiles = ["oceans-s1", "deepblu-cosmiq"].map(family => ({ family, service }));
  for (const candidates of [profiles, [...profiles].reverse()]) {
    for (const name of ["S1", "s1-1234", "S1234"]) {
      expect(await resolveBluetoothFamily(fakeGatt([service]), candidates, name)).toBe("oceans-s1");
    }
    expect(await resolveBluetoothFamily(fakeGatt([service]), candidates, "COSMIQ")).toBe("deepblu-cosmiq");
    for (const name of ["", "UART board", "Oceans", "COSMIQ renamed"]) {
      await expect(resolveBluetoothFamily(fakeGatt([service]), candidates, name)).rejects.toThrow("not implemented");
    }
    expect(await resolveBluetoothFamily(fakeGatt([service, "shearwater"]), [...candidates, {family: "shearwater", service: "shearwater"}], "Perdix")).toBe("shearwater");
  }
});
