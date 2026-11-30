//! Family-aware browser dispatch and raw-record parsing.

use core::{fmt::Write, ops::ControlFlow};
use divecomputer_core::dive::{Dive, RawDive};
use divecomputer_protocol::{
    pelagic_atom2::{self, Atom2, BleLink},
    suunto_eonsteel::{self, Carriage, Session},
};
use divecomputer_transport::web::{WebBluetoothLink, WebClock};
use js_sys::{Array, Function, Object, Reflect, Uint8Array};
use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;
use web_sys::BluetoothDevice;

/// Protocol and device context saved with raw records.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawMetadata {
    pub(crate) family: String,
    pub(crate) model_code: Option<u16>,
    pub(crate) serial: Option<String>,
    pub(crate) reference_year: Option<i16>,
}

impl RawMetadata {
    pub(crate) fn parse(&self, data: &[u8]) -> divecomputer_core::Result<Dive> {
        let family = divecomputer_protocol::registry::Family::from_id(&self.family)?;
        let mut dive = if self.family == "pelagic-atom2" {
            let model = self
                .model_code
                .ok_or(divecomputer_core::Error::Unsupported(
                    "Pelagic records require modelCode",
                ))?;
            let year = self
                .reference_year
                .ok_or(divecomputer_core::Error::Unsupported(
                    "Pelagic records require referenceYear",
                ))?;
            pelagic_atom2::parse_with_year(data, pelagic_atom2::Model::from_code(model)?, year)?
        } else {
            family.parse(data, self.model_code)?
        };
        if let Some(serial) = &self.serial {
            if serial.is_empty()
                || dive.device.serial.as_ref().is_some_and(|recorded| {
                    recorded != serial
                        && !(recorded.bytes().all(|b| b.is_ascii_digit())
                            && serial.bytes().all(|b| b.is_ascii_digit())
                            && recorded.trim_start_matches('0') == serial.trim_start_matches('0'))
                })
            {
                return Err(divecomputer_core::Error::Protocol(
                    "backup serial conflicts with record identity".into(),
                ));
            }
            dive.device.serial = Some(serial.clone());
        }
        Ok(dive)
    }
}

/// Parses a raw record with its saved family, model, device identity and reference year.
///
/// # Errors
/// Unknown family/model, missing Pelagic date context, conflicting serial or malformed record.
#[wasm_bindgen(js_name = parseDeviceDive)]
pub fn parse_device_dive(data: &[u8], metadata: JsValue) -> Result<JsValue, JsError> {
    let metadata: RawMetadata = serde_wasm_bindgen::from_value(metadata)?;
    serialize_dive(&metadata, data)
}

fn serialize_dive(metadata: &RawMetadata, data: &[u8]) -> Result<JsValue, JsError> {
    Ok(metadata
        .parse(data)?
        .serialize(&serde_wasm_bindgen::Serializer::json_compatible())?)
}

/// Downloads from the explicit family selected by GATT service discovery.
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
    let identity = match family {
        "pelagic-atom2" => {
            download_pelagic(
                &device,
                fingerprint.as_deref(),
                reference_year,
                &dives,
                on_dive.as_ref(),
                &mut callback_error,
            )
            .await?
        }
        "suunto-eonsteel" => {
            download_eon(
                &device,
                fingerprint.as_deref(),
                reference_year,
                &dives,
                on_dive.as_ref(),
                &mut callback_error,
            )
            .await?
        }
        "garmin-descent" | "halcyon-symbios" => {
            download_registered(
                &device,
                family,
                fingerprint.as_deref(),
                &dives,
                on_dive.as_ref(),
                &mut callback_error,
            )
            .await?
        }
        _ => {
            return Err(JsError::new(
                "Selected device's download protocol is not implemented",
            ));
        }
    };
    if let Some(error) = callback_error {
        return Err(JsError::new(&format!("onDive threw: {error:?}")));
    }
    let DownloadedIdentity {
        model,
        code,
        serial,
        firmware,
        cleanup_warning,
    } = identity;
    let object = Object::new();
    for (key, value) in [
        ("referenceYear", reference_year.into()),
        ("family", family.into()),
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

struct DownloadedIdentity {
    model: String,
    code: Option<u16>,
    serial: Option<String>,
    firmware: String,
    cleanup_warning: Option<String>,
}

async fn download_pelagic(
    device: &BluetoothDevice,
    fingerprint: Option<&[u8]>,
    reference_year: i16,
    dives: &Array,
    on_dive: Option<&Function>,
    callback_error: &mut Option<JsValue>,
) -> Result<DownloadedIdentity, JsError> {
    let link = WebBluetoothLink::connect(
        device,
        pelagic_atom2::SERVICE_UUID,
        pelagic_atom2::WRITE_UUID,
        pelagic_atom2::NOTIFY_UUID,
    )
    .await?;
    let name = device
        .name()
        .ok_or_else(|| JsError::new("Pelagic BLE access requires the advertised name"))?;
    let mut session = Atom2::connect(BleLink::new(link), WebClock, Some(&name)).await?;
    let identity = match session.identify().await {
        Ok(identity) => identity,
        Err(error) => {
            let _ = session.close().await;
            return Err(error.into());
        }
    };
    let code = identity.model().code();
    let metadata = RawMetadata {
        family: "pelagic-atom2".into(),
        model_code: Some(code),
        serial: Some(identity.serial().into()),
        reference_year: Some(reference_year),
    };
    let result = session
        .download(&identity, fingerprint, |raw| {
            emit(&raw, &metadata, dives, on_dive, callback_error)
        })
        .await;
    let closed = session.close().await;
    result?;
    let cleanup_warning = closed
        .err()
        .map(|error| format!("Final device close failed: {error}"));
    Ok(DownloadedIdentity {
        model: identity.model().name().to_owned(),
        code: Some(code),
        serial: Some(identity.serial().to_owned()),
        firmware: identity
            .version()
            .iter()
            .fold(String::new(), |mut output, byte| {
                let _ = write!(output, "{byte:02X}");
                output
            }),
        cleanup_warning,
    })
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
    };
    let result = session
        .download(&identity, fingerprint, |raw| {
            emit(&raw, &metadata, dives, on_dive, callback_error)
        })
        .await;
    let _ = session.close();
    result?;
    Ok(DownloadedIdentity {
        model: device.name().unwrap_or_else(|| "Suunto EON family".into()),
        code: None,
        serial: Some(identity.serial),
        firmware: format!("{:08X}", identity.firmware),
        cleanup_warning: None,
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
        let (parsed, error) = match serialize_dive(metadata, raw.data()) {
            Ok(dive) => (dive, JsValue::UNDEFINED),
            Err(error) => (
                JsValue::UNDEFINED,
                Reflect::get(&JsValue::from(error), &"message".into())
                    .unwrap_or_else(|_| "Raw dive parse failed".into()),
            ),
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

/// BLE download carriages available in this build, with stable family identifiers.
/// These entries describe executable routes, not verified hardware compatibility.
///
/// # Errors
/// A JavaScript property allocation failure.
#[wasm_bindgen(js_name = bluetoothProfiles)]
pub fn bluetooth_profiles() -> Result<JsValue, JsError> {
    let profiles = Array::new();
    for profile in divecomputer_protocol::registry::BLE_PROFILES {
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
    for profile in divecomputer_protocol::registry::BLE_PROFILES
        .iter()
        .filter(|profile| profile.family.id() == family)
    {
        match WebBluetoothLink::connect(device, profile.service, profile.write, profile.notify)
            .await
        {
            Ok(link) => {
                selected = Some(link);
                break;
            }
            Err(error) => {
                if family != "garmin-descent" {
                    return Err(error.into());
                }
            }
        }
    }
    let link = selected.ok_or_else(|| JsError::new("No accessible registered GATT carriage"))?;
    let mut metadata = RawMetadata {
        family: family.into(),
        model_code: None,
        serial: None,
        reference_year: None,
    };
    if family == "garmin-descent" {
        let since = fingerprint
            .map(|bytes| <[u8; 4]>::try_from(bytes).map(u32::from_le_bytes))
            .transpose()
            .map_err(|_| JsError::new("Garmin fingerprint must contain four bytes"))?;
        let mut session = divecomputer_protocol::garmin_descent::Session::connect(
            link,
            16384,
            16 * 1024 * 1024,
            100,
        )
        .await?;
        let result = session
            .download(since, 4096, |raw| {
                emit(&raw, &metadata, dives, callback, callback_error)
            })
            .await;
        let _ = session.close();
        result?;
        Ok(DownloadedIdentity {
            model: device
                .name()
                .unwrap_or_else(|| "Garmin FIT activity".into()),
            code: None,
            serial: None,
            firmware: String::new(),
            cleanup_warning: None,
        })
    } else {
        let mut session = divecomputer_protocol::halcyon_symbios::Symbios::connect(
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
        let _ = session.close();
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
        })
    }
}
