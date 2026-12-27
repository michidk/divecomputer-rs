//! Oceans S1 text commands and XMODEM over its vendor-app UART mapping.
use super::{DownloadedIdentity, RawMetadata, emit};
use divecomputer::protocol::oceans_s1::Session;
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
    if fingerprint.is_some_and(|value| value.len() != 8) {
        return Err(JsError::new(
            "Oceans S1 fingerprint must contain eight bytes",
        ));
    }
    let profile = divecomputer::protocol::registry::BLE_PROFILES
        .iter()
        .find(|profile| profile.family.id() == "oceans-s1")
        .ok_or_else(|| JsError::new("Oceans S1 GATT profile missing"))?;
    let link = super::connect_profile(device, profile).await?;
    let mut session = Session::connect(link, 16_777_216).await?;
    let firmware = session.version().await?;
    let metadata = RawMetadata {
        family: "oceans-s1".into(),
        model_code: None,
        serial: None,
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
        model: "Oceans S1".into(),
        code: None,
        serial: None,
        firmware,
        cleanup_warning: None,
        parser_context: None,
    })
}
