//! Native HID reports. See the shared USB HID transport specification.
use crate::hid::HidReports;
use core::{future::Future, pin::Pin, time::Duration};
use divecomputer_core::{Error, Result, transport::PacketLink};
use hidapi::{HidApi, HidDevice};
use std::{
    ffi::CString,
    sync::{Arc, Mutex},
};

type ReadTask = Pin<Box<dyn Future<Output = Result<Vec<u8>>> + Send>>;

/// One OS-enumerated HID interface. Paths identify the exact interface to open.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct HidDeviceInfo {
    /// Opaque OS device path, not a filesystem name on every platform.
    pub path: CString,
    /// USB vendor identifier.
    pub vendor_id: u16,
    /// USB product identifier.
    pub product_id: u16,
    /// OS interface number, or -1 when unavailable.
    pub interface_number: i32,
}

/// Native packet-preserving HID backend for Suunto EON and Uwatec Smart reports.
/// OS calls run on workers. Canceled receives retain their packet for the next call.
/// Failed or canceled writes poison the link; reconnect before reuse.
/// Reads have explicit millisecond timeouts. HIDAPI writes have no portable timeout,
/// so awaited close may wait for an outstanding OS write to finish.
pub struct NativeHid {
    worker: Worker<HidDevice>,
}
impl NativeHid {
    /// Enumerates HID interfaces without opening them. Filter by USB identity and
    /// interface before choosing an exact path; enumeration order is not stable.
    ///
    /// # Errors
    /// OS enumeration or permission failure.
    pub async fn devices() -> Result<Vec<HidDeviceInfo>> {
        blocking::unblock(|| {
            let api = HidApi::new().map_err(|error| hid_error(&error))?;
            Ok(api
                .device_list()
                .map(|device| HidDeviceInfo {
                    path: device.path().to_owned(),
                    vendor_id: device.vendor_id(),
                    product_id: device.product_id(),
                    interface_number: device.interface_number(),
                })
                .collect())
        })
        .await
    }
    /// Opens an exact OS HID interface with explicit report conventions.
    ///
    /// # Errors
    /// Missing device, OS permission or open failure.
    pub async fn open(path: CString, reports: HidReports) -> Result<Self> {
        let device = blocking::unblock(move || {
            HidApi::new()
                .map_err(|error| hid_error(&error))?
                .open_path(&path)
                .map_err(|error| hid_error(&error))
        })
        .await?;
        Ok(Self {
            worker: Worker::new(device, reports),
        })
    }
    /// Waits for retained I/O and releases the OS handle on a worker.
    ///
    /// # Errors
    /// Worker synchronization failure. Prior receive errors do not prevent close.
    pub async fn close(self) -> Result<()> {
        self.worker.close().await
    }
}
impl PacketLink for NativeHid {
    fn max_packet_len(&self) -> usize {
        self.worker.reports.output_size()
    }
    async fn send(&mut self, packet: &[u8]) -> Result<()> {
        self.worker.send(packet).await
    }
    async fn receive(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        self.worker.receive(timeout).await
    }
    async fn purge(&mut self) -> Result<()> {
        self.worker.purge().await
    }
}
trait Device: Send + 'static {
    fn write(&self, bytes: &[u8]) -> Result<usize>;
    fn read(&self, bytes: &mut [u8], timeout: i32) -> Result<usize>;
}
impl Device for HidDevice {
    fn write(&self, bytes: &[u8]) -> Result<usize> {
        self.write(bytes).map_err(|error| hid_error(&error))
    }
    fn read(&self, bytes: &mut [u8], timeout: i32) -> Result<usize> {
        self.read_timeout(bytes, timeout)
            .map_err(|error| hid_error(&error))
    }
}
fn hid_error(error: &hidapi::HidError) -> Error {
    Error::Transport(error.to_string())
}
struct Worker<D> {
    device: Arc<Mutex<Option<D>>>,
    reports: HidReports,
    read: Option<ReadTask>,
    poisoned: bool,
}
impl<D: Device> Worker<D> {
    fn new(device: D, reports: HidReports) -> Self {
        Self {
            device: Arc::new(Mutex::new(Some(device))),
            reports,
            read: None,
            poisoned: false,
        }
    }
    fn ready(&self) -> Result<()> {
        if self.poisoned {
            Err(Error::Transport(
                "HID operation failed or was interrupted; reconnect".into(),
            ))
        } else {
            Ok(())
        }
    }
    async fn operation<T: Send + 'static>(
        &self,
        action: impl FnOnce(&D) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let device = Arc::clone(&self.device);
        blocking::unblock(move || {
            let guard = device
                .lock()
                .map_err(|_| Error::Transport("HID worker lock poisoned".into()))?;
            action(guard.as_ref().ok_or(Error::Disconnected)?)
        })
        .await
    }
    async fn send(&mut self, packet: &[u8]) -> Result<()> {
        self.ready()?;
        if packet.len() != self.reports.output_size() {
            return Err(Error::Protocol(
                "HID output report has an unexpected length".into(),
            ));
        }
        let bytes = match self.reports {
            HidReports::Suunto if packet.first() == Some(&0x3f) => packet.to_vec(),
            HidReports::Suunto => {
                return Err(Error::Protocol("HID output report ID mismatch".into()));
            }
            HidReports::Uwatec => std::iter::once(0).chain(packet.iter().copied()).collect(),
        };
        self.poisoned = true;
        self.operation(move |device| {
            let count = device.write(&bytes)?;
            if count != bytes.len() {
                return Err(Error::Protocol("short HID write".into()));
            }
            Ok(())
        })
        .await?;
        self.poisoned = false;
        Ok(())
    }
    async fn receive(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        self.ready()?;
        if self.read.is_none() {
            let timeout = timeout_millis(timeout)?;
            let device = Arc::clone(&self.device);
            let reports = self.reports;
            self.read = Some(Box::pin(blocking::unblock(move || {
                let guard = device
                    .lock()
                    .map_err(|_| Error::Transport("HID worker lock poisoned".into()))?;
                read_report(guard.as_ref().ok_or(Error::Disconnected)?, reports, timeout)
            })));
        }
        let result = self.read.as_mut().ok_or(Error::Disconnected)?.await;
        self.read = None;
        if result
            .as_ref()
            .is_err_and(|error| !matches!(error, Error::Timeout))
        {
            self.poisoned = true;
        }
        result
    }
    async fn purge(&mut self) -> Result<()> {
        self.ready()?;
        if let Some(read) = self.read.as_mut() {
            let _ = read.await;
        }
        self.read = None;
        self.poisoned = true;
        let reports = self.reports;
        self.operation(move |device| {
            for _ in 0..256 {
                match read_report(device, reports, 0) {
                    Ok(_) => {}
                    Err(Error::Timeout) => return Ok(()),
                    Err(error) => return Err(error),
                }
            }
            Err(Error::Protocol("HID purge exceeded 256 reports".into()))
        })
        .await?;
        self.poisoned = false;
        Ok(())
    }
    async fn close(mut self) -> Result<()> {
        if let Some(read) = self.read.take() {
            let _ = read.await;
        }
        let device = Arc::clone(&self.device);
        blocking::unblock(move || {
            let mut guard = device
                .lock()
                .map_err(|_| Error::Transport("HID worker lock poisoned".into()))?;
            drop(guard.take());
            Ok(())
        })
        .await
    }
}
fn timeout_millis(timeout: Duration) -> Result<i32> {
    let millis = timeout.as_nanos().div_ceil(1_000_000);
    i32::try_from(millis)
        .map_err(|_| Error::Unsupported("HID read timeout exceeds i32 milliseconds"))
}
fn read_report(device: &impl Device, reports: HidReports, timeout: i32) -> Result<Vec<u8>> {
    // One extra byte detects oversized reports instead of silently truncating them.
    let mut buffer = [0; 65];
    let count = device.read(&mut buffer, timeout)?;
    if count == 0 {
        return Err(Error::Timeout);
    }
    let packet = buffer
        .get(..count)
        .ok_or_else(|| Error::Protocol("HID read exceeds capacity".into()))?;
    if count != 64 || (matches!(reports, HidReports::Suunto) && packet.first() != Some(&0x3f)) {
        return Err(Error::Protocol(
            "HID input report length or ID mismatch".into(),
        ));
    }
    Ok(packet.to_vec())
}

#[cfg(test)]
mod tests;
