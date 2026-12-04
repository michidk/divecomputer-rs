//! Mares binary memory and legacy push/ASCII cable downloads.
use super::Download;
use crate::device::ParserContext;
use divecomputer_core::Error;
use divecomputer_protocol::{mares_iconhd as memory, mares_nemo_puck_darwin as legacy};
use divecomputer_transport::web::{WebClock, WebSerialStream};
use wasm_bindgen::JsError;

impl Download<'_> {
    pub(super) async fn mares_memory(
        &mut self,
        stream: &mut WebSerialStream,
    ) -> Result<(), JsError> {
        let Some(ParserContext::MaresMemory { model }) = self.metadata.parser_context else {
            return Err(Error::Unsupported(
                "Mares memory download requires explicit model context",
            )
            .into());
        };
        let mut session = memory::Session::open_serial(stream, WebClock, model.protocol()).await?;
        let result = session
            .download(self.fingerprint, |raw| self.emit(&raw))
            .await;
        let _ = session.close();
        result?;
        Ok(())
    }
    pub(super) async fn mares_legacy(
        &mut self,
        stream: &mut WebSerialStream,
    ) -> Result<(), JsError> {
        let Some(ParserContext::MaresLegacy { variant }) = self.metadata.parser_context else {
            return Err(Error::Unsupported(
                "Legacy Mares download requires explicit variant context",
            )
            .into());
        };
        let mut session =
            legacy::Session::open_serial(stream, WebClock, variant.protocol()).await?;
        let result = session.dump(|| false).await;
        let _ = session.close();
        if let Some((context, image)) = result? {
            self.metadata.model_code = Some(u16::from(context.model));
            for raw in legacy::extract(&image, context, self.fingerprint)? {
                if self.emit(&raw).is_break() {
                    break;
                }
            }
        }
        Ok(())
    }
}
