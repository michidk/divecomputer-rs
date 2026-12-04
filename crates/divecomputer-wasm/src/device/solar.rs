//! Provisional Solar Link BLE control and response channels with saved layout choices.
use super::{DownloadedIdentity, ParserContext, RawMetadata, emit};
use core::time::Duration;
use divecomputer_core::{Error, Result, transport::PacketLink};
use divecomputer_protocol::{
    registry::BleRoles,
    tusa_dc_solar_link::{ControlLink, Session},
};
use divecomputer_transport::web::{WebBluetoothLink, WebClock};
use js_sys::{Array, Function};
use wasm_bindgen::prelude::*;
use web_sys::BluetoothDevice;

struct Link(WebBluetoothLink);
impl PacketLink for Link {
    fn max_packet_len(&self) -> usize {
        self.0.max_packet_len()
    }
    async fn send(&mut self, packet: &[u8]) -> Result<()> {
        self.0.send(packet).await
    }
    async fn purge(&mut self) -> Result<()> {
        self.0.purge().await
    }
    async fn receive(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        self.0.receive(timeout).await
    }
}
impl ControlLink for Link {
    async fn control(&mut self, value: u8) -> Result<()> {
        self.0.send_auxiliary_without_response(&[value]).await
    }
}

/// Downloads IQ1204 or Z1 logs using their provisional BLE specification.
/// `metadata.parserContext` must explicitly select model, marker handling and
/// the unconfirmed index-entry offset. No layout or serial is guessed from the name.
/// Callbacks include these choices for later parsing of raw backups.
///
/// # Errors
/// Invalid metadata/fingerprint, GATT setup, index/record mismatch, transport or callback failure.
#[wasm_bindgen(js_name = downloadSolarDevice)]
pub async fn download_solar_device(
    device: BluetoothDevice,
    metadata: JsValue,
    fingerprint: Option<Vec<u8>>,
    on_dive: Option<Function>,
) -> std::result::Result<JsValue, JsError> {
    let mut metadata: RawMetadata = serde_wasm_bindgen::from_value(metadata)?;
    if metadata.family != "tusa-dc-solar-link" {
        return Err(JsError::new(
            "Solar Link Bluetooth requires family tusa-dc-solar-link",
        ));
    }
    let Some(ParserContext::Solar {
        model,
        index_offset,
        ..
    }) = metadata.parser_context
    else {
        return Err(JsError::new(
            "Solar Link requires explicit model, markers and indexOffset",
        ));
    };
    if index_offset == 0 {
        return Err(JsError::new("Solar Link indexOffset must be at least one"));
    }
    let fingerprint = fingerprint
        .map(|bytes| <[u8; 5]>::try_from(bytes))
        .transpose()
        .map_err(|_| JsError::new("Solar Link fingerprint must contain five bytes"))?;
    let profile = divecomputer_protocol::registry::BLE_PROFILES
        .iter()
        .find(|profile| profile.family.id() == "tusa-dc-solar-link")
        .ok_or_else(|| JsError::new("Solar Link GATT profile missing"))?;
    let BleRoles::Auxiliary {
        write,
        notify,
        control,
    } = profile.roles
    else {
        return Err(Error::Unsupported("Solar Link requires an auxiliary control channel").into());
    };
    let mut link = WebBluetoothLink::connect(&device, profile.service, write, notify).await?;
    link.subscribe_auxiliary(profile.service, control).await?;
    let mut session = Session::connect(
        Link(link),
        WebClock,
        model.protocol(),
        usize::from(index_offset),
        65535,
    )
    .await?;
    // The advertised suffix has no established serial/firmware boundary.
    metadata.serial = None;
    metadata.model_code = None;
    let dives = Array::new();
    let mut callback_error = None;
    let result = session
        .download(fingerprint, |raw| {
            emit(
                &raw,
                &metadata,
                &dives,
                on_dive.as_ref(),
                &mut callback_error,
            )
        })
        .await;
    let closed = session.close().await;
    if let Some(error) = callback_error {
        return Err(JsError::new(&format!("onDive threw: {error:?}")));
    }
    result?;
    closed?;
    DownloadedIdentity {
        model: match model {
            super::metadata::solar::Model::Iq1204 => "Tusa DC Solar Link",
            super::metadata::solar::Model::Z1 => "Scubapro Z1",
        }
        .into(),
        code: None,
        serial: None,
        firmware: String::new(),
        cleanup_warning: None,
        parser_context: metadata.parser_context,
    }
    .result(
        "tusa-dc-solar-link",
        i16::try_from(js_sys::Date::new_0().get_utc_full_year())
            .map_err(|_| JsError::new("browser reference year outside supported range"))?,
        dives,
    )
}
