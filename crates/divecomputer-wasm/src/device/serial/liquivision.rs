//! Liquivision cable identification followed by firmware-dependent memory extraction.
use super::Download;
use crate::device::ParserContext;
use divecomputer_core::Error;
use divecomputer_protocol::liquivision_lynx::Probe;
use divecomputer_transport::web::{WebClock, WebSerialStream};
use wasm_bindgen::JsError;

impl Download<'_> {
    pub(super) async fn liquivision(
        &mut self,
        stream: &mut WebSerialStream,
    ) -> Result<String, JsError> {
        let Some(ParserContext::Liquivision {
            extended,
            xen_crc,
            pacing,
            ..
        }) = self.metadata.parser_context
        else {
            return Err(Error::Unsupported(
                "Liquivision download requires explicit sample, CRC and pacing policies",
            )
            .into());
        };
        let probe = Probe::open_serial(stream, WebClock, pacing.is_paced()).await?;
        let (mut session, identity) = probe
            .identify(extended.protocol(), xen_crc.protocol())
            .await?;
        self.metadata.model_code = Some(identity.model.code());
        self.metadata.serial = Some(identity.serial.to_string());
        self.metadata.parser_context = Some(ParserContext::Liquivision {
            key: Some(identity.key),
            extended,
            xen_crc,
            pacing,
        });
        let result = session
            .download(self.fingerprint, || false, |raw| self.emit(&raw))
            .await;
        let finished = session.finish().await;
        let _ = session.into_inner();
        result?;
        finished?;
        Ok(format!("{:08X}", identity.key))
    }
}
