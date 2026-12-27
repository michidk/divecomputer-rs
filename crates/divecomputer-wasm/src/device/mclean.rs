//! Experimental Microchip UART carriage for the existing `McLean` stream session.
use super::{DownloadedIdentity, RawMetadata, emit};
use divecomputer::protocol::mclean_extreme::Session;
use divecomputer::transport::PacketStream;
use divecomputer::transport::web::WebClock;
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
    if fingerprint.is_some_and(|value| value.len() != 4) {
        return Err(JsError::new("McLean fingerprint must contain four bytes"));
    }
    let profile = divecomputer::protocol::registry::BLE_PROFILES
        .iter()
        .find(|profile| profile.family.id() == "mclean-extreme")
        .ok_or_else(|| JsError::new("McLean GATT profile missing"))?;
    let link = super::connect_profile(device, profile).await?;
    let mut session = Session::connect(PacketStream::new(link), WebClock).await?;
    let metadata = RawMetadata {
        family: "mclean-extreme".into(),
        model_code: None,
        serial: None,
        reference_year: None,
        parser_context: None,
    };
    let mut firmware = String::new();
    let result = async {
        firmware = session.identify().await?.firmware.to_string();
        session
            .download(
                fingerprint,
                || false,
                |raw| emit(&raw, &metadata, dives, callback, callback_error),
            )
            .await
    }
    .await;
    let closed = session.close().await;
    result?;
    closed?;
    Ok(DownloadedIdentity {
        model: "McLean Extreme".into(),
        code: None,
        serial: None,
        firmware,
        cleanup_warning: None,
        parser_context: None,
    })
}
