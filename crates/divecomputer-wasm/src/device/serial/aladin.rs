//! One-shot Aladin and Memomouse cable transfers with clock-aware raw backups.
use super::Download;
use crate::device::{ParserContext, contexts, metadata::aladin::Route};
use core::ops::ControlFlow;
use divecomputer_core::Error;
use divecomputer_protocol::uwatec_aladin_memomouse::Session;
use divecomputer_transport::web::{WebClock, WebSerialStream};
use wasm_bindgen::JsError;

impl Download<'_> {
    pub(super) async fn aladin(&mut self, stream: &mut WebSerialStream) -> Result<(), JsError> {
        let Some(ParserContext::Aladin { route, .. }) = self.metadata.parser_context else {
            return Err(
                Error::Unsupported("Aladin download requires explicit transfer route").into(),
            );
        };
        let since = self
            .fingerprint
            .map(|bytes| <[u8; 4]>::try_from(bytes).map(u32::from_le_bytes))
            .transpose()
            .map_err(|_| Error::Unsupported("Aladin fingerprint must contain four bytes"))?;
        let host = contexts::clock_millis()?;
        let mut records = Vec::new();
        let mut collect = |raw| {
            records.push(raw);
            ControlFlow::Continue(())
        };
        let (result, closed) = match route {
            Route::Direct => {
                let mut session = Session::aladin(stream).await?;
                let result = session.download_aladin(64, since, &mut collect).await;
                (result, session.close().await.map(|_| ()))
            }
            Route::Memomouse => {
                let mut session = Session::memomouse(stream, &WebClock, 8, 65535).await?;
                let result = session
                    .download_memomouse(since.unwrap_or(0), 8, 65535, 4096, &mut collect)
                    .await;
                (result, session.close().await.map(|_| ()))
            }
        };
        self.metadata.parser_context = Some(ParserContext::Aladin {
            route,
            device_ticks: result.as_ref().ok().copied(),
            host_unix_millis: Some(host),
        });
        for raw in records {
            if self.emit(&raw).is_break() {
                break;
            }
        }
        result?;
        closed?;
        Ok(())
    }
}
