//! Identification before selecting firmware-dependent memory and sample layouts.
use super::{Context, Model, Session, XenCrc, decode_reply, encode_command};
use crate::error::invalid;
use crate::{
    Error, Result,
    bytes::Reader,
    transport::{ByteStream, Clock, SerialControl, SerialSettings, read_exact},
};
use alloc::{vec, vec::Vec};
use core::time::Duration;

/// The two documented interpretations of extended samples, used only by A firmware.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum ExtendedSamples {
    /// Sixteen total bytes per sample.
    Sixteen,
    /// Four known bytes followed by fourteen unknown bytes.
    Eighteen,
}
/// INFO and MOREINFO identity, retaining the original twelve MOREINFO bytes.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Identity {
    /// Model reported by INFO.
    pub model: Model,
    /// Firmware key reported by INFO, without substitution.
    pub key: u32,
    /// Decimal serial at MOREINFO offset zero.
    pub serial: u32,
    /// Original MOREINFO words, including the disputed highest-dive-ID limit.
    pub more_info: [u8; 12],
}
/// Unidentified serial carriage, consumed when its validated format becomes a session.
pub struct Probe<S, C> {
    pub(super) stream: S,
    pub(super) clock: C,
    pub(super) failed: bool,
    paced: bool,
}
impl<S: ByteStream, C: Clock> Probe<S, C> {
    /// Wraps an already configured 9600 8N1 stream with DTR/RTS low.
    pub const fn new(stream: S, clock: C, paced: bool) -> Self {
        Self {
            stream,
            clock,
            failed: false,
            paced,
        }
    }
    /// Identifies model and firmware before selecting the memory layout.
    /// Extended sample policy applies only to firmware with the disputed A layout.
    ///
    /// # Errors
    /// Rejects unknown model/key pairs, corrupt replies and transport errors.
    pub async fn identify(
        mut self,
        extended: ExtendedSamples,
        xen_crc: XenCrc,
    ) -> Result<(Session<S, C>, Identity)> {
        let identity = self.information(None).await?;
        let context =
            Context::with_extended_policy(identity.model, identity.key, extended, xen_crc)?;
        Ok((
            Session {
                wire: self,
                context,
            },
            identity,
        ))
    }
    pub(super) async fn information(&mut self, expected: Option<Context>) -> Result<Identity> {
        if self.failed {
            return Err(invalid("failed session"));
        }
        self.failed = true;
        self.clock.sleep(Duration::from_millis(100)).await;
        self.stream.purge().await?;
        for _ in 0..60 {
            self.stream.write(&[0xaa; 100]).await?;
        }
        self.failed = false;
        let info = self.exchange(b"INFOINFOINFO", 6).await?;
        let reader = Reader::new(&info);
        let model = match Model::from_code(reader.u16_le(0)?) {
            Ok(model) => model,
            Err(error) => {
                self.failed = true;
                return Err(error);
            }
        };
        let key = reader.u32_le(2)?;
        if expected.is_some_and(|context| context.model != model || context.key != key) {
            self.failed = true;
            return Err(invalid("INFO disagrees with selected context"));
        }
        let more = self.exchange(b"MOREINFOMORE", 12).await?;
        let serial = Reader::new(&more).u32_le(0)?;
        Ok(Identity {
            model,
            key,
            serial,
            more_info: more.try_into().map_err(|_| invalid("MOREINFO length"))?,
        })
    }
    pub(super) async fn exchange(&mut self, text: &[u8], length: usize) -> Result<Vec<u8>> {
        if self.failed {
            return Err(invalid("failed/interrupted session"));
        }
        self.failed = true;
        let command = encode_command(text)?;
        for attempt in 0..3 {
            if self.paced {
                for b in &command {
                    self.stream.write(core::slice::from_ref(b)).await?;
                    self.clock.sleep(Duration::from_millis(10)).await;
                }
            } else {
                self.stream.write(&command).await?;
            }
            let mut frame = vec![0; length.saturating_add(3)];
            let result =
                match read_exact(&mut self.stream, &mut frame, Duration::from_secs(3)).await {
                    Ok(()) => decode_reply(&frame, length).map(<[u8]>::to_vec),
                    Err(error) => Err(error),
                };
            if result.is_ok() {
                self.failed = false;
                return result;
            }
            if attempt == 2 || !matches!(result, Err(Error::Timeout | Error::Protocol(_))) {
                return result;
            }
            self.clock.sleep(Duration::from_millis(100)).await;
            self.stream.purge().await?;
        }
        Err(invalid("command retry exhaustion"))
    }
}
impl<S: SerialControl, C: Clock> Probe<S, C> {
    /// Configures 9600 8N1 and clears DTR/RTS before identification.
    ///
    /// # Errors
    /// Propagates configuration and modem-line failures.
    pub async fn open_serial(mut stream: S, clock: C, paced: bool) -> Result<Self> {
        stream.configure(SerialSettings::new(9600)?).await?;
        stream.set_dtr(false).await?;
        stream.set_rts(false).await?;
        Ok(Self::new(stream, clock, paced))
    }
}
