//! The two legacy Oceanic cable protocols with identity retained for backup parsing.
use super::Download;
use divecomputer::protocol::{pelagic_veo250, pelagic_vtpro};
use divecomputer::transport::web::{WebClock, WebSerialStream};
use wasm_bindgen::JsError;

impl Download<'_> {
    pub(super) async fn veo(&mut self, stream: &mut WebSerialStream) -> Result<(), JsError> {
        let mut session = pelagic_veo250::Veo250::open(stream, WebClock).await?;
        let result = async {
            let identity = session.identify().await?;
            self.metadata.model_code = Some(identity.model.code());
            self.metadata.serial = Some(identity.serial.to_string());
            session
                .download(self.fingerprint, || false, |raw| self.emit(&raw))
                .await
        }
        .await;
        let closed = session.close().await;
        result?;
        closed?;
        Ok(())
    }
    pub(super) async fn vtpro(&mut self, stream: &mut WebSerialStream) -> Result<(), JsError> {
        // Only 500 AI needs a different startup. All MOD-mode models identify themselves.
        let selected = match self.metadata.model_code {
            Some(0x4151) => Some(pelagic_vtpro::Model::Ai500),
            Some(code) => {
                let _ = pelagic_vtpro::Model::from_code(code)?;
                None
            }
            None => None,
        };
        let mut session = pelagic_vtpro::VtPro::open(stream, WebClock, selected).await?;
        let result = async {
            let identity = session.identify(false).await?;
            self.metadata.model_code = Some(identity.model.code());
            self.metadata.serial = Some(identity.serial.to_string());
            session
                .download(self.fingerprint, || false, |raw| self.emit(&raw))
                .await
        }
        .await;
        let closed = session.close().await;
        result?;
        closed?;
        Ok(())
    }
}
