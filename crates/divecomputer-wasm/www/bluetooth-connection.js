// Retry only initial GATT connection failures. Device commands are never replayed.
export async function connectGatt(device, progress = () => {}, wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms))) {
  const server = device.gatt;
  if (!server) throw new Error("The selected device has no Bluetooth GATT server.");
  if (server.connected) return server;
  for (let attempt = 1; attempt <= 3; attempt++) {
    progress(`Connecting to ${device.name || "dive computer"} (${attempt}/3)…`);
    try {
      return await server.connect();
    } catch (error) {
      if (error.name !== "NetworkError" || attempt === 3) throw error;
      await wait(500 * attempt);
    }
  }
}
