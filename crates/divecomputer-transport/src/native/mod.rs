//! Native backends using permissively licensed OS adapters and worker-based I/O.
//! BLE requires Tokio with I/O and time enabled. Serial operations run on the `blocking`
//! worker pool, including when a caller polls them from a single-threaded executor.
#[cfg(all(feature = "ble-native", target_os = "linux"))]
mod ble;
#[cfg(all(feature = "ble-native", target_os = "linux"))]
pub use ble::{BleDeviceInfo, NativeBle, NativeBleChannel};
#[cfg(feature = "ble-native")]
mod ble_shared;
#[cfg(feature = "ble-native")]
pub use ble_shared::{BleChannelConfig, BleUartCharacteristics, BleWriteMode};
#[cfg(all(
    feature = "ble-native",
    any(target_os = "windows", target_os = "macos")
))]
mod ble_desktop;
#[cfg(all(
    feature = "ble-native",
    any(target_os = "windows", target_os = "macos")
))]
pub use ble_desktop::{BleDeviceInfo, NativeBle, NativeBleChannel};
#[cfg(feature = "hid-native")]
mod hid;
#[cfg(feature = "serial-native")]
mod serial;
#[cfg(feature = "usb-native")]
mod usb;
use core::time::Duration;
use divecomputer_core::{
    Result,
    transport::{Clock, MonotonicClock},
};
#[cfg(feature = "hid-native")]
pub use hid::{HidDeviceInfo, NativeHid};
#[cfg(feature = "serial-native")]
pub use serial::NativeSerial;
#[cfg(feature = "usb-native")]
pub use usb::{NativeUsbBulk, UsbDeviceInfo};

/// Runtime-independent timer backed by a sleeping worker thread.
#[derive(Clone, Copy, Debug, Default)]
pub struct NativeClock;
impl Clock for NativeClock {
    async fn sleep(&self, duration: Duration) {
        blocking::unblock(move || std::thread::sleep(duration)).await;
    }
}

impl MonotonicClock for NativeClock {
    fn now(&self) -> Result<Duration> {
        static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        Ok(EPOCH.get_or_init(std::time::Instant::now).elapsed())
    }
}

#[cfg(all(
    feature = "rfcomm-native",
    any(target_os = "linux", target_os = "windows")
))]
mod rfcomm;
#[cfg(all(
    feature = "rfcomm-native",
    any(target_os = "linux", target_os = "windows")
))]
pub use rfcomm::{BluetoothAddress, NativeRfcomm, RfcommChannel};
