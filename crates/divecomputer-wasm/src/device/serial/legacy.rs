//! Serial sessions whose parsers require the identified model or header context.
use super::Download;
use crate::device::{ParserContext, metadata::LegacySuuntoModel};
use divecomputer_protocol::{
    cressi_edy, cressi_leonardo, sporasub_sp2, suunto_solution_eon, suunto_vyper,
};
use divecomputer_transport::web::{WebClock, WebSerialStream};
use wasm_bindgen::JsError;

impl Download<'_> {
    pub(super) async fn edy(&mut self, stream: &mut WebSerialStream) -> Result<(), JsError> {
        let mut session = cressi_edy::Session::open(stream, WebClock).await?;
        self.metadata.model_code = Some(match session.model() {
            cressi_edy::Model::Edy => 8,
            cressi_edy::Model::Archimede => 1,
            cressi_edy::Model::Iq700 => 5,
            _ => return Err(JsError::new("unsupported Cressi Edy model")),
        });
        let result = session.download(self.fingerprint).await;
        let closed = session.close().await;
        let records = result?;
        closed?;
        for raw in records {
            if self.emit(&raw).is_break() {
                break;
            }
        }
        Ok(())
    }
    pub(super) async fn leonardo(&mut self, stream: &mut WebSerialStream) -> Result<(), JsError> {
        let mut session = cressi_leonardo::Session::open(stream, WebClock).await?;
        let result = session.download(self.fingerprint).await;
        let _ = session.into_inner();
        let downloaded = result?;
        self.metadata.model_code = Some(u16::from(downloaded.identity.model));
        self.metadata.serial = Some(downloaded.identity.serial.to_string());
        for raw in downloaded.dives {
            if self.emit(&raw).is_break() {
                break;
            }
        }
        Ok(())
    }
    pub(super) async fn solution(&mut self, stream: &mut WebSerialStream) -> Result<(), JsError> {
        let Some(ParserContext::SuuntoLegacy { model }) = self.metadata.parser_context else {
            return Err(JsError::new(
                "Solution/EON requires an explicit parserContext model",
            ));
        };
        let model = match model {
            LegacySuuntoModel::Solution => suunto_solution_eon::Model::Solution,
            LegacySuuntoModel::Eon => suunto_solution_eon::Model::Eon,
        };
        let mut session = suunto_solution_eon::Session::open(stream, WebClock, model).await?;
        let result = session
            .download(self.fingerprint, |raw| self.emit(&raw))
            .await;
        let closed = session.close().await;
        result?;
        closed?;
        Ok(())
    }
    pub(super) async fn vyper(&mut self, stream: &mut WebSerialStream) -> Result<String, JsError> {
        let mut session = suunto_vyper::Session::open(stream, WebClock).await?;
        self.metadata.model_code = Some(u16::from(session.identity().model));
        self.metadata.serial = Some(session.identity().serial.clone());
        let firmware = session.identity().firmware.to_string();
        let result = session
            .download(self.fingerprint, |raw| self.emit(&raw))
            .await;
        let closed = session.close().await;
        result?;
        closed?;
        Ok(firmware)
    }
    pub(super) async fn sporasub(&mut self, stream: &mut WebSerialStream) -> Result<(), JsError> {
        let mut session = sporasub_sp2::Session::open(stream, WebClock).await?;
        self.metadata.serial = session
            .identity()
            .map(|identity| identity.serial.to_string());
        let result = session
            .download(self.fingerprint, |raw| self.emit(&raw))
            .await;
        let _ = session.close();
        result?;
        Ok(())
    }
}
