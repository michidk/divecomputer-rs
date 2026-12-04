//! Native backends using permissively licensed OS adapters and worker-based I/O.
//! No application executor is required. Serial operations run on the `blocking`
//! worker pool, including when a caller polls them from a single-threaded executor.
mod serial;
use core::time::Duration;
use divecomputer_core::transport::Clock;
pub use serial::NativeSerial;

/// Runtime-independent timer backed by a sleeping worker thread.
#[derive(Clone, Copy, Debug, Default)]
pub struct NativeClock;
impl Clock for NativeClock {
    async fn sleep(&self, duration: Duration) {
        blocking::unblock(move || std::thread::sleep(duration)).await;
    }
}
