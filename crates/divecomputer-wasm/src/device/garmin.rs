//! Garmin GFDI over ordinary UART or a registered multi-link carriage.
use super::{DownloadedIdentity, RawMetadata, emit};
use divecomputer_core::{Error, Result, transport::PacketLink};
use divecomputer_protocol::garmin_descent::{
    Session,
    multilink::{self, Multilink, Reliability},
};
use divecomputer_transport::web::WebBluetoothLink;
use js_sys::{Array, Function};
use std::{num::NonZeroU64, time::Duration};
use wasm_bindgen::{JsError, JsValue};
use web_sys::BluetoothDevice;

pub(super) async fn connect(device: &BluetoothDevice) -> Result<WebBluetoothLink> {
    // Paired queues take precedence over a bidirectional notification characteristic.
    for (notify, write) in multilink::CHANNEL_UUIDS {
        if let Ok(link) =
            WebBluetoothLink::connect(device, multilink::SERVICE_UUID, write, notify).await
        {
            return Ok(link);
        }
    }
    for (notify, _) in multilink::CHANNEL_UUIDS {
        if let Ok(link) =
            WebBluetoothLink::connect(device, multilink::SERVICE_UUID, notify, notify).await
        {
            return Ok(link);
        }
    }
    Err(Error::Unsupported(
        "no accessible Garmin multi-link GATT pair",
    ))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn download(
    device: &BluetoothDevice,
    mut link: WebBluetoothLink,
    multiplexed: bool,
    fingerprint: Option<&[u8]>,
    metadata: &RawMetadata,
    dives: &Array,
    callback: Option<&Function>,
    callback_error: &mut Option<JsValue>,
) -> core::result::Result<DownloadedIdentity, JsError> {
    let since = fingerprint
        .map(|bytes| <[u8; 4]>::try_from(bytes).map(u32::from_le_bytes))
        .transpose()
        .map_err(|_| JsError::new("Garmin fingerprint must contain four bytes"))?;
    let cleanup_warning = if multiplexed {
        // Client 2 identifies this independently implemented GFDI client. The
        // browser owns the selected GATT connection exclusively until drop.
        let client =
            NonZeroU64::new(2).ok_or_else(|| JsError::new("invalid Garmin client identifier"))?;
        let mut carriage = Multilink::connect(
            link,
            client,
            Reliability::Reliable,
            Duration::from_secs(3),
            100,
        )
        .await?;
        let result = transfer(
            &mut carriage,
            since,
            metadata,
            dives,
            callback,
            callback_error,
        )
        .await;
        let cleanup = carriage.close().await;
        result?;
        cleanup.err().map(|error| error.to_string())
    } else {
        transfer(&mut link, since, metadata, dives, callback, callback_error).await?;
        None
    };
    Ok(DownloadedIdentity {
        model: device
            .name()
            .unwrap_or_else(|| "Garmin FIT activity".into()),
        code: None,
        serial: None,
        firmware: String::new(),
        cleanup_warning,
        parser_context: None,
    })
}

async fn transfer(
    link: &mut impl PacketLink,
    since: Option<u32>,
    metadata: &RawMetadata,
    dives: &Array,
    callback: Option<&Function>,
    callback_error: &mut Option<JsValue>,
) -> core::result::Result<(), JsError> {
    let mut session = Session::connect(link, 16384, 16 * 1024 * 1024, 100).await?;
    let result = session
        .download(since, 4096, |raw| {
            emit(&raw, metadata, dives, callback, callback_error)
        })
        .await;
    let _ = session.close();
    result?;
    Ok(())
}
