//! Browser carriages for Ratio UART and Uwatec packet sessions.
use super::{DownloadedIdentity, ParserContext, RawMetadata, emit};
use divecomputer_protocol::{divesystem_idive as idive, uwatec_smart as smart};
use divecomputer_transport::web::{WebBluetoothLink, WebClock};
use js_sys::{Array, Function};
use wasm_bindgen::prelude::*;
use web_sys::BluetoothDevice;

pub(super) async fn download(
    device: &BluetoothDevice,
    family: &str,
    fingerprint: Option<&[u8]>,
    dives: &Array,
    callback: Option<&Function>,
    callback_error: &mut Option<JsValue>,
) -> Result<DownloadedIdentity, JsError> {
    let profile = divecomputer_protocol::registry::BLE_PROFILES
        .iter()
        .find(|profile| profile.family.id() == family)
        .ok_or_else(|| JsError::new("Missing registered GATT carriage"))?;
    let link =
        WebBluetoothLink::connect(device, profile.service, profile.write, profile.notify).await?;
    match family {
        "divesystem-idive" => {
            download_idive(link, device, fingerprint, dives, callback, callback_error).await
        }
        "uwatec-smart" => {
            download_uwatec(link, device, fingerprint, dives, callback, callback_error).await
        }
        _ => Err(JsError::new("No browser driver for the selected family")),
    }
}

async fn download_idive(
    link: WebBluetoothLink,
    device: &BluetoothDevice,
    fingerprint: Option<&[u8]>,
    dives: &Array,
    callback: Option<&Function>,
    callback_error: &mut Option<JsValue>,
) -> Result<DownloadedIdentity, JsError> {
    // Every documented BLE model uses the iX3M command set. Identification
    // verifies the actual model and firmware before any log requests.
    let mut session = idive::Session::new(
        idive::UartLink::new(link),
        WebClock,
        idive::CommandSet::IX3m,
    );
    let identity = session.identify().await?;
    let metadata = RawMetadata {
        family: "divesystem-idive".into(),
        model_code: Some(identity.model),
        serial: Some(identity.serial.to_string()),
        reference_year: None,
        parser_context: Some(ParserContext::Idive {
            firmware: identity.firmware,
        }),
    };
    let result = session
        .download(fingerprint, |raw| {
            emit(&raw, &metadata, dives, callback, callback_error)
        })
        .await;
    let _ = session.close();
    result?;
    Ok(DownloadedIdentity {
        model: device.name().unwrap_or_else(|| "Ratio".into()),
        code: metadata.model_code,
        serial: metadata.serial,
        firmware: identity.firmware.to_string(),
        cleanup_warning: None,
        parser_context: metadata.parser_context,
    })
}

async fn download_uwatec(
    link: WebBluetoothLink,
    device: &BluetoothDevice,
    fingerprint: Option<&[u8]>,
    dives: &Array,
    callback: Option<&Function>,
    callback_error: &mut Option<JsValue>,
) -> Result<DownloadedIdentity, JsError> {
    let since = fingerprint
        .map(|bytes| <[u8; 4]>::try_from(bytes).map(u32::from_le_bytes))
        .transpose()
        .map_err(|_| JsError::new("Uwatec fingerprint must contain four bytes"))?
        .unwrap_or(0);
    let mut session = smart::Session::new(smart::Packets::new(link, smart::PacketRoute::Ble));
    let identity = session.identify(&WebClock, smart::Handshake::Skip).await?;
    let host_unix_millis = js_sys::Date::now()
        .to_string()
        .parse::<i64>()
        .map_err(|_| JsError::new("Browser clock is outside supported integer milliseconds"))?;
    let metadata = RawMetadata {
        family: "uwatec-smart".into(),
        model_code: Some(u16::from(identity.model.code())),
        serial: Some(identity.serial.to_string()),
        reference_year: None,
        parser_context: Some(ParserContext::Uwatec {
            serial_handshake: None,
            device_ticks: identity.clock_ticks,
            host_unix_millis,
        }),
    };
    let result = session.download(since, 16 * 1024 * 1024).await;
    let _ = session.close();
    for raw in result? {
        if emit(&raw, &metadata, dives, callback, callback_error).is_break() {
            break;
        }
    }
    Ok(DownloadedIdentity {
        model: device.name().unwrap_or_else(|| "Scubapro / Uwatec".into()),
        code: metadata.model_code,
        serial: metadata.serial,
        firmware: String::new(),
        cleanup_warning: None,
        parser_context: metadata.parser_context,
    })
}
