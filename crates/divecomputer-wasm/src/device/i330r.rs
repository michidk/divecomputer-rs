//! Authenticated i330R/DSX downloads with asynchronous host PIN entry.
use super::{DownloadedIdentity, RawMetadata, emit};
use divecomputer::protocol::pelagic_i330r::{self as protocol, I330r, Model};
use divecomputer::transport::web::{WebBluetoothLink, WebClock};
use divecomputer::{Error, Result, dive::Dive};
use js_sys::{Array, Function, Promise, Uint8Array};
use wasm_bindgen::prelude::*;
use web_sys::BluetoothDevice;

pub(super) fn parse(metadata: &RawMetadata, data: &[u8]) -> Result<Dive> {
    protocol::parse(
        data,
        Model::from_code(metadata.model_code.ok_or(Error::Unsupported(
            "i330R backup requires detected modelCode",
        ))?)?,
    )
}
/// Downloads i330R/console/DSX dives, asking for a PIN only when no valid access code exists.
/// `request_pin` returns six ASCII digits or a Promise resolving to them. Null cancels.
/// `on_access_code` receives newly paired bytes for caller-owned storage before download.
/// Credentials and PINs are not added to raw backups or persisted by this binding.
///
/// # Errors
/// Invalid credentials/PIN, cancellation, callback failures or transport/protocol errors.
#[wasm_bindgen(js_name = downloadI330rDevice)]
pub async fn download_i330r_device(
    device: BluetoothDevice,
    access_code: Option<Vec<u8>>,
    request_pin: Option<Function>,
    on_access_code: Option<Function>,
    fingerprint: Option<Vec<u8>>,
    on_dive: Option<Function>,
) -> std::result::Result<JsValue, JsError> {
    let code = access_code
        .as_deref()
        .map(<[u8; 16]>::try_from)
        .transpose()
        .map_err(|_| Error::Unsupported("i330R access code must contain sixteen bytes"))?;
    if code.is_some_and(|bytes| bytes.iter().all(|byte| *byte == 0)) {
        return Err(Error::Unsupported("i330R stored access code is zero").into());
    }
    let link = WebBluetoothLink::connect_with_write_limit(
        &device,
        protocol::SERVICE_UUID,
        protocol::WRITE_UUID,
        protocol::NOTIFY_UUID,
        260,
    )
    .await?;
    let mut session = I330r::connect(link, WebClock).await?;
    let result = download(
        &mut session,
        code,
        request_pin.as_ref(),
        on_access_code.as_ref(),
        fingerprint.as_deref(),
        on_dive.as_ref(),
    )
    .await;
    let _ = session.into_inner();
    result
}
async fn authorize(
    session: &mut I330r<WebBluetoothLink, WebClock>,
    code: Option<[u8; 16]>,
    request_pin: Option<&Function>,
    on_access_code: Option<&Function>,
) -> Result<()> {
    if let Some(code) = code {
        match session.authorize(&code).await {
            Ok(()) => return Ok(()),
            Err(Error::Rejected {
                command: 0xfa,
                code: 13,
            }) => {}
            Err(error) => return Err(error),
        }
    }
    let callback =
        request_pin.ok_or(Error::Unsupported("i330R requires a PIN callback to pair"))?;
    let code = session.pair_with(|| pin(callback)).await?;
    if let Some(callback) = on_access_code {
        callback
            .call1(&JsValue::UNDEFINED, &Uint8Array::from(code.as_slice()))
            .map_err(|_| Error::Transport("access-code storage callback failed".into()))?;
    }
    session.authorize(&code).await
}
async fn pin(callback: &Function) -> Result<[u8; 6]> {
    let value = callback
        .call0(&JsValue::UNDEFINED)
        .map_err(|_| Error::Transport("PIN callback failed".into()))?;
    let value = Promise::resolve(&value)
        .await
        .map_err(|_| Error::Transport("PIN entry cancelled".into()))?;
    let text = value
        .as_string()
        .ok_or(Error::Unsupported("PIN entry cancelled"))?;
    if text.len() != 6 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(Error::Unsupported("PIN must contain exactly six digits"));
    }
    let mut digits = [0; 6];
    for (out, byte) in digits.iter_mut().zip(text.bytes()) {
        *out = byte.saturating_sub(b'0');
    }
    Ok(digits)
}
async fn download(
    session: &mut I330r<WebBluetoothLink, WebClock>,
    code: Option<[u8; 16]>,
    request_pin: Option<&Function>,
    on_access_code: Option<&Function>,
    fingerprint: Option<&[u8]>,
    on_dive: Option<&Function>,
) -> std::result::Result<JsValue, JsError> {
    authorize(session, code, request_pin, on_access_code).await?;
    let identity = session.identify().await?;
    let metadata = RawMetadata {
        family: "pelagic-i330r".into(),
        model_code: Some(identity.model.code()),
        serial: Some(identity.serial.to_string()),
        reference_year: None,
        parser_context: None,
    };
    let dives = Array::new();
    let mut callback_error = None;
    session
        .download(
            fingerprint,
            || false,
            |raw| emit(&raw, &metadata, &dives, on_dive, &mut callback_error),
        )
        .await?;
    if let Some(error) = callback_error {
        return Err(JsError::new(&format!("onDive threw: {error:?}")));
    }
    DownloadedIdentity {
        model: format!("{:?}", identity.model),
        code: metadata.model_code,
        serial: metadata.serial,
        firmware: String::new(),
        cleanup_warning: None,
        parser_context: None,
    }
    .result(
        "pelagic-i330r",
        i16::try_from(js_sys::Date::new_0().get_utc_full_year())
            .map_err(|_| JsError::new("browser reference year"))?,
        dives,
    )
}
