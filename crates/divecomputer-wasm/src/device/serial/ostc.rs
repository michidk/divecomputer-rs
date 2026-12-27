//! Legacy dumps and generation-selected hwOS serial downloads.
use super::Download;
use crate::device::ParserContext;
use divecomputer::protocol::{hw_ostc_legacy, hw_ostc3};
use divecomputer::transport::web::{WebClock, WebSerialStream};
use wasm_bindgen::JsError;

impl Download<'_> {
    pub(super) async fn ostc_legacy(
        &mut self,
        stream: &mut WebSerialStream,
    ) -> Result<String, JsError> {
        if !matches!(
            self.metadata.parser_context,
            Some(ParserContext::OstcLegacy { .. })
        ) {
            return Err(JsError::new(
                "OSTC legacy requires explicit parserContext options",
            ));
        }
        let mut session = hw_ostc_legacy::Session::open_serial(stream, WebClock).await?;
        let result = session.dump().await;
        let _ = session.into_inner();
        let image = result?;
        self.metadata.model_code = Some(u16::from(image.identity.inferred_model));
        self.metadata.serial = Some(image.identity.serial.to_string());
        for raw in hw_ostc_legacy::extract(&image.raw, self.fingerprint)? {
            if self.emit(&raw).is_break() {
                break;
            }
        }
        Ok(image.identity.firmware.to_string())
    }
    pub(super) async fn ostc(&mut self, stream: &mut WebSerialStream) -> Result<(), JsError> {
        let Some(ParserContext::Ostc {
            generation,
            pre_093_extra_subtract,
            ..
        }) = self.metadata.parser_context
        else {
            return Err(JsError::new(
                "OSTC requires explicit parserContext generation",
            ));
        };
        let mut session =
            hw_ostc3::Session::open_serial(stream, WebClock, generation.wire()).await?;
        self.metadata.serial = Some(session.identity().serial.to_string());
        self.metadata.model_code = session.identity().model.map(u16::from);
        let options = hw_ostc3::DownloadOptions {
            pre_093_extra_subtract,
            ..hw_ostc3::DownloadOptions::default()
        };
        let result = session
            .download(options, self.fingerprint, || false, |raw| self.emit(&raw))
            .await;
        let closed = session.close().await;
        result?;
        closed?;
        Ok(())
    }
}
