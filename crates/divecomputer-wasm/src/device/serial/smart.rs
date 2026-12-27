//! Echoed infrared cradle transport, distinct from Uwatec BLE packet framing.
use super::Download;
use crate::device::{ParserContext, contexts};
use divecomputer::protocol::uwatec_smart::{Serial, SerialChecksum, Session};
use divecomputer::transport::web::{WebClock, WebSerialStream};
use divecomputer::{
    Error,
    transport::{SerialControl, SerialSettings},
};
use wasm_bindgen::JsError;

impl Download<'_> {
    pub(super) async fn smart(&mut self, stream: &mut WebSerialStream) -> Result<(), JsError> {
        let Some(ParserContext::Uwatec {
            serial_handshake: Some(handshake),
            ..
        }) = self.metadata.parser_context
        else {
            return Err(
                Error::Unsupported("Uwatec cradle requires explicit serialHandshake").into(),
            );
        };
        crate::device::check_fingerprint(
            self.fingerprint,
            4,
            "Uwatec fingerprint must contain four bytes",
        )?;
        stream.configure(SerialSettings::new(57_600)?).await?;
        let mut session = Session::new(Serial::new(stream, SerialChecksum::Either));
        let result = async {
            let identity = session.identify(&WebClock, handshake.protocol()).await?;
            self.metadata.model_code = Some(u16::from(identity.model.code()));
            self.metadata.serial = Some(identity.serial.to_string());
            self.metadata.parser_context = Some(ParserContext::Uwatec {
                device_ticks: identity.clock_ticks,
                host_unix_millis: contexts::clock_millis()?,
                serial_handshake: Some(handshake),
            });
            session
                .download(
                    16 * 1024 * 1024,
                    self.fingerprint,
                    || false,
                    |raw| self.emit(&raw),
                )
                .await?;
            Ok::<_, JsError>(())
        }
        .await;
        let _ = session.into_inner().into_inner();
        result
    }
}
