import { expect, test } from "bun:test";
import { connectGatt } from "../www/bluetooth-connection.js";

test("reuses an existing GATT connection without another connect call", async () => {
  let calls = 0;
  const gatt = { connected: true, connect() { calls++; throw new Error("unexpected connect"); } };
  expect(await connectGatt({ gatt })).toBe(gatt);
  expect(calls).toBe(0);
});

test("retries transient connection failures before any protocol work", async () => {
  let calls = 0;
  const stages = [];
  const server = { connected: true };
  const device = { gatt: { connected: false, async connect() {
    calls++;
    if (calls < 3) throw new DOMException("Connection attempt failed.", "NetworkError");
    return server;
  } } };
  expect(await connectGatt(device, (stage) => stages.push(stage), async () => {})).toBe(server);
  expect(calls).toBe(3);
  expect(stages).toHaveLength(3);
  expect(stages[2]).toContain("3/3");
});

test("connection retries are bounded and permission errors are not retried", async () => {
  for (const name of ["NetworkError", "SecurityError", "NotAllowedError"]) {
    let calls = 0;
    const error = new DOMException("Connection attempt failed.", name);
    const device = { gatt: { connected: false, async connect() { calls++; throw error; } } };
    await expect(connectGatt(device, () => {}, async () => {})).rejects.toBe(error);
    expect(calls).toBe(name === "NetworkError" ? 3 : 1);
  }
});
