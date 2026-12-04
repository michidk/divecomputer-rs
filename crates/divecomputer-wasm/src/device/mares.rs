//! Version-selected fixed/variable BLE carriages for Mares object downloads.
use super::{DownloadedIdentity, RawMetadata, emit};
use divecomputer_core::transport::{PacketLink, PacketStream};
use divecomputer_protocol::{mares_genius as genius, mares_iconhd};
use divecomputer_transport::web::{WebBluetoothLink, WebClock};
use genius::ObjectTransport;
use js_sys::{Array, Function};
use wasm_bindgen::prelude::*;
use web_sys::BluetoothDevice;

enum Carriage {
    Fixed(genius::FixedLink<PacketStream<WebBluetoothLink>, WebClock>),
    Variable(genius::VariableLink<WebBluetoothLink, WebClock>),
}
impl ObjectTransport for Carriage {
    fn segment_size(&self) -> usize {
        match self {
            Self::Fixed(link) => link.segment_size(),
            Self::Variable(link) => link.segment_size(),
        }
    }
    async fn exchange(
        &mut self,
        command: u8,
        payload: &[u8],
        length: usize,
    ) -> divecomputer_core::Result<Vec<u8>> {
        match self {
            Self::Fixed(link) => link.exchange(command, payload, length).await,
            Self::Variable(link) => link.exchange(command, payload, length).await,
        }
    }
}

pub(super) async fn download(
    device: &BluetoothDevice,
    fingerprint: Option<&[u8]>,
    dives: &Array,
    callback: Option<&Function>,
    callback_error: &mut Option<JsValue>,
) -> Result<DownloadedIdentity, JsError> {
    let mut link = WebBluetoothLink::connect(
        device,
        mares_iconhd::SERVICE_UUID,
        mares_iconhd::WRITE_UUID,
        mares_iconhd::NOTIFY_UUID,
    )
    .await?;
    link.purge().await?;
    // The version exchange has the same byte sequence in both BLE modes.
    let mut probe = genius::Session::new(genius::FixedLink::new(
        PacketStream::new(link),
        WebClock,
        mares_iconhd::wire::Mode::BleFixed,
    ));
    let version = probe.version().await?;
    let (stream, _) = probe.close().close();
    if stream.has_pending() {
        return Err(JsError::new("Mares version reply has trailing data"));
    }
    let product = genius::Product::from_version(&version)?;
    let link = stream.into_inner();
    let carriage = match product.ble_mode() {
        genius::BleMode::Fixed => Carriage::Fixed(genius::FixedLink::new(
            PacketStream::new(link),
            WebClock,
            mares_iconhd::wire::Mode::BleFixed,
        )),
        genius::BleMode::Variable => Carriage::Variable(genius::VariableLink::new(link, WebClock)),
        _ => return Err(JsError::new("Unsupported Mares BLE mode")),
    };
    let mut session = genius::Session::new(carriage);
    let identity = session.identify(product).await?;
    let metadata = RawMetadata {
        family: "mares-genius".into(),
        model_code: Some(product.code()),
        serial: Some(identity.serial),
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
    let _ = session.close();
    result?;
    Ok(DownloadedIdentity {
        model: product.name().into(),
        code: metadata.model_code,
        serial: metadata.serial,
        firmware: String::new(),
        cleanup_warning: None,
        parser_context: None,
    })
}
