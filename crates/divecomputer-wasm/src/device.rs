//! Family-aware browser dispatch and raw-record parsing.

use core::ops::ControlFlow;
use divecomputer::dive::RawDive;
use divecomputer::protocol::suunto_eonsteel::{self, Carriage, Session};
use divecomputer::transport::web::{WebBluetoothLink, WebClock};
use js_sys::{Array, Function, Object, Reflect, Uint8Array};
use serde::Serialize;
use wasm_bindgen::prelude::*;
use web_sys::BluetoothDevice;

mod contexts;
mod cosmiq;
mod cressi;
mod deepsix;
mod discovered;
mod divesoft;
mod extra;
pub mod files;
mod garmin;
pub mod hid;
pub mod i330r;
mod mares;
mod mclean;
mod metadata;
mod models;
mod oceans;
pub mod ostc;
mod pelagic;
pub mod serial;
pub mod solar;
pub mod usb;
pub(crate) use metadata::{ParserContext, RawMetadata};

/// Parses a raw record with its saved family, model, device identity and reference year.
///
/// # Errors
/// Unknown family/model, missing Pelagic date context, conflicting serial or malformed record.
#[wasm_bindgen(js_name = parseDeviceDive)]
pub fn parse_device_dive(data: &[u8], metadata: JsValue) -> Result<JsValue, JsError> {
    let metadata: RawMetadata = serde_wasm_bindgen::from_value(metadata)?;
    serialize_dive(&metadata, data)
}

/// Parses all recordings in a raw record. Indexed Garmin apnea laps become
/// individual dives; other records produce one recording.
///
/// # Errors
/// Invalid metadata, malformed records or ambiguous apnea lap references.
#[wasm_bindgen(js_name = parseDeviceDives)]
pub fn parse_device_dives(data: &[u8], metadata: JsValue) -> Result<JsValue, JsError> {
    let metadata: RawMetadata = serde_wasm_bindgen::from_value(metadata)?;
    serialize_recordings(&metadata, data)
}

fn serialize_recordings(metadata: &RawMetadata, data: &[u8]) -> Result<JsValue, JsError> {
    Ok(metadata
        .parse_many(data)?
        .serialize(&serde_wasm_bindgen::Serializer::json_compatible())?)
}

fn serialize_dive(metadata: &RawMetadata, data: &[u8]) -> Result<JsValue, JsError> {
    Ok(metadata
        .parse(data)?
        .serialize(&serde_wasm_bindgen::Serializer::json_compatible())?)
}

/// Downloads from the explicit family selected by GATT service discovery.
/// i330R/DSX authentication uses `downloadI330rDevice` with a host PIN callback.
/// Results include family and model metadata for re-parsing backups. Callbacks
/// receive each raw record, its parsed summary and `metadata` for saving interrupted
/// downloads. A completed Pelagic transfer may include `cleanupWarning` if only
/// the final close command failed; its downloaded records remain usable.
///
/// # Errors
/// Unsupported family, GATT/session failure, or a callback exception.
#[wasm_bindgen(js_name = downloadDevice)]
pub async fn download_device(
    device: BluetoothDevice,
    family: &str,
    fingerprint: Option<Vec<u8>>,
    on_dive: Option<Function>,
) -> Result<JsValue, JsError> {
    if family == "pelagic-i330r" {
        return Err(JsError::new(
            "i330R/DSX requires downloadI330rDevice with an access code or PIN callback",
        ));
    }
    if family == "shearwater" {
        let result = crate::shearwater::download_shearwater(device, fingerprint, on_dive).await?;
        Reflect::set(&result, &"family".into(), &family.into())
            .map_err(|error| JsError::new(&format!("result metadata: {error:?}")))?;
        return Ok(result);
    }
    let reference_year = i16::try_from(js_sys::Date::new_0().get_utc_full_year())
        .map_err(|_| JsError::new("browser reference year outside supported range"))?;
    let dives = Array::new();
    let mut callback_error = None;
    let identity = download_family(
        &device,
        family,
        fingerprint.as_deref(),
        reference_year,
        &dives,
        on_dive.as_ref(),
        &mut callback_error,
    )
    .await?;
    if let Some(error) = callback_error {
        return Err(JsError::new(&format!("onDive threw: {error:?}")));
    }
    let family = identity.parser_context.map_or(
        if matches!(family, "mares-iconhd" | "mares-genius") {
            "mares-genius"
        } else {
            family
        },
        |context| context.family(),
    );
    identity.result(family, reference_year, dives)
}

struct DownloadedIdentity {
    model: String,
    code: Option<u16>,
    serial: Option<String>,
    firmware: String,
    cleanup_warning: Option<String>,
    parser_context: Option<ParserContext>,
}

impl DownloadedIdentity {
    fn result(self, family: &str, reference_year: i16, dives: Array) -> Result<JsValue, JsError> {
        let DownloadedIdentity {
            model,
            code,
            serial,
            firmware,
            cleanup_warning,
            parser_context,
        } = self;
        let object = Object::new();
        for (key, value) in [
            ("referenceYear", reference_year.into()),
            ("family", family.into()),
            (
                "parserContext",
                parser_context.serialize(&serde_wasm_bindgen::Serializer::json_compatible())?,
            ),
            ("model", model.into()),
            ("modelCode", code.map_or(JsValue::NULL, JsValue::from)),
            ("serial", serial.map_or(JsValue::NULL, JsValue::from)),
            ("firmware", firmware.into()),
            (
                "cleanupWarning",
                cleanup_warning.map_or(JsValue::NULL, JsValue::from),
            ),
            ("dives", dives.into()),
        ] {
            Reflect::set(&object, &key.into(), &value)
                .map_err(|error| JsError::new(&format!("result metadata: {error:?}")))?;
        }
        Ok(object.into())
    }
}

async fn download_eon(
    device: &BluetoothDevice,
    fingerprint: Option<&[u8]>,
    reference_year: i16,
    dives: &Array,
    on_dive: Option<&Function>,
    callback_error: &mut Option<JsValue>,
) -> Result<DownloadedIdentity, JsError> {
    let link = WebBluetoothLink::connect(
        device,
        suunto_eonsteel::SERVICE_UUID,
        suunto_eonsteel::WRITE_UUID,
        suunto_eonsteel::NOTIFY_UUID,
    )
    .await?;
    let mut session = Session::new(link, WebClock, Carriage::Ble);
    let identity = session.identify().await?;
    let metadata = RawMetadata {
        family: "suunto-eonsteel".into(),
        model_code: None,
        serial: Some(identity.serial.clone()),
        reference_year: Some(reference_year),
        parser_context: None,
    };
    let result = session
        .download(
            &identity,
            fingerprint,
            || false,
            |raw| emit(&raw, &metadata, dives, on_dive, callback_error),
        )
        .await;
    let _ = session.into_inner();
    result?;
    Ok(DownloadedIdentity {
        model: device.name().unwrap_or_else(|| "Suunto EON family".into()),
        code: None,
        serial: Some(identity.serial),
        firmware: format!("{:08X}", identity.firmware),
        cleanup_warning: None,
        parser_context: None,
    })
}

fn emit(
    raw: &RawDive,
    metadata: &RawMetadata,
    dives: &Array,
    callback: Option<&Function>,
    callback_error: &mut Option<JsValue>,
) -> ControlFlow<()> {
    let result = (|| -> Result<JsValue, JsValue> {
        let object = Object::new();
        let (recordings, error) = match serialize_recordings(metadata, raw.data()) {
            Ok(dive) => (dive, JsValue::UNDEFINED),
            Err(error) => (
                JsValue::UNDEFINED,
                Reflect::get(&JsValue::from(error), &"message".into())
                    .unwrap_or_else(|_| "Raw dive parse failed".into()),
            ),
        };
        let parsed = if recordings.is_undefined() {
            JsValue::UNDEFINED
        } else {
            Array::from(&recordings).get(0)
        };
        for (key, value) in [
            (
                "metadata",
                metadata
                    .serialize(&serde_wasm_bindgen::Serializer::json_compatible())
                    .map_err(|error| JsValue::from_str(&error.to_string()))?,
            ),
            ("fingerprint", Uint8Array::from(raw.fingerprint()).into()),
            ("data", Uint8Array::from(raw.data()).into()),
            ("dive", parsed),
            ("recordings", recordings),
            ("parseError", error),
        ] {
            Reflect::set(&object, &key.into(), &value)?;
        }
        dives.push(&object);
        if let Some(callback) = callback {
            callback.call1(&JsValue::UNDEFINED, &object)?;
        }
        Ok(object.into())
    })();
    if let Err(error) = result {
        *callback_error = Some(error);
        ControlFlow::Break(())
    } else {
        ControlFlow::Continue(())
    }
}

/// Rejects a stored fingerprint of the wrong width before any device I/O.
fn check_fingerprint(
    fingerprint: Option<&[u8]>,
    len: usize,
    message: &'static str,
) -> Result<(), JsError> {
    if fingerprint.is_some_and(|stored| stored.len() != len) {
        return Err(JsError::new(message));
    }
    Ok(())
}

/// BLE download carriages available in this build, with stable family identifiers.
/// These entries describe executable routes, not verified hardware compatibility.
///
/// # Errors
/// A JavaScript property allocation failure.
#[wasm_bindgen(js_name = bluetoothProfiles)]
pub fn bluetooth_profiles() -> Result<JsValue, JsError> {
    let profiles = Array::new();
    for profile in divecomputer::protocol::registry::BLE_PROFILES {
        let object = Object::new();
        Reflect::set(&object, &"family".into(), &profile.family.id().into())
            .map_err(|error| JsError::new(&format!("profile metadata: {error:?}")))?;
        Reflect::set(&object, &"service".into(), &profile.service.into())
            .map_err(|error| JsError::new(&format!("profile metadata: {error:?}")))?;
        profiles.push(&object);
    }
    Ok(profiles.into())
}

async fn download_registered(
    device: &BluetoothDevice,
    family: &str,
    fingerprint: Option<&[u8]>,
    dives: &Array,
    callback: Option<&Function>,
    callback_error: &mut Option<JsValue>,
) -> Result<DownloadedIdentity, JsError> {
    let mut selected = None;
    for profile in divecomputer::protocol::registry::BLE_PROFILES
        .iter()
        .filter(|profile| profile.family.id() == family)
    {
        match connect_profile(device, profile).await {
            Ok(link) => {
                selected = Some((
                    link,
                    matches!(
                        profile.roles,
                        divecomputer::protocol::registry::BleRoles::Multilink
                    ),
                ));
                break;
            }
            Err(error) => {
                if family != "garmin-descent" {
                    return Err(error.into());
                }
            }
        }
    }
    let (link, multilink) =
        selected.ok_or_else(|| JsError::new("No accessible registered GATT carriage"))?;
    let mut metadata = RawMetadata {
        family: family.into(),
        model_code: None,
        serial: None,
        reference_year: None,
        parser_context: None,
    };
    if family == "garmin-descent" {
        garmin::download(
            device,
            link,
            multilink,
            fingerprint,
            &metadata,
            dives,
            callback,
            callback_error,
        )
        .await
    } else {
        let mut session = divecomputer::protocol::halcyon_symbios::Symbios::connect(
            link,
            WebClock,
            16 * 1024 * 1024,
        )
        .await?;
        let identity = session.identify().await?;
        metadata.serial = Some(identity.serial.to_string());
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
            model: device.name().unwrap_or_else(|| "Halcyon Symbios".into()),
            code: Some(u16::from(identity.model)),
            serial: metadata.serial,
            firmware: format!(
                "{}.{}.{}",
                identity.firmware.first().copied().unwrap_or(0),
                identity.firmware.get(1).copied().unwrap_or(0),
                identity.firmware.get(2).copied().unwrap_or(0)
            ),
            cleanup_warning: None,
            parser_context: None,
        })
    }
}

async fn connect_profile(
    device: &BluetoothDevice,
    profile: &divecomputer::protocol::registry::BleProfile,
) -> divecomputer::Result<WebBluetoothLink> {
    use divecomputer::protocol::registry::BleRoles;
    match profile.roles {
        BleRoles::Multilink => garmin::connect(device).await,
        BleRoles::Known { write, notify } => {
            WebBluetoothLink::connect(device, profile.service, write, notify).await
        }
        BleRoles::Discover { max_write_len } => {
            WebBluetoothLink::discover(device, profile.service, max_write_len).await
        }
        _ => Err(divecomputer::Error::Unsupported("unknown GATT role policy")),
    }
}

async fn download_family(
    device: &BluetoothDevice,
    family: &str,
    fingerprint: Option<&[u8]>,
    reference_year: i16,
    dives: &Array,
    callback: Option<&Function>,
    callback_error: &mut Option<JsValue>,
) -> Result<DownloadedIdentity, JsError> {
    match family {
        "oceans-s1" => oceans::download(device, fingerprint, dives, callback, callback_error).await,
        "deepblu-cosmiq" => {
            cosmiq::download(device, fingerprint, dives, callback, callback_error).await
        }
        "deepsix-excursion" => {
            deepsix::download(device, fingerprint, dives, callback, callback_error).await
        }
        "mclean-extreme" => {
            mclean::download(device, fingerprint, dives, callback, callback_error).await
        }
        "cressi-goa" => {
            cressi::download(device, fingerprint, dives, callback, callback_error).await
        }
        "pelagic-atom2" => {
            pelagic::download(
                device,
                fingerprint,
                reference_year,
                dives,
                callback,
                callback_error,
            )
            .await
        }
        "suunto-eonsteel" => {
            download_eon(
                device,
                fingerprint,
                reference_year,
                dives,
                callback,
                callback_error,
            )
            .await
        }
        "mares-genius" | "mares-iconhd" => {
            mares::download(device, fingerprint, dives, callback, callback_error).await
        }
        "divesoft-freedom" => {
            divesoft::download(device, fingerprint, dives, callback, callback_error).await
        }
        "seac-screen" => {
            discovered::download(device, family, fingerprint, dives, callback, callback_error).await
        }
        "divesystem-idive" | "uwatec-smart" => {
            extra::download(device, family, fingerprint, dives, callback, callback_error).await
        }
        "garmin-descent" | "halcyon-symbios" => {
            download_registered(device, family, fingerprint, dives, callback, callback_error).await
        }
        _ => Err(JsError::new(
            "Selected device's download protocol is not implemented",
        )),
    }
}
