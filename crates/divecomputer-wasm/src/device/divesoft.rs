//! Divesoft BLE framing with preserved version identity and opaque fingerprints.
use super::metadata::files::{DivesoftRoute, PointTail, divesoft_version};
use super::{DownloadedIdentity, ParserContext, RawMetadata, emit};
use divecomputer::protocol::divesoft_freedom::Session;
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
    super::check_fingerprint(
        fingerprint,
        20,
        "Divesoft BLE fingerprint must contain twenty bytes",
    )?;
    let profile = divecomputer::protocol::registry::BLE_PROFILES
        .iter()
        .find(|profile| profile.family.id() == "divesoft-freedom")
        .ok_or_else(|| JsError::new("Missing Divesoft GATT carriage"))?;
    let link = super::connect_profile(device, profile).await?;
    let mut session = Session::connect(link, "divecomputer-rs", 16 * 1024 * 1024).await?;
    let version: [u8; 26] = session
        .version()
        .await?
        .try_into()
        .map_err(|_| JsError::new("Divesoft version length"))?;
    let (model, _, firmware) = divesoft_version(&version)?;
    let context = ParserContext::Divesoft {
        tail: PointTail::Preserve,
        route: DivesoftRoute::Ble { version },
    };
    let metadata = RawMetadata {
        family: "divesoft-freedom".into(),
        model_code: Some(model),
        serial: None,
        reference_year: None,
        parser_context: Some(context),
    };
    let result = session
        .download(
            4096,
            fingerprint,
            || false,
            |raw| emit(&raw, &metadata, dives, callback, callback_error),
        )
        .await;
    let _ = session.into_inner();
    result?;
    Ok(DownloadedIdentity {
        model: device
            .name()
            .unwrap_or_else(|| "Divesoft Freedom / Liberty".into()),
        code: Some(model),
        serial: None,
        firmware,
        cleanup_warning: None,
        parser_context: Some(context),
    })
}
