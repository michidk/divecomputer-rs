//! Family-aware serial sessions over the user-selected browser port.
use super::{DownloadedIdentity, RawMetadata, emit};
use divecomputer::protocol::{
    citizen_aqualand, diverite_nitekq, mclean_extreme, pelagic_atom2, tecdiving_divecomputereu,
    zeagle_n2ition3,
};
use divecomputer::transport::web::{WebClock, WebSerialStream};
use divecomputer::{
    Error,
    transport::{SerialControl, SerialSettings},
};
use js_sys::{Array, Function};
use wasm_bindgen::prelude::*;
use web_sys::SerialPort;

mod aladin;
mod cochran;
mod legacy;
mod liquivision;
mod mares;
mod oceanic;
mod ostc;
mod profiles;
mod sensus;
mod shearwater;
mod smart;
mod uart;
pub use profiles::serial_profiles;

/// Downloads via a user-selected Web Serial port and always awaits port cleanup.
/// `metadata` names the family, optional modelCode, serial and parsing context.
/// Pelagic requires a modelCode for cable baud setup; identity is read from hardware.
/// Callbacks retain raw records when parsing fails or a later transfer is interrupted.
///
/// # Errors
/// Unsupported family/model, browser/line-control errors or malformed device data.
#[wasm_bindgen(js_name = downloadSerialDevice)]
pub async fn download_serial_device(
    port: SerialPort,
    metadata: JsValue,
    fingerprint: Option<Vec<u8>>,
    on_dive: Option<Function>,
) -> Result<JsValue, JsError> {
    let mut metadata: RawMetadata = serde_wasm_bindgen::from_value(metadata)?;
    if metadata.reference_year.is_none() {
        metadata.reference_year = Some(
            i16::try_from(js_sys::Date::new_0().get_utc_full_year())
                .map_err(|_| JsError::new("browser reference year"))?,
        );
    }
    let dives = Array::new();
    let mut callback_error = None;
    let mut stream = WebSerialStream::new(port);
    let result = Download {
        metadata: &mut metadata,
        fingerprint: fingerprint.as_deref(),
        dives: &dives,
        callback: on_dive.as_ref(),
        callback_error: &mut callback_error,
    }
    .run(&mut stream)
    .await;
    let closed = stream.close().await;
    let identity = result?;
    closed?;
    if let Some(error) = callback_error {
        return Err(JsError::new(&format!("onDive threw: {error:?}")));
    }
    identity.result(
        &metadata.family,
        metadata
            .reference_year
            .ok_or_else(|| JsError::new("missing serial reference year"))?,
        dives,
    )
}

struct Download<'a> {
    metadata: &'a mut RawMetadata,
    fingerprint: Option<&'a [u8]>,
    dives: &'a Array,
    callback: Option<&'a Function>,
    callback_error: &'a mut Option<JsValue>,
}
impl Download<'_> {
    fn emit(&mut self, raw: &divecomputer::dive::RawDive) -> core::ops::ControlFlow<()> {
        emit(
            raw,
            self.metadata,
            self.dives,
            self.callback,
            self.callback_error,
        )
    }
    async fn run(&mut self, stream: &mut WebSerialStream) -> Result<DownloadedIdentity, JsError> {
        let mut firmware = String::new();
        match self.metadata.family.as_str() {
            "liquivision-lynx" => firmware = self.liquivision(stream).await?,
            "uwatec-aladin-memomouse" => self.aladin(stream).await?,
            "cochran-commander" => self.cochran(stream).await?,
            "shearwater" => {
                firmware = self.shearwater(stream).await?;
            }
            "uwatec-smart" => self.smart(stream).await?,
            "mares-genius" => self.mares_genius(stream).await?,
            "mares-iconhd" => self.mares_memory(stream).await?,
            "mares-nemo-puck-darwin" => self.mares_legacy(stream).await?,
            "hw-ostc-legacy" => {
                firmware = self.ostc_legacy(stream).await?;
            }
            "hw-ostc3" => self.ostc(stream).await?,
            "reefnet-sensus" => {
                firmware = self.sensus(stream).await?;
            }
            "cressi-goa" => {
                firmware = self.goa(stream).await?;
            }
            "seac-screen" => {
                firmware = self.seac(stream).await?;
            }
            "divesystem-idive" => {
                firmware = self.idive(stream).await?;
            }
            "pelagic-veo250" => self.veo(stream).await?,
            "pelagic-vtpro" => self.vtpro(stream).await?,
            "suunto-d9" => {
                firmware = self.d9(stream).await?;
            }
            "pelagic-atom2" => self.pelagic(stream).await?,
            "cressi-edy" => self.edy(stream).await?,
            "cressi-leonardo" => self.leonardo(stream).await?,
            "suunto-solution-eon" => self.solution(stream).await?,
            "suunto-vyper" => {
                firmware = self.vyper(stream).await?;
            }
            "sporasub-sp2" => self.sporasub(stream).await?,
            "citizen-aqualand" => self.citizen(stream).await?,
            "diverite-nitekq" => self.nitekq(stream).await?,
            "zeagle-n2ition3" => self.zeagle(stream).await?,
            "mclean-extreme" => {
                firmware = self.mclean(stream).await?;
            }
            "tecdiving-divecomputereu" => self.tecdiving(stream).await?,
            _ => {
                return Err(JsError::new(
                    "Selected family's serial route is not implemented",
                ));
            }
        }
        Ok(DownloadedIdentity {
            model: self.metadata.family.clone(),
            code: self.metadata.model_code,
            serial: self.metadata.serial.clone(),
            firmware,
            cleanup_warning: None,
            parser_context: self.metadata.parser_context,
        })
    }
    async fn pelagic(&mut self, stream: &mut WebSerialStream) -> Result<(), JsError> {
        let model = pelagic_atom2::Model::from_code(self.metadata.model_code.ok_or(
            Error::Unsupported("Pelagic serial setup requires modelCode"),
        )?)?;
        let logbook = match self.metadata.parser_context {
            Some(super::ParserContext::Pelagic { logbook }) => logbook.protocol(),
            _ => pelagic_atom2::Logbook::Primary,
        };
        if logbook == pelagic_atom2::Logbook::I450tFreedive && model.code() != 0x4641 {
            return Err(JsError::new(
                "i450T freedive context requires modelCode 4641",
            ));
        }
        let link = pelagic_atom2::SerialLink::open(stream, &WebClock, model).await?;
        let mut session = pelagic_atom2::Atom2::connect(link, WebClock, None).await?;
        let result = async {
            let identity = session.identify().await?;
            self.metadata.model_code = Some(identity.model().code());
            self.metadata.serial = Some(identity.serial().into());
            session
                .download_logbook(
                    &identity,
                    logbook,
                    self.fingerprint,
                    || false,
                    |raw| self.emit(&raw),
                )
                .await
        }
        .await;
        let closed = session.close().await;
        result?;
        closed?;
        Ok(())
    }
    async fn citizen(&mut self, stream: &mut WebSerialStream) -> Result<(), JsError> {
        let mut session = citizen_aqualand::Session::open(stream, WebClock, 2048).await?;
        let result = session
            .download(self.fingerprint, || false, |raw| self.emit(&raw))
            .await;
        let closed = session.close().await;
        result?;
        closed?;
        Ok(())
    }
    async fn nitekq(&mut self, stream: &mut WebSerialStream) -> Result<(), JsError> {
        let mut session = diverite_nitekq::Session::open(stream, WebClock).await?;
        self.metadata.serial = Some(session.identity().serial.to_string());
        let result = session
            .download(self.fingerprint, || false, |raw| self.emit(&raw))
            .await;
        let closed = session.close().await;
        result?;
        closed?;
        Ok(())
    }
    async fn zeagle(&mut self, stream: &mut WebSerialStream) -> Result<(), JsError> {
        let mut session = zeagle_n2ition3::Session::open(stream).await?;
        let result = session
            .download(self.fingerprint, || false, |raw| self.emit(&raw))
            .await;
        let _ = session.into_inner();
        result?;
        Ok(())
    }
    async fn mclean(&mut self, stream: &mut WebSerialStream) -> Result<String, JsError> {
        let mut firmware = String::new();
        stream.configure(SerialSettings::new(115_200)?).await?;
        let mut session = mclean_extreme::Session::connect(stream, WebClock).await?;
        let result = async {
            let identity = session.identify().await?;
            firmware = identity.firmware.to_string();
            session
                .download(self.fingerprint, || false, |raw| self.emit(&raw))
                .await
        }
        .await;
        let closed = session.close().await;
        result?;
        closed?;
        Ok(firmware)
    }
    async fn tecdiving(&mut self, stream: &mut WebSerialStream) -> Result<(), JsError> {
        stream.configure(SerialSettings::new(115_200)?).await?;
        let mut session =
            tecdiving_divecomputereu::Session::connect(stream, WebClock, 1_000_000).await?;
        self.metadata.serial = Some(session.serial().to_string());
        let result = session
            .download(self.fingerprint, || false, |raw| self.emit(&raw))
            .await;
        let closed = session.close().await;
        result?;
        closed?;
        Ok(())
    }
}
