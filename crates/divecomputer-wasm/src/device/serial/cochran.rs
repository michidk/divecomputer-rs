//! Paced Cochran commands and model-specific baud changes over Web Serial.
use super::Download;
use crate::device::{ParserContext, metadata::cochran};
use divecomputer_core::Error;
use divecomputer_protocol::cochran_commander::Session;
use divecomputer_transport::web::{WebClock, WebSerialStream};
use wasm_bindgen::JsError;

impl Download<'_> {
    pub(super) async fn cochran(&mut self, stream: &mut WebSerialStream) -> Result<(), JsError> {
        let Some(ParserContext::Cochran {
            epoch,
            write_head,
            emc_cycle,
        }) = self.metadata.parser_context
        else {
            return Err(Error::Unsupported(
                "Cochran download requires explicit interpretation context",
            )
            .into());
        };
        let context = cochran::context(self.metadata.model_code, epoch, write_head, emc_cycle)?;
        let mut session = Session::new(stream, WebClock, context);
        let result = async {
            session.identify().await?;
            session
                .download(self.fingerprint, || false, |raw| self.emit(&raw))
                .await?;
            Ok::<_, JsError>(())
        }
        .await;
        let _ = session.close();
        result
    }
}
