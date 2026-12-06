import {expect,test} from "bun:test";
import {diveComputerFilters} from "../www/bluetooth-discovery.js";
test("registered services include numeric-name Halcyon devices in the chooser", () => {
  const service = "00000001-8c3b-4f2c-a59e-8c08224f3253";
  const profiles = [{family:"halcyon-symbios",service}];
  const filters = diveComputerFilters("test-shearwater-service",profiles);
  expect(filters).toContainEqual({services:[service]});
  const name = "1234071234";
  expect(filters.some((filter) => filter.namePrefix ? name.startsWith(filter.namePrefix) : filter.services?.includes(service))).toBe(true);
});

test("generic Nordic UART is not a standalone dive-computer chooser filter", () => {
  const service="6e400001-b5a3-f393-e0a9-e50e24dcca9e";
  const filters=diveComputerFilters("test-shearwater-service",[{family:"deepblu-cosmiq",service}]);
  expect(filters.some(filter=>filter.services?.includes(service))).toBe(false);
  expect(filters).toContainEqual({namePrefix:"COSMIQ"});
});
