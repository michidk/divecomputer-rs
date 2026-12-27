//! Captured Deep Six GATT route over length-delimited notification bytes.
use super::{DownloadedIdentity, RawMetadata, emit};
use divecomputer::protocol::deepsix_excursion::{Excursion, FrameLink};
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
    if fingerprint.is_some_and(|value| value.len() != 6) {
        return Err(JsError::new("Deep Six fingerprint must contain six bytes"));
    }
    let profile = divecomputer::protocol::registry::BLE_PROFILES
        .iter()
        .find(|profile| profile.family.id() == "deepsix-excursion")
        .ok_or_else(|| JsError::new("Missing Deep Six GATT carriage"))?;
    let link = super::connect_profile(device, profile).await?;
    let frames = FrameLink::new(PacketStream::new(link), WebClock);
    let mut session = Excursion::connect(frames, WebClock, 16_777_216).await?;
    let identity = session.identify().await?;
    let serial = core::str::from_utf8(
        identity
            .serial
            .get(3..12)
            .ok_or_else(|| JsError::new("Deep Six serial response length"))?,
    )
    .map_err(|_| JsError::new("Deep Six serial is not ASCII"))?
    .to_owned();
    let firmware = core::str::from_utf8(&identity.software)
        .map_err(|_| JsError::new("Deep Six software version is not UTF-8"))?
        .to_owned();
    let metadata = RawMetadata {
        family: "deepsix-excursion".into(),
        model_code: None,
        serial: Some(serial),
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
        model: device.name().unwrap_or_else(|| "Deep Six Excursion".into()),
        code: None,
        serial: metadata.serial,
        firmware,
        cleanup_warning: None,
        parser_context: None,
    })
}
