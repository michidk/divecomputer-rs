//! Credit-controlled OSTC Bluetooth downloads with explicit record interpretation.
use super::{DownloadedIdentity, ParserContext, RawMetadata, emit};
use divecomputer::protocol::{
    hw_ostc3::{
        self,
        ble::{CreditStream, SubscribedChannels},
    },
    registry::BleRoles,
};
use divecomputer::transport::web::{WebBluetoothLink, WebClock};
use divecomputer::{Error, Result};
use js_sys::{Array, Function};
use wasm_bindgen::prelude::*;
use web_sys::BluetoothDevice;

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
            hw_ostc3::DownloadOptions {
                pre_093_extra_subtract,
                ..hw_ostc3::DownloadOptions::default()
            },
            fingerprint.as_deref(),
            || false,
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

async fn connect(
    device: &BluetoothDevice,
) -> Result<CreditStream<SubscribedChannels<WebBluetoothLink, WebBluetoothLink>>> {
    let server = device
        .gatt()
        .ok_or(Error::Unsupported("OSTC device has no GATT server"))?;
    let server = if server.connected() {
        server
    } else {
        server.connect().await.map_err(browser_error)?
    };
    for profile in divecomputer::protocol::registry::BLE_PROFILES
        .iter()
        .filter(|profile| profile.family.id() == "hw-ostc3")
    {
        match server.get_primary_service_with_str(profile.service).await {
            Ok(_) => {
                let BleRoles::Credits {
                    data_write,
                    data_notify,
                    credit_write,
                    credit_notify,
                } = profile.roles
                else {
                    server.disconnect();
                    return Err(Error::Unsupported(
                        "OSTC requires credit-controlled GATT roles",
                    ));
                };
                let credits =
                    WebBluetoothLink::connect(device, profile.service, credit_write, credit_notify)
                        .await?;
                let data = WebBluetoothLink::connect_without_response(
                    device,
                    profile.service,
                    data_write,
                    data_notify,
                )
                .await?;
                return CreditStream::from_subscribed_channels(credits, data).await;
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
