//! WebHID reports for the Suunto EON and Uwatec Smart carriages.
use std::{cell::RefCell, collections::VecDeque, rc::Rc, time::Duration};

use divecomputer_core::{Error, Result, transport::PacketLink};
use js_sys::{Array, Function, Promise, Uint8Array};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use web_sys::{HidDevice, HidInputReportEvent};

use super::{clock::sleep, js_error};

const MAX_QUEUED_REPORTS: usize = 256;

/// Report-ID conventions from the USB HID transport specification.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum HidReports {
    /// Numbered report 3F, 64 wire bytes including its ID in both directions.
    Suunto,
    /// Unnumbered reports, 32 output bytes and 64 input bytes, excluding API ID zero.
    Uwatec,
}
impl HidReports {
    fn report_id(self) -> u8 {
        match self {
            Self::Suunto => 0x3f,
            Self::Uwatec => 0,
        }
    }
    fn output_size(self) -> usize {
        match self {
            Self::Suunto => 64,
            Self::Uwatec => 32,
        }
    }
    fn input_size(self) -> usize {
        match self {
            Self::Suunto => 63,
            Self::Uwatec => 64,
        }
    }
}
#[derive(Default)]
struct Inbox {
    reports: VecDeque<Vec<u8>>,
    error: Option<&'static str>,
    wake: Option<Function>,
}
impl Inbox {
    fn wake(&mut self) {
        if let Some(resolve) = self.wake.take() {
            let _ = resolve.call0(&JsValue::UNDEFINED);
        }
    }
    fn next(&mut self) -> Result<Option<Vec<u8>>> {
        if let Some(message) = self.error {
            return Err(Error::Protocol(message.into()));
        }
        Ok(self.reports.pop_front())
    }
}

/// Packet-preserving WebHID backend with bounded input buffering.
/// Obtain the device from `navigator.hid.requestDevice()` during a user gesture.
/// Call `close().await` to release the device, including after protocol errors.
/// Dropping detaches the listener, but cannot await the browser's close promise.
pub struct WebHidLink {
    device: HidDevice,
    reports: HidReports,
    inbox: Rc<RefCell<Inbox>>,
    listener: Closure<dyn FnMut(HidInputReportEvent)>,
}
impl WebHidLink {
    /// Opens an unclaimed HID device and subscribes before any protocol writes.
    ///
    /// # Errors
    /// Rejects an already open device and browser permission or subscription failures.
    pub async fn open(device: HidDevice, reports: HidReports) -> Result<Self> {
        if device.opened() {
            return Err(Error::Transport("HID device is already open".into()));
        }
        device.open().await.map_err(js_error)?;
        let inbox = Rc::new(RefCell::new(Inbox::default()));
        let listener = Closure::<dyn FnMut(HidInputReportEvent)>::new({
            let inbox = Rc::clone(&inbox);
            move |event: HidInputReportEvent| {
                if event.report_id() != reports.report_id() {
                    return;
                }
                let mut inbox = inbox.borrow_mut();
                let value = event.data();
                let length = value.byte_length();
                if length != reports.input_size() {
                    inbox.error = Some("HID input report has an unexpected length");
                } else if inbox.reports.len() >= MAX_QUEUED_REPORTS {
                    inbox.error = Some("HID input queue overflow");
                } else if let (Ok(offset), Ok(length)) =
                    (u32::try_from(value.byte_offset()), u32::try_from(length))
                {
                    let mut packet = Vec::with_capacity(64);
                    if matches!(reports, HidReports::Suunto) {
                        packet.push(reports.report_id());
                    }
                    packet.extend_from_slice(
                        &Uint8Array::new_with_byte_offset_and_length(
                            &value.buffer(),
                            offset,
                            length,
                        )
                        .to_vec(),
                    );
                    inbox.reports.push_back(packet);
                } else {
                    inbox.error = Some("HID input view range");
                }
                inbox.wake();
            }
        });
        if let Err(error) = device
            .add_event_listener_with_callback("inputreport", listener.as_ref().unchecked_ref())
        {
            let _ = device.close().await;
            return Err(js_error(error));
        }
        Ok(Self {
            device,
            reports,
            inbox,
            listener,
        })
    }
    /// Detaches input events and awaits device release. Safe to retry.
    ///
    /// # Errors
    /// Propagates listener removal and browser close errors after attempting both.
    pub async fn close(&mut self) -> Result<()> {
        let detached = self.detach();
        let closed = if self.device.opened() {
            self.device.close().await.map_err(js_error).map(|_| ())
        } else {
            Ok(())
        };
        self.inbox.borrow_mut().reports.clear();
        detached?;
        closed
    }
    fn detach(&self) -> Result<()> {
        self.device
            .remove_event_listener_with_callback(
                "inputreport",
                self.listener.as_ref().unchecked_ref(),
            )
            .map_err(js_error)
    }
}
impl PacketLink for WebHidLink {
    fn max_packet_len(&self) -> usize {
        self.reports.output_size()
    }
    async fn send(&mut self, packet: &[u8]) -> Result<()> {
        if packet.len() != self.reports.output_size() {
            return Err(Error::Protocol(
                "HID output report has an unexpected length".into(),
            ));
        }
        let payload = if matches!(self.reports, HidReports::Suunto) {
            if packet.first() != Some(&self.reports.report_id()) {
                return Err(Error::Protocol("HID output report ID mismatch".into()));
            }
            packet
                .get(1..)
                .ok_or_else(|| Error::Protocol("HID report ID missing".into()))?
        } else {
            packet
        };
        self.device
            .send_report_with_u8_array(self.reports.report_id(), &Uint8Array::from(payload))
            .map_err(js_error)?
            .await
            .map_err(js_error)?;
        Ok(())
    }
    async fn receive(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        if let Some(packet) = self.inbox.borrow_mut().next()? {
            return Ok(packet);
        }
        if !self.device.opened() {
            return Err(Error::Disconnected);
        }
        let notified = Promise::new(&mut |resolve, _| {
            self.inbox.borrow_mut().wake = Some(resolve);
        });
        let _ = Promise::race(&Array::of2(&notified, &sleep(timeout))).await;
        let mut inbox = self.inbox.borrow_mut();
        inbox.wake = None;
        inbox.next()?.ok_or(Error::Timeout)
    }
    fn purge(&mut self) -> impl Future<Output = Result<()>> {
        let mut inbox = self.inbox.borrow_mut();
        let result = if let Some(message) = inbox.error {
            Err(Error::Protocol(message.into()))
        } else {
            inbox.reports.clear();
            Ok(())
        };
        core::future::ready(result)
    }
}
impl Drop for WebHidLink {
    fn drop(&mut self) {
        let _ = self.detach();
    }
}
