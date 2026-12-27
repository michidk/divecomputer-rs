//! Raw SIR USB dongles, transport specification sections 6.2 and 6.3.
//! Register meanings and compatible-device initialization remain single-source.
use super::{IO_TIMEOUT, State, malformed};
use crate::error::invalid;
use crate::{
    Error, Result,
    irda::{SirDecoder, encode, link::Physical},
    transport::{
        BulkTransfer, BulkWrite, ControlRead, ControlRequest, ControlTransfer, MonotonicClock,
        PacketLink,
    },
};
use core::time::Duration;
/// Explicit register initialization convention, selected by verified USB identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Stir4200 {
    /// 066F:4200 and the documented 0DF8:0001 compatible convention.
    Standard,
    /// Alternate 1685:0200 initialization sequence.
    Compatible1685,
}
#[derive(Clone, Copy)]
enum Chip {
    Stir(Stir4200),
    McsTransferExperimental,
}
/// Raw SIR framing over selected `STIr4200` or experimental MCS7780 endpoints.
/// The host selects exact interfaces and endpoints. All frame FCS validation runs
/// in core. Interrupted operations require reconstructing the adapter. Use borrowed
/// USB handles and always await their close after dropping this adapter.
pub struct RawSir<L, C> {
    link: L,
    clock: C,
    chip: Chip,
    maximum: usize,
    packet_size: usize,
    extra_bofs: u8,
    decoder: SirDecoder,
    pending: Vec<u8>,
    offset: usize,
    state: State,
}
impl<L, C> RawSir<L, C> {
    /// Creates an unconfigured dongle. Maximum `IrLAP` frame length excludes FCS and
    /// must be 66..4096 bytes; `packet_size` is the actual bulk IN packet size, 1..1024.
    ///
    /// # Errors
    /// Invalid frame or packet limits before I/O.
    pub fn new(
        link: L,
        clock: C,
        variant: Stir4200,
        maximum: usize,
        packet_size: usize,
    ) -> Result<Self> {
        if !(66..=4096).contains(&maximum) || !(1..=1024).contains(&packet_size) {
            return Err(Error::Unsupported("raw IrDA frame or USB packet size"));
        }
        Ok(Self {
            link,
            clock,
            chip: Chip::Stir(variant),
            maximum,
            packet_size,
            extra_bofs: 11,
            decoder: SirDecoder::new(maximum)?,
            pending: Vec::new(),
            offset: 0,
            state: State::Unconfigured,
        })
    }
    /// Creates an experimental MCS7780 SIR carriage using one short USB transfer
    /// per escaped receive body, without wire BOF/EOF. Frame limits are 66..1024
    /// bytes. The host verifies VID:PID 9710:7780 and the actual packet size.
    /// Register initialization and receive boundaries remain hardware-unverified.
    ///
    /// # Errors
    /// Invalid frame or packet limits before I/O.
    pub fn mcs7780_transfer_experimental(
        link: L,
        clock: C,
        maximum: usize,
        packet_size: usize,
    ) -> Result<Self> {
        if !(66..=1024).contains(&maximum) {
            return Err(Error::Unsupported("MCS7780 SIR frame limit"));
        }
        let mut adapter = Self::new(link, clock, Stir4200::Standard, maximum, packet_size)?;
        adapter.chip = Chip::McsTransferExperimental;
        Ok(adapter)
    }
    /// Returns the USB backend for awaited cleanup, including after errors.
    #[must_use]
    pub fn into_inner(self) -> L {
        self.link
    }
    fn ready(&self) -> Result<()> {
        match self.state {
            State::Ready => Ok(()),
            State::Unconfigured => Err(Error::Unsupported("configure raw IrDA before use")),
            State::Interrupted => Err(Error::Transport(
                "raw IrDA operation failed or was interrupted; reconnect".into(),
            )),
        }
    }
}
impl<L: BulkTransfer + BulkWrite + ControlTransfer + ControlRead, C: MonotonicClock> RawSir<L, C> {
    async fn register(&mut self, register: u16, value: u16) -> Result<()> {
        self.link
            .control_out(
                ControlRequest::new(
                    0x40,
                    match self.chip {
                        Chip::Stir(_) => 3,
                        Chip::McsTransferExperimental => 0x0e,
                    },
                    value,
                    register,
                ),
                &[],
                IO_TIMEOUT,
            )
            .await
    }
    fn receive_capacity(&self) -> Result<usize> {
        if matches!(self.chip, Chip::Stir(_)) {
            return Ok(self.packet_size);
        }
        self.maximum
            .checked_add(2)
            .and_then(|n| n.checked_mul(2))
            .and_then(|n| n.checked_add(1))
            .and_then(|n| n.checked_add(self.packet_size.saturating_sub(1)))
            .and_then(|n| n.checked_div(self.packet_size))
            .and_then(|n| n.checked_mul(self.packet_size))
            .ok_or_else(malformed)
    }
    async fn receive_mcs(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        let deadline = self
            .clock
            .now()?
            .checked_add(timeout)
            .ok_or_else(malformed)?;
        let mut packet = vec![0; self.receive_capacity()?];
        for _ in 0..32 {
            let wait = deadline.saturating_sub(self.clock.now()?);
            if wait.is_zero() {
                return Err(Error::Timeout);
            }
            self.state = State::Interrupted;
            let count = match self.link.read_bulk(&mut packet, wait).await {
                Ok(count) => count,
                Err(Error::Timeout) => {
                    self.state = State::Ready;
                    return Err(Error::Timeout);
                }
                Err(error) => return Err(error),
            };
            if count == 0 {
                self.state = State::Ready;
                continue;
            }
            if count >= packet.len() {
                return Err(malformed());
            }
            let bytes = packet.get(..count).ok_or_else(malformed)?;
            if bytes.iter().any(|b| matches!(*b, 0xc0 | 0xc1)) {
                return Err(malformed());
            }
            let mut decoder = SirDecoder::new(self.maximum)?;
            decoder.push(0xc0)?;
            for byte in bytes {
                if decoder.push(*byte)?.is_some() {
                    return Err(malformed());
                }
            }
            let frame = decoder.push(0xc1)?.ok_or_else(malformed)?;
            self.state = State::Ready;
            return Ok(frame);
        }
        self.state = State::Interrupted;
        Err(malformed())
    }
    async fn drained(&mut self) -> Result<()> {
        let deadline = self
            .clock
            .now()?
            .checked_add(IO_TIMEOUT)
            .ok_or_else(malformed)?;
        for _ in 0..2048 {
            let wait = deadline.saturating_sub(self.clock.now()?);
            if wait.is_zero() {
                return Err(Error::Timeout);
            }
            let (request, length, busy) = match self.chip {
                Chip::Stir(_) => (ControlRequest::new(0xc0, 1, 0, 5), 3, 0x10),
                Chip::McsTransferExperimental => (ControlRequest::new(0xc0, 0x0f, 0, 7), 2, 1),
            };
            let mut status = [0; 3];
            let count = self
                .link
                .control_in(
                    request,
                    status.get_mut(..length).ok_or_else(malformed)?,
                    wait,
                )
                .await?;
            if count != length {
                return Err(invalid("raw IrDA TX status length"));
            }
            if status.first().is_some_and(|byte| byte & busy == 0) {
                return Ok(());
            }
            self.clock.sleep(Duration::from_millis(1)).await;
        }
        Err(Error::Timeout)
    }
}
impl<L: BulkTransfer + BulkWrite + ControlTransfer + ControlRead, C: MonotonicClock> Physical
    for RawSir<L, C>
{
    async fn configure(&mut self, baud: u32, extra_bofs: u8) -> Result<()> {
        if self.state == State::Interrupted {
            return Err(Error::Transport(
                "raw IrDA adapter requires reconnect".into(),
            ));
        }
        if !matches!(baud, 9600 | 19200 | 38400 | 57600 | 115_200) || extra_bofs > 48 {
            return Err(Error::Unsupported("raw IrDA SIR speed or BOFs"));
        }
        let initialize = self.state == State::Unconfigured;
        self.state = State::Interrupted;
        if initialize {
            let registers: &[(u16, u16)] = match self.chip {
                Chip::Stir(Stir4200::Standard) => &[
                    (3, 1),
                    (3, 0),
                    (4, 7),
                    (3, 0x58),
                    (2, 0x77),
                    (3, 0x40),
                    (1, 0x22),
                    (3, 0xc0),
                    (3, 0x40),
                    (3, 6),
                ],
                Chip::Stir(Stir4200::Compatible1685) => &[
                    (8, 0x15),
                    (4, 2),
                    (2, 0x77),
                    (1, 0x2a),
                    (3, 0x80),
                    (3, 0),
                    (4, 7),
                    (3, 0x40),
                ],
                Chip::McsTransferExperimental => &[
                    (0, 0xd722),
                    (4, 0),
                    (0, 0xd620),
                    (2, 0x0905),
                    (2, 0x0904),
                    (2, 0x0900),
                    (2, 0x0908),
                    (0, 0x5620),
                ],
            };
            for &(register, value) in registers {
                self.register(register, value).await?;
            }
        }
        let divisor = 1_152_000u32
            .checked_div(baud)
            .and_then(|v| v.checked_sub(1))
            .and_then(|v| u16::try_from(v).ok())
            .ok_or_else(malformed)?;
        match self.chip {
            Chip::Stir(_) => self.register(2, divisor).await?,
            Chip::McsTransferExperimental => {
                let code = match baud {
                    9600 => 0x20,
                    19200 => 0x40,
                    38400 => 0x60,
                    57600 => 0x80,
                    115_200 => 0xa0,
                    _ => return Err(malformed()),
                };
                let mode = 0x5600 | code;
                self.register(0, mode | 0x8000).await?;
                self.register(0, mode).await?;
            }
        }
        self.extra_bofs = extra_bofs;
        self.state = State::Ready;
        Ok(())
    }
}
impl<L: BulkTransfer + BulkWrite + ControlTransfer + ControlRead, C: MonotonicClock> PacketLink
    for RawSir<L, C>
{
    fn max_packet_len(&self) -> usize {
        self.maximum
    }
    async fn send(&mut self, frame: &[u8]) -> Result<()> {
        self.ready()?;
        if !(2..=self.maximum).contains(&frame.len()) {
            return Err(malformed());
        }
        let mut sir = encode(frame, self.extra_bofs)?;
        let data = match self.chip {
            Chip::Stir(_) => {
                let count = u16::try_from(sir.len()).map_err(|_| malformed())?;
                let mut data = vec![0x55, 0xaa];
                data.extend(count.to_le_bytes());
                data.extend(sir);
                data
            }
            Chip::McsTransferExperimental => {
                sir.insert(usize::from(self.extra_bofs), 0xc0);
                let total = sir
                    .len()
                    .checked_add(2)
                    .and_then(|n| u16::try_from(n).ok())
                    .ok_or_else(malformed)?;
                let mut data = total.to_le_bytes().to_vec();
                data.extend(sir);
                data
            }
        };
        self.state = State::Interrupted;
        self.link.write_bulk(&data, IO_TIMEOUT).await?;
        self.drained().await?;
        self.state = State::Ready;
        Ok(())
    }
    async fn receive(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        self.ready()?;
        if matches!(self.chip, Chip::McsTransferExperimental) {
            return self.receive_mcs(timeout).await;
        }
        let deadline = self
            .clock
            .now()?
            .checked_add(timeout)
            .ok_or_else(malformed)?;
        for _ in 0..16384 {
            while let Some(&byte) = self.pending.get(self.offset) {
                self.offset = self.offset.saturating_add(1);
                self.state = State::Interrupted;
                let frame = self.decoder.push(byte)?;
                self.state = State::Ready;
                if let Some(frame) = frame {
                    return Ok(frame);
                }
            }
            self.pending.clear();
            self.offset = 0;
            let wait = deadline.saturating_sub(self.clock.now()?);
            if wait.is_zero() {
                return Err(Error::Timeout);
            }
            let mut packet = vec![0; self.packet_size];
            self.state = State::Interrupted;
            let count = match self.link.read_bulk(&mut packet, wait).await {
                Ok(count) => count,
                Err(Error::Timeout) => {
                    self.state = State::Ready;
                    return Err(Error::Timeout);
                }
                Err(e) => return Err(e),
            };
            packet.get(..count).ok_or_else(malformed)?;
            packet.truncate(count);
            self.pending = packet;
            self.state = State::Ready;
        }
        self.state = State::Interrupted;
        Err(malformed())
    }
    async fn purge(&mut self) -> Result<()> {
        self.ready()?;
        self.state = State::Interrupted;
        self.pending.clear();
        self.offset = 0;
        self.decoder = SirDecoder::new(self.maximum)?;
        let mut packet = vec![0; self.receive_capacity()?];
        for _ in 0..32 {
            match self
                .link
                .read_bulk(&mut packet, Duration::from_millis(1))
                .await
            {
                Ok(0) | Err(Error::Timeout) => {
                    self.state = State::Ready;
                    return Ok(());
                }
                Ok(count) if count <= packet.len() => {}
                Ok(_) => return Err(malformed()),
                Err(e) => return Err(e),
            }
        }
        Err(invalid("raw IrDA purge did not become idle"))
    }
}
#[cfg(test)]
mod tests;
