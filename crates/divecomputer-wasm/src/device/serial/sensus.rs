//! `ReefNet` clocks correlated at handshake and saved for offline parsing.
use super::Download;
use crate::device::{ParserContext, contexts};
use divecomputer::protocol::reefnet_sensus;
use divecomputer::transport::web::{WebClock, WebSerialStream};
use wasm_bindgen::JsError;

impl Download<'_> {
    pub(super) async fn sensus(&mut self, stream: &mut WebSerialStream) -> Result<String, JsError> {
        let model = contexts::sensus_model(self.metadata.model_code)?;
        let mut session = reefnet_sensus::Session::open(stream, WebClock, model).await?;
        let identity = session.identity();
        self.metadata.serial = Some(identity.serial.to_string());
        self.metadata.parser_context = Some(ParserContext::Sensus {
            firmware: identity.firmware,
            device_seconds: identity.device_seconds,
            host_unix_millis: contexts::clock_millis()?,
        });
        let result = session
            .download(self.fingerprint, || false, |raw| self.emit(&raw))
            .await;
        let closed = session.close().await;
        result?;
        closed?;
        Ok(identity.firmware.to_string())
    }
}
