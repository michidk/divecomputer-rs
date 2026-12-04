//! Pre-HXN PL2303 initialization from serial transport specification section 2.3.
//! Common line coding and byte-stream behavior remain in the shared USB UART adapter.
use super::{Bridge, CONTROL_TIMEOUT, UsbSerial, line_format};
use core::time::Duration;
use divecomputer_core::{
    Error, Result,
    transport::{
        BulkTransfer, BulkWrite, ByteStream, ControlRead, ControlRequest, ControlTransfer,
        MonotonicClock, SerialControl, SerialSettings,
    },
};
enum Initialization {
    Read(u16),
    Write(u16, u16),
}
/// Explicit pre-HXN register and pipe-reset convention. No chip detection is inferred.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Pl2303Generation {
    /// Original legacy chips, using endpoint halt clearing and initialization value 24.
    Legacy,
    /// Pre-HXN HX-family chips, using vendor pipe resets and initialization value 44.
    Hx,
}
/// A pre-HXN PL2303 stream with checked vendor initialization and no automatic flow control.
/// The host verifies device generation, interface zero and selected bulk endpoints.
/// HXN, multi-port variants, interrupt status and arbitrary divisor rates remain unsupported.
/// Canceled operations poison the shared stream. Retain borrowed USB handles for cleanup.
pub struct Pl2303<L, C> {
    serial: UsbSerial<L, C>,
    generation: Pl2303Generation,
    endpoints: (u8, u8),
}
impl<L, C> Pl2303<L, C> {
    /// Returns the USB backend for awaited cleanup, including after errors.
    #[must_use]
    pub fn into_inner(self) -> L {
        self.serial.into_inner()
    }
}
impl<L: BulkTransfer + BulkWrite + ControlTransfer + ControlRead, C: MonotonicClock> Pl2303<L, C> {
    /// Initializes a selected pre-HXN chip and configures serial framing.
    /// `endpoints` contains full bulk IN and OUT addresses. `packet_size` is the
    /// actual IN packet size. Writes use a two-second timeout. Interface zero is required.
    /// Pass a borrowed USB backend so initialization errors cannot prevent cleanup.
    ///
    /// # Errors
    /// Invalid endpoints, packet size, unsupported settings, short vendor reads or USB errors.
    pub async fn open(
        link: L,
        clock: C,
        generation: Pl2303Generation,
        endpoints: (u8, u8),
        packet_size: usize,
        settings: SerialSettings,
    ) -> Result<Self> {
        if !(0x81..=0x8f).contains(&endpoints.0) || !(1..=15).contains(&endpoints.1) {
            return Err(Error::Unsupported("PL2303 bulk endpoint addresses"));
        }
        validate(settings)?;
        let mut serial = UsbSerial::new(
            link,
            clock,
            Bridge::CdcAcm {
                control_interface: 0,
            },
            packet_size,
            CONTROL_TIMEOUT,
        )?;
        serial.poisoned = true;
        // The sequence is data from the specification, not a chip detection heuristic.
        use Initialization::{Read, Write};
        for step in [
            Read(0x8484),
            Write(0x0404, 0),
            Read(0x8484),
            Read(0x8383),
            Read(0x8484),
            Write(0x0404, 1),
            Read(0x8484),
            Read(0x8383),
            Write(0, 1),
            Write(1, 0),
        ] {
            match step {
                Read(value) => {
                    let _ = register(&mut serial.link, value).await?;
                }
                Write(value, index) => serial.request(0x40, 1, value, index, &[]).await?,
            }
        }
        serial
            .request(
                0x40,
                1,
                2,
                match generation {
                    Pl2303Generation::Legacy => 0x24,
                    Pl2303Generation::Hx => 0x44,
                },
                &[],
            )
            .await?;
        let mut port = Self {
            serial,
            generation,
            endpoints,
        };
        port.reset_pipes().await?;
        port.serial.poisoned = false;
        port.configure(settings).await?;
        Ok(port)
    }
    async fn reset_pipes(&mut self) -> Result<()> {
        match self.generation {
            Pl2303Generation::Legacy => {
                for endpoint in [self.endpoints.0, self.endpoints.1] {
                    self.serial
                        .request(2, 1, 0, u16::from(endpoint), &[])
                        .await?;
                }
            }
            Pl2303Generation::Hx => {
                for register in [8, 9] {
                    self.serial.request(0x40, 1, register, 0, &[]).await?;
                }
            }
        }
        Ok(())
    }
}
async fn register(link: &mut impl ControlRead, value: u16) -> Result<u8> {
    let mut byte = [0];
    let count = link
        .control_in(
            ControlRequest::new(0xc0, 1, value, 0),
            &mut byte,
            CONTROL_TIMEOUT,
        )
        .await?;
    if count != 1 {
        return Err(Error::Protocol(
            "PL2303 vendor register reply length".into(),
        ));
    }
    byte.first()
        .copied()
        .ok_or_else(|| Error::Protocol("PL2303 register buffer".into()))
}
fn validate(settings: SerialSettings) -> Result<()> {
    let _ = line_format(settings)?;
    if !matches!(
        settings.baud_rate(),
        1200 | 2400 | 4800 | 9600 | 19200 | 38400 | 57600 | 115_200 | 230_400 | 460_800 | 921_600
    ) {
        return Err(Error::Unsupported("PL2303 standard baud rate"));
    }
    Ok(())
}
impl<L: BulkTransfer + BulkWrite + ControlTransfer + ControlRead, C: MonotonicClock> ByteStream
    for Pl2303<L, C>
{
    async fn read(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize> {
        self.serial.read(buffer, timeout).await
    }
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        self.serial.write(data).await
    }
    async fn purge(&mut self) -> Result<()> {
        self.serial.ready()?;
        self.serial.poisoned = true;
        self.reset_pipes().await?;
        self.serial.pending.clear();
        self.serial.offset = 0;
        self.serial.poisoned = false;
        if self.generation == Pl2303Generation::Legacy {
            self.serial.purge().await?;
        }
        Ok(())
    }
}
impl<L: BulkTransfer + BulkWrite + ControlTransfer + ControlRead, C: MonotonicClock> SerialControl
    for Pl2303<L, C>
{
    async fn configure(&mut self, settings: SerialSettings) -> Result<()> {
        validate(settings)?;
        self.serial.configure(settings).await?;
        self.serial.poisoned = true;
        let flags = register(&mut self.serial.link, 0x80).await? & 15;
        self.serial
            .request(0x40, 1, 0, u16::from(flags), &[])
            .await?;
        self.serial.poisoned = false;
        Ok(())
    }
    async fn set_dtr(&mut self, level: bool) -> Result<()> {
        self.serial.set_dtr(level).await
    }
    async fn set_rts(&mut self, level: bool) -> Result<()> {
        self.serial.set_rts(level).await
    }
    async fn send_break(&mut self, duration: Duration) -> Result<()> {
        self.serial.send_break(duration).await
    }
}
#[cfg(test)]
mod tests;
