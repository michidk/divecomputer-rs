//! Echoed infrared cradle transport, distinct from Uwatec BLE packet framing.
use super::Download;
use crate::device::{ParserContext, contexts};
use divecomputer_core::{
    Error,
    transport::{SerialControl, SerialSettings},
};
use divecomputer_protocol::uwatec_smart::{Serial, SerialChecksum, Session};
use divecomputer_transport::web::{WebClock, WebSerialStream};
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
        let since = self
            .fingerprint
            .map(|bytes| <[u8; 4]>::try_from(bytes).map(u32::from_le_bytes))
            .transpose()
            .map_err(|_| Error::Unsupported("Uwatec fingerprint must contain four bytes"))?
            .unwrap_or(0);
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
            for raw in session.download(since, 16 * 1024 * 1024).await? {
                if self.emit(&raw).is_break() {
                    break;
                }
            }
            Ok::<_, JsError>(())
        }
        .await;
        let _ = session.close().close();
        result
    }
}
