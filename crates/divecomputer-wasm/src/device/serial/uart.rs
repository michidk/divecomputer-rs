//! Cable UART sessions sharing the browser stream and lossless raw-record callbacks.
use super::Download;
use crate::device::ParserContext;
use divecomputer_core::{
    Error,
    bytes::Reader,
    dive::RawDive,
    transport::{SerialControl, SerialSettings},
};
use divecomputer_protocol::{cressi_goa, divesystem_idive as idive, seac_screen};
use divecomputer_transport::web::{WebClock, WebSerialStream};
use wasm_bindgen::JsError;

impl Download<'_> {
    pub(super) async fn goa(&mut self, stream: &mut WebSerialStream) -> Result<String, JsError> {
        let mut session = cressi_goa::Session::open(stream, WebClock).await?;
        let identity = session.identity();
        let canonical: Vec<u8> = Reader::new(&identity.raw)
            .slice(0, 9)?
            .iter()
            .copied()
            .chain(identity.format.to_le_bytes())
            .collect();
        self.metadata.parser_context = Some(ParserContext::Goa {
            identity: canonical
                .try_into()
                .map_err(|_| JsError::new("Goa identity context length"))?,
        });
        self.metadata.model_code = Some(u16::from(identity.model));
        self.metadata.serial = Some(identity.serial.to_string());
        let firmware = identity.firmware.to_string();
        let result = session.download(self.fingerprint).await;
        let closed = session.close().await;
        let records = result?;
        // Each record retains the complete index entry before its unchanged log bytes.
        for record in records {
            let mut data = record.entry.raw;
            data.extend_from_slice(record.dive.data());
            let raw = RawDive::new(record.dive.fingerprint().to_vec(), data);
            if self.emit(&raw).is_break() {
                break;
            }
        }
        closed?;
        Ok(firmware)
    }
    pub(super) async fn seac(&mut self, stream: &mut WebSerialStream) -> Result<String, JsError> {
        let mut session = seac_screen::Screen::open(stream, WebClock).await?;
        let result = async {
            let identity = session.identify().await?;
            self.metadata.model_code = Some(
                u16::try_from(identity.model)
                    .map_err(|_| Error::Unsupported("Seac model code range"))?,
            );
            self.metadata.serial = Some(identity.serial.to_string());
            let firmware = identity.firmware.to_string();
            session
                .download(self.fingerprint, || false, |raw| self.emit(&raw))
                .await?;
            Ok::<_, JsError>(firmware)
        }
        .await;
        let _ = session.close();
        result
    }
    pub(super) async fn idive(&mut self, stream: &mut WebSerialStream) -> Result<String, JsError> {
        let model = self
            .metadata
            .model_code
            .ok_or(Error::Unsupported("iDive serial setup requires modelCode"))?;
        let commands = if (0x02..=0x0b).contains(&model) {
            idive::CommandSet::IDive
        } else {
            idive::CommandSet::IX3m
        };
        stream.configure(SerialSettings::new(115_200)?).await?;
        let mut session = idive::Session::new(stream, WebClock, commands);
        let result = async {
            let identity = session.identify().await?;
            self.metadata.model_code = Some(identity.model);
            self.metadata.serial = Some(identity.serial.to_string());
            self.metadata.parser_context = Some(ParserContext::Idive {
                firmware: identity.firmware,
            });
            session
                .download(self.fingerprint, |raw| self.emit(&raw))
                .await?;
            Ok::<_, JsError>(identity.firmware.to_string())
        }
        .await;
        let _ = session.close();
        result
    }
}
