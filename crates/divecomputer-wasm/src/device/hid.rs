//! USB HID application routes with awaited browser device cleanup.
use super::{DownloadedIdentity, ParserContext, RawMetadata, contexts, emit};
use divecomputer::protocol::{suunto_eonsteel as eon, uwatec_smart as smart};
use divecomputer::transport::web::{HidReports, WebClock, WebHidLink};
use divecomputer::{Error, transport::PacketLink};
use js_sys::{Array, Function};
use wasm_bindgen::prelude::*;
use web_sys::HidDevice;

/// Downloads from a WebHID device chosen during a user gesture.
/// `handshake` must be `required` or `skip` for Uwatec, whose sources disagree.
/// Suunto requires no handshake option. Only documented USB identities are accepted.
/// Every opened device is closed before returning, including after protocol errors.
///
/// # Errors
/// Unsupported USB identity, missing handshake choice, protocol or browser errors.
#[wasm_bindgen(js_name = downloadHidDevice)]
pub async fn download_hid_device(
    device: HidDevice,
    handshake: Option<String>,
    fingerprint: Option<Vec<u8>>,
    on_dive: Option<Function>,
) -> Result<JsValue, JsError> {
    let (family, reports) = match (device.vendor_id(), device.product_id()) {
        (0x1493, 0x0030 | 0x0033 | 0x0035 | 0x0036) => ("suunto-eonsteel", HidReports::Suunto),
        (0xc251, 0x2006) | (0x2e6c, 0x3201 | 0x3211 | 0x4201) => {
            ("uwatec-smart", HidReports::Uwatec)
        }
        _ => return Err(Error::Unsupported("USB HID device identity").into()),
    };
    let handshake = match (family, handshake.as_deref()) {
        ("suunto-eonsteel", None) | ("uwatec-smart", Some("skip")) => smart::Handshake::Skip,
        ("uwatec-smart", Some("required")) => smart::Handshake::Required,
        _ => return Err(Error::Unsupported("HID handshake policy").into()),
    };
    let mut link = WebHidLink::open(device.clone(), reports).await?;
    let dives = Array::new();
    let mut callback_error = None;
    let mut download = Download {
        dives: &dives,
        callback: on_dive.as_ref(),
        callback_error: &mut callback_error,
    };
    let result = if family == "suunto-eonsteel" {
        download.eon(&mut link, fingerprint.as_deref()).await
    } else {
        download
            .smart(&mut link, handshake, fingerprint.as_deref())
            .await
    };
    let closed = link.close().await;
    let mut identity = result?;
    closed?;
    if let Some(error) = callback_error {
        return Err(JsError::new(&format!("onDive threw: {error:?}")));
    }
    identity.model = device.product_name();
    identity.result(
        family,
        i16::try_from(js_sys::Date::new_0().get_utc_full_year())
            .map_err(|_| JsError::new("browser reference year"))?,
        dives,
    )
}
struct Download<'a> {
    dives: &'a Array,
    callback: Option<&'a Function>,
    callback_error: &'a mut Option<JsValue>,
}
impl Download<'_> {
    async fn eon(
        &mut self,
        link: &mut impl PacketLink,
        fingerprint: Option<&[u8]>,
    ) -> Result<DownloadedIdentity, JsError> {
        let mut session = eon::Session::new(link, WebClock, eon::Carriage::Hid);
        let identity = session.identify().await?;
        let metadata = RawMetadata {
            family: "suunto-eonsteel".into(),
            model_code: None,
            serial: Some(identity.serial.clone()),
            reference_year: None,
            parser_context: None,
        };
        let result = session
            .download(
                &identity,
                fingerprint,
                || false,
                |raw| {
                    emit(
                        &raw,
                        &metadata,
                        self.dives,
                        self.callback,
                        self.callback_error,
                    )
                },
            )
            .await;
        let _ = session.into_inner();
        result?;
        Ok(DownloadedIdentity {
            model: String::new(),
            code: None,
            serial: metadata.serial,
            firmware: format!("{:08X}", identity.firmware),
            cleanup_warning: None,
            parser_context: None,
        })
    }
    async fn smart(
        &mut self,
        link: &mut impl PacketLink,
        handshake: smart::Handshake,
        fingerprint: Option<&[u8]>,
    ) -> Result<DownloadedIdentity, JsError> {
        super::check_fingerprint(fingerprint, 4, "Uwatec fingerprint must contain four bytes")?;
        let mut session = smart::Session::new(smart::Packets::new(link, smart::PacketRoute::Hid));
        let identity = session.identify(&WebClock, handshake).await?;
        let metadata = RawMetadata {
            family: "uwatec-smart".into(),
            model_code: Some(u16::from(identity.model.code())),
            serial: Some(identity.serial.to_string()),
            reference_year: None,
            parser_context: Some(ParserContext::Uwatec {
                serial_handshake: None,
                device_ticks: identity.clock_ticks,
                host_unix_millis: contexts::clock_millis()?,
            }),
        };
        let result = session
            .download(
                16 * 1024 * 1024,
                fingerprint,
                || false,
                |raw| {
                    emit(
                        &raw,
                        &metadata,
                        self.dives,
                        self.callback,
                        self.callback_error,
                    )
                },
            )
            .await;
        let _ = session.into_inner();
        result?;
        Ok(DownloadedIdentity {
            model: String::new(),
            code: metadata.model_code,
            serial: metadata.serial,
            firmware: String::new(),
            cleanup_warning: None,
            parser_context: metadata.parser_context,
        })
    }
}
