//! COSMIQ ASCII sessions over discovered roles in the registered BLE service.
use super::{DownloadedIdentity, RawMetadata, emit};
use divecomputer::protocol::deepblu_cosmiq::{FINGERPRINT_SIZE, Session};
use divecomputer::transport::PacketStream;
use js_sys::{Array, Function};
use wasm_bindgen::prelude::*;
use web_sys::BluetoothDevice;

pub(super) async fn download(
    device: &BluetoothDevice,
    fingerprint: Option<&[u8]>,
    dives: &Array,
    callback: Option<&Function>,
    callback_error: &mut Option<JsValue>,
) -> Result<DownloadedIdentity, JsError> {
    if fingerprint.is_some_and(|value| value.len() != FINGERPRINT_SIZE) {
        return Err(JsError::new("COSMIQ fingerprint must contain six bytes"));
    }
    let profile = divecomputer::protocol::registry::BLE_PROFILES
        .iter()
        .find(|profile| profile.family.id() == "deepblu-cosmiq")
        .ok_or_else(|| JsError::new("COSMIQ GATT profile missing"))?;
    let link = super::connect_profile(device, profile).await?;
    let mut session = Session::new(PacketStream::new(link));
    let identity = session.identify().await?;
    let metadata = RawMetadata {
        family: "deepblu-cosmiq".into(),
        model_code: None,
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
    drop(session.into_inner());
    result?;
    Ok(DownloadedIdentity {
        model: "Deepblu COSMIQ+".into(),
        code: None,
        serial: metadata.serial,
        firmware: identity.firmware.to_string(),
        cleanup_warning: None,
        parser_context: None,
    })
}
