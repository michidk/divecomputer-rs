//! Credit-controlled OSTC Bluetooth downloads with explicit record interpretation.
use super::{DownloadedIdentity, ParserContext, RawMetadata, emit};
use core::{future::poll_fn, pin::pin, task::Poll, time::Duration};
use divecomputer_core::{Error, Result, transport::PacketLink};
use divecomputer_protocol::{
    hw_ostc3::{
        self,
        ble::{CreditLink, CreditStream, Notification, RadioProfile},
    },
    registry::{BleProfile, BleRoles},
};
use divecomputer_transport::web::{WebBluetoothLink, WebClock};
use js_sys::{Array, Function};
use wasm_bindgen::prelude::*;
use web_sys::BluetoothDevice;

struct Radio {
    device: BluetoothDevice,
    profile: &'static BleProfile,
    credits: Option<WebBluetoothLink>,
    data: Option<WebBluetoothLink>,
}
impl Radio {
    fn roles(&self) -> Result<(&'static str, &'static str, &'static str, &'static str)> {
        match self.profile.roles {
            BleRoles::Credits {
                data_write,
                data_notify,
                credit_write,
                credit_notify,
            } => Ok((data_write, data_notify, credit_write, credit_notify)),
            _ => Err(Error::Unsupported(
                "OSTC requires credit-controlled GATT roles",
            )),
        }
    }
}
impl CreditLink for Radio {
    async fn subscribe_credits(&mut self, _profile: RadioProfile) -> Result<()> {
        let (_, _, write, notify) = self.roles()?;
        self.credits = Some(
            WebBluetoothLink::connect(&self.device, self.profile.service, write, notify).await?,
        );
        Ok(())
    }
    async fn subscribe_data(&mut self, _profile: RadioProfile) -> Result<()> {
        let (write, notify, _, _) = self.roles()?;
        self.data = Some(
            WebBluetoothLink::connect_without_response(
                &self.device,
                self.profile.service,
                write,
                notify,
            )
            .await?,
        );
        Ok(())
    }
    async fn grant_credits(&mut self, count: u8) -> Result<()> {
        self.credits
            .as_mut()
            .ok_or(Error::Unsupported("OSTC credits not subscribed"))?
            .send(&[count])
            .await
    }
    async fn write_data(&mut self, data: &[u8]) -> Result<()> {
        self.data
            .as_mut()
            .ok_or(Error::Unsupported("OSTC data not subscribed"))?
            .send(data)
            .await
    }
    async fn receive(&mut self, timeout: Duration) -> Result<Notification> {
        let credits = self
            .credits
            .as_mut()
            .ok_or(Error::Unsupported("OSTC credits not subscribed"))?;
        let data = self
            .data
            .as_mut()
            .ok_or(Error::Unsupported("OSTC data not subscribed"))?;
        let mut credit = pin!(credits.receive(timeout));
        let mut packet = pin!(data.receive(timeout));
        poll_fn(|cx| {
            if let Poll::Ready(result) = credit.as_mut().poll(cx) {
                return Poll::Ready(result.and_then(|bytes| match bytes.as_slice() {
                    [count] => Ok(Notification::Credits(*count)),
                    _ => Err(Error::Protocol(
                        "OSTC credit indication must contain one byte".into(),
                    )),
                }));
            }
            packet
                .as_mut()
                .poll(cx)
                .map(|result| result.map(Notification::Data))
        })
        .await
    }
}

/// Downloads over an OSTC Terminal I/O or u-blox credit-controlled radio.
/// `metadata` must select family `hw-ostc3` and an explicit generation in
/// `parserContext`, with the same interpretation options as serial downloads.
/// Each callback retains that context for interrupted-download backups.
///
/// # Errors
/// Invalid metadata/fingerprint, missing credit service, framing, transport or callback failure.
#[wasm_bindgen(js_name = downloadOstcDevice)]
pub async fn download_ostc_device(
    device: BluetoothDevice,
    metadata: JsValue,
    fingerprint: Option<Vec<u8>>,
    on_dive: Option<Function>,
) -> std::result::Result<JsValue, JsError> {
    let mut metadata: RawMetadata = serde_wasm_bindgen::from_value(metadata)?;
    if metadata.family != "hw-ostc3" {
        return Err(JsError::new("OSTC Bluetooth requires family hw-ostc3"));
    }
    let Some(ParserContext::Ostc {
        generation,
        pre_093_extra_subtract,
        ..
    }) = metadata.parser_context
    else {
        return Err(JsError::new(
            "OSTC Bluetooth requires explicit parserContext generation",
        ));
    };
    if fingerprint.as_ref().is_some_and(|value| value.len() != 5) {
        return Err(JsError::new("OSTC fingerprint must contain five bytes"));
    }
    let stream = connect(&device).await?;
    let mut session = hw_ostc3::Session::open(stream, WebClock, generation.wire()).await?;
    metadata.serial = Some(session.identity().serial.to_string());
    metadata.model_code = session.identity().model.map(u16::from);
    let dives = Array::new();
    let mut callback_error = None;
    let result = session
        .download(
            fingerprint.as_deref(),
            hw_ostc3::DownloadOptions {
                pre_093_extra_subtract,
                ..hw_ostc3::DownloadOptions::default()
            },
            |raw| {
                emit(
                    &raw,
                    &metadata,
                    &dives,
                    on_dive.as_ref(),
                    &mut callback_error,
                )
            },
        )
        .await;
    let closed = session.close().await;
    if let Some(error) = callback_error {
        return Err(JsError::new(&format!("onDive threw: {error:?}")));
    }
    result?;
    closed?;
    DownloadedIdentity {
        model: device.name().unwrap_or_else(|| "OSTC".into()),
        code: metadata.model_code,
        serial: metadata.serial,
        firmware: String::new(),
        cleanup_warning: None,
        parser_context: metadata.parser_context,
    }
    .result(
        "hw-ostc3",
        i16::try_from(js_sys::Date::new_0().get_utc_full_year())
            .map_err(|_| JsError::new("browser reference year outside supported range"))?,
        dives,
    )
}

async fn connect(device: &BluetoothDevice) -> Result<CreditStream<Radio>> {
    let server = device
        .gatt()
        .ok_or(Error::Unsupported("OSTC device has no GATT server"))?;
    let server = if server.connected() {
        server
    } else {
        server.connect().await.map_err(browser_error)?
    };
    for (index, profile) in divecomputer_protocol::registry::BLE_PROFILES
        .iter()
        .filter(|profile| profile.family.id() == "hw-ostc3")
        .enumerate()
    {
        match server.get_primary_service_with_str(profile.service).await {
            Ok(_) => {
                let radio = Radio {
                    device: device.clone(),
                    profile,
                    credits: None,
                    data: None,
                };
                return CreditStream::open(
                    radio,
                    if index == 0 {
                        RadioProfile::TerminalIo
                    } else {
                        RadioProfile::Ublox
                    },
                )
                .await;
            }
            Err(error) => {
                let name = js_sys::Reflect::get(&error, &"name".into())
                    .ok()
                    .and_then(|value| value.as_string());
                if name.as_deref() != Some("NotFoundError") {
                    server.disconnect();
                    return Err(browser_error(error));
                }
            }
        }
    }
    server.disconnect();
    Err(Error::Unsupported("no OSTC credit-controlled BLE service"))
}

fn browser_error(error: JsValue) -> Error {
    let message = match error.dyn_into::<js_sys::Error>() {
        Ok(error) => String::from(error.message()),
        Err(error) => error.as_string().unwrap_or_else(|| format!("{error:?}")),
    };
    Error::Transport(message)
}
