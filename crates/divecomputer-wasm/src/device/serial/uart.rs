//! Cable UART sessions sharing the browser stream and lossless raw-record callbacks.
use super::Download;
use crate::device::ParserContext;
use divecomputer::protocol::{cressi_goa, divesystem_idive as idive, seac_screen};
use divecomputer::transport::web::{WebClock, WebSerialStream};
use divecomputer::{
    Error,
    transport::{SerialControl, SerialSettings},
};
use wasm_bindgen::JsError;

impl Download<'_> {
    pub(super) async fn goa(&mut self, stream: &mut WebSerialStream) -> Result<String, JsError> {
        let mut session = cressi_goa::Session::open(stream, WebClock).await?;
        let identity = session.identity();
        self.metadata.parser_context = Some(ParserContext::Goa {
            identity: crate::device::contexts::goa_identity(identity)?,
        });
        self.metadata.model_code = Some(u16::from(identity.model));
        self.metadata.serial = Some(identity.serial.to_string());
        let firmware = identity.firmware.to_string();
        let result = session
            .download(
                self.fingerprint,
                || false,
                |record| self.emit(&crate::device::contexts::goa_backup(record)),
            )
            .await;
        let closed = session.close().await;
        result?;
        closed?;
        Ok(firmware)
    }
    pub(super) async fn seac(&mut self, stream: &mut WebSerialStream) -> Result<String, JsError> {
        let mut session = seac_screen::Screen::open(stream, WebClock).await?;
        let result = async {
            let identity = session.identify().await?;
            self.metadata.model_code = Some(
                u16::try_from(identity.model)
                    .map_err(|_| Error::Unsupported("Seac model code range"))?,
            );
            self.metadata.serial = Some(identity.serial.to_string());
            let firmware = identity.firmware.to_string();
            session
                .download(self.fingerprint, || false, |raw| self.emit(&raw))
                .await?;
            Ok::<_, JsError>(firmware)
        }
        .await;
        let _ = session.into_inner();
        result
    }
    pub(super) async fn idive(&mut self, stream: &mut WebSerialStream) -> Result<String, JsError> {
        let model = self
            .metadata
            .model_code
            .ok_or(Error::Unsupported("iDive serial setup requires modelCode"))?;
        let commands = if (0x02..=0x0b).contains(&model) {
            idive::CommandSet::IDive
        } else {
            idive::CommandSet::IX3m
        };
        stream.configure(SerialSettings::new(115_200)?).await?;
        let mut session = idive::Session::new(stream, WebClock, commands);
        let result = async {
            let identity = session.identify().await?;
            self.metadata.model_code = Some(identity.model);
            self.metadata.serial = Some(identity.serial.to_string());
            self.metadata.parser_context = Some(ParserContext::Idive {
                firmware: identity.firmware,
            });
            session
                .download(self.fingerprint, || false, |raw| self.emit(&raw))
                .await?;
            Ok::<_, JsError>(identity.firmware.to_string())
        }
        .await;
        let _ = session.into_inner();
        result
    }
}
