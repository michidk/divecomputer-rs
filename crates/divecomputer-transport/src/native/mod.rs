//! Native backends using permissively licensed OS adapters and worker-based I/O.
//! No application executor is required. Serial operations run on the `blocking`
//! worker pool, including when a caller polls them from a single-threaded executor.
#[cfg(all(feature = "ble-native", target_os = "linux"))]
mod ble;
#[cfg(all(feature = "ble-native", target_os = "linux"))]
pub use ble::{BleDeviceInfo, BleWriteMode, NativeBle};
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
