//! Atomic Cobalt WebUSB application route with awaited interface cleanup.
use super::{DownloadedIdentity, ParserContext, RawMetadata, emit};
use divecomputer::Error;
use divecomputer::protocol::atomics_cobalt::{Context, Model, Session};
use divecomputer::transport::web::WebUsbBulk;
use js_sys::{Array, Function};
use wasm_bindgen::prelude::*;
use web_sys::UsbDevice;

/// Downloads Atomic Cobalt logs from a WebUSB device selected in a user gesture.
/// Metadata must select `atomics-cobalt` and provide densityKgM3, short and log in
/// tagged parserContext. Density is a host assumption in kg/m³, not a recorded field.
/// USB identity 0471:0888, configuration 1, interface 0 and bulk IN 2 are required.
/// Opened devices are released and closed before returning, including after errors.
///
/// # Errors
/// Unsupported identity/context, invalid density or fingerprint, browser or protocol failure.
#[wasm_bindgen(js_name = downloadUsbDevice)]
pub async fn download_usb_device(
    device: UsbDevice,
    metadata: JsValue,
    fingerprint: Option<Vec<u8>>,
    on_dive: Option<Function>,
) -> Result<JsValue, JsError> {
    if device.vendor_id() != 0x0471 || device.product_id() != 0x0888 {
        return Err(Error::Unsupported("Atomic Cobalt USB identity").into());
    }
    let mut metadata: RawMetadata = serde_wasm_bindgen::from_value(metadata)?;
    let Some(ParserContext::Cobalt {
        density_kg_m3,
        short,
        log,
    }) = metadata.parser_context
    else {
        return Err(Error::Unsupported("Cobalt requires density and download policies").into());
    };
    if metadata.family != "atomics-cobalt"
        || fingerprint.as_ref().is_some_and(|value| value.len() != 6)
    {
        return Err(Error::Unsupported("Cobalt family or six-byte fingerprint").into());
    }
    let _ = Context::new(density_kg_m3)?;
    let link = WebUsbBulk::open(device, 1, 0, 2).await?;
    let mut session = Session::new(link, short.protocol());
    let dives = Array::new();
    let mut callback_error = None;
    let result = async {
        let identity = session.identify().await?;
        metadata.model_code = Some(match identity.model {
            Model::Cobalt => 0,
            Model::Cobalt2 => 2,
            _ => return Err(Error::Unsupported("Cobalt model").into()),
        });
        metadata.serial = Some(identity.serial);
        session
            .download(
                log.protocol(),
                fingerprint.as_deref(),
                || false,
                |raw| {
                    emit(
                        &raw,
                        &metadata,
                        &dives,
                        on_dive.as_ref(),
                        &mut callback_error,
                    )
                },
            )
            .await?;
        Ok::<_, JsError>(DownloadedIdentity {
            model: if metadata.model_code == Some(2) {
                "Atomic Cobalt 2".into()
            } else {
                "Atomic Cobalt".into()
            },
            code: metadata.model_code,
            serial: metadata.serial.clone(),
            firmware: format!("{} / {}", identity.firmware_first, identity.firmware_second),
            cleanup_warning: None,
            parser_context: metadata.parser_context,
        })
    }
    .await;
    let closed = session.into_inner().close().await;
    let identity = result?;
    closed?;
    if let Some(error) = callback_error {
        return Err(JsError::new(&format!("onDive threw: {error:?}")));
    }
    identity.result(
        "atomics-cobalt",
        i16::try_from(js_sys::Date::new_0().get_utc_full_year())
            .map_err(|_| JsError::new("browser reference year"))?,
        dives,
    )
}
