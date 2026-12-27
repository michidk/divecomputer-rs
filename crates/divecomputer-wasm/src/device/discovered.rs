//! BLE sessions whose characteristic roles are discovered by GATT properties.
use super::{DownloadedIdentity, RawMetadata, emit};
use divecomputer::protocol::seac_screen::{BleStream, Carriage, Screen};
use divecomputer::transport::web::WebClock;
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
    if fingerprint.is_some_and(|value| value.len() != 4) {
        return Err(JsError::new("Seac fingerprint must contain four bytes"));
    }
    let profile = divecomputer::protocol::registry::BLE_PROFILES
        .iter()
        .find(|profile| profile.family.id() == family)
        .ok_or_else(|| JsError::new("Missing registered GATT carriage"))?;
    let link = super::connect_profile(device, profile).await?;
    let mut session = Screen::connect(BleStream::new(link), WebClock, Carriage::Ble).await?;
    let identity = session.identify().await?;
    if identity.model != 16 {
        return Err(JsError::new(
            "Seac BLE service requires Tablet model identity",
        ));
    }
    let metadata = RawMetadata {
        family: family.into(),
        model_code: Some(
            u16::try_from(identity.model).map_err(|_| JsError::new("Seac model range"))?,
        ),
        serial: Some(identity.serial.to_string()),
        reference_year: None,
        parser_context: None,
    };
    let result = session
        .download(
            fingerprint,
            || false,
            |raw| emit(&raw, &metadata, dives, callback, callback_error),
        )
        .await;
    let _ = session.into_inner();
    result?;
    Ok(DownloadedIdentity {
        model: device.name().unwrap_or_else(|| "Seac Tablet".into()),
        code: metadata.model_code,
        serial: metadata.serial,
        firmware: identity.firmware.to_string(),
        cleanup_warning: None,
        parser_context: None,
    })
}
