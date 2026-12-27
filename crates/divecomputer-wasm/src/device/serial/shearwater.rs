//! Shearwater SLIP sessions over an operating-system Bluetooth classic serial port.
use super::Download;
use divecomputer::protocol::shearwater::{Shearwater, Variant};
use divecomputer::transport::web::{WebClock, WebSerialStream};
use divecomputer::{
    Error,
    transport::{SerialControl, SerialSettings},
};
use wasm_bindgen::JsError;

impl Download<'_> {
    pub(super) async fn shearwater(
        &mut self,
        stream: &mut WebSerialStream,
    ) -> Result<String, JsError> {
        let code = self.metadata.model_code.ok_or(Error::Unsupported(
            "Shearwater cable requires explicit modelCode",
        ))?;
        let variant =
            match code {
                2 | 3 => Variant::V1,
                14 => Variant::V2,
                _ => return Err(Error::Unsupported(
                    "Shearwater serial choice must be Predator, Petrel-family V1 or Perdix 3 V2",
                )
                .into()),
            };
        stream.configure(SerialSettings::new(115_200)?).await?;
        let mut session = if code == 2 {
            Shearwater::connect_predator(stream, WebClock, variant).await?
        } else {
            Shearwater::connect(stream, WebClock, variant).await?
        };
        let result = async {
            let identity = session.identify().await?;
            self.metadata.model_code = Some(u16::from(identity.model().code()));
            self.metadata.serial = Some(format!("{:08X}", identity.serial()));
            let firmware = identity.firmware().to_string();
            session
                .download(&identity, self.fingerprint, || false, |raw| self.emit(&raw))
                .await?;
            Ok::<_, JsError>(firmware)
        }
        .await;
        let closed = session.close().await;
        let firmware = result?;
        closed?;
        Ok(firmware)
    }
}
