//! Cressi BLE role discovery, characteristic identity and streaming raw backups.
use super::{DownloadedIdentity, ParserContext, RawMetadata, contexts, emit};
use divecomputer::protocol::cressi_goa::{BleSession, Identity};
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
        return Err(JsError::new("Cressi fingerprint must contain six bytes"));
    }
    let profile = divecomputer::protocol::registry::BLE_PROFILES
        .iter()
        .find(|profile| profile.family.id() == "cressi-goa")
        .ok_or_else(|| JsError::new("Missing Cressi GATT carriage"))?;
    let link = super::connect_profile(device, profile).await?;
    let mut identity_bytes = Vec::new();
    for (uuid, expected) in [
        ("6e400003-b5a3-f393-e0a9-e50e24dc10b8", 5),
        ("6e400004-b5a3-f393-e0a9-e50e24dc10b8", 2),
        ("6e400005-b5a3-f393-e0a9-e50e24dc10b8", 2),
    ] {
        let bytes = link
            .read_characteristic(profile.service, uuid, expected)
            .await?;
        if bytes.len() != expected {
            return Err(JsError::new("Cressi identity characteristic length"));
        }
        identity_bytes.extend(bytes);
    }
    let identity = Identity::parse(&identity_bytes)?;
    let model = identity.model_name()?.into();
    let firmware = identity.firmware.to_string();
    let metadata = RawMetadata {
        family: "cressi-goa".into(),
        model_code: Some(u16::from(identity.model)),
        serial: Some(identity.serial.to_string()),
        reference_year: None,
        parser_context: Some(ParserContext::Goa {
            identity: contexts::goa_identity(&identity)?,
        }),
    };
    let mut session = BleSession::new(link, WebClock, identity);
    let result = session
        .download(
            fingerprint,
            || false,
            |record| {
                emit(
                    &contexts::goa_backup(record),
                    &metadata,
                    dives,
                    callback,
                    callback_error,
                )
            },
        )
        .await;
    let _ = session.into_inner();
    result?;
    Ok(DownloadedIdentity {
        model,
        code: metadata.model_code,
        serial: metadata.serial,
        firmware,
        cleanup_warning: None,
        parser_context: metadata.parser_context,
    })
}
