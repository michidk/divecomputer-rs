//! Pelagic browser carriage selection and download metadata.
use super::{DownloadedIdentity, RawMetadata, emit};
use core::fmt::Write;
use divecomputer::protocol::pelagic_atom2::{self, Atom2, Atom2Link, BleLink, Carriage, VtxLink};
use divecomputer::transport::web::{WebBluetoothLink, WebClock};
use js_sys::{Array, Function};
use wasm_bindgen::prelude::*;
use web_sys::BluetoothDevice;

enum Link {
    Wrapped(BleLink<WebBluetoothLink>),
    Raw(VtxLink<WebBluetoothLink>),
}
impl Atom2Link for Link {
    fn carriage(&self) -> Carriage {
        match self {
            Self::Wrapped(link) => link.carriage(),
            Self::Raw(link) => link.carriage(),
        }
    }
    async fn exchange(&mut self, command: &[u8], length: usize) -> divecomputer::Result<Vec<u8>> {
        match self {
            Self::Wrapped(link) => link.exchange(command, length).await,
            Self::Raw(link) => link.exchange(command, length).await,
        }
    }
    async fn purge(&mut self) -> divecomputer::Result<()> {
        match self {
            Self::Wrapped(link) => link.purge().await,
            Self::Raw(link) => link.purge().await,
        }
    }
}

pub(super) async fn download(
    device: &BluetoothDevice,
    fingerprint: Option<&[u8]>,
    reference_year: i16,
    dives: &Array,
    on_dive: Option<&Function>,
    callback_error: &mut Option<JsValue>,
) -> Result<DownloadedIdentity, JsError> {
    let name = device
        .name()
        .ok_or_else(|| JsError::new("Pelagic BLE access requires the advertised name"))?;
    let raw = name
        .get(..2)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("EW"));
    let (service, write, notify) = if raw {
        (
            pelagic_atom2::VTX_SERVICE_UUID,
            pelagic_atom2::VTX_WRITE_UUID,
            pelagic_atom2::VTX_NOTIFY_UUID,
        )
    } else {
        (
            pelagic_atom2::SERVICE_UUID,
            pelagic_atom2::WRITE_UUID,
            pelagic_atom2::NOTIFY_UUID,
        )
    };
    let link = WebBluetoothLink::connect(device, service, write, notify).await?;
    let link = if raw {
        Link::Raw(VtxLink::new(link))
    } else {
        Link::Wrapped(BleLink::new(link))
    };
    let mut session = Atom2::connect(link, WebClock, Some(&name)).await?;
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
        parser_context: None,
    })
}
