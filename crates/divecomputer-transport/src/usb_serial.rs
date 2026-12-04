//! Direct USB UART bridges from the [serial transport specification](https://michidk.github.io/divecomputer-rs/spec/transports/serial.html).
//! The host selects exact interfaces and endpoints. This module never guesses chip identity.
use core::{num::NonZeroU8, time::Duration};
use divecomputer_core::{
    Error, Result,
    transport::{
        BulkTransfer, BulkWrite, ByteStream, ControlRequest, ControlTransfer, DataBits,
        FlowControl, MonotonicClock, Parity, SerialControl, SerialSettings, StopBits,
    },
};

const CONTROL_TIMEOUT: Duration = Duration::from_secs(2);
/// FT232B/R divisor and interface addressing. Older AM and high-speed chips are unsupported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FtdiPort {
    /// A single-port chip, using port index zero and divisor bit 16 in index bit zero.
    Single,
    /// A multi-port channel, using one-based port numbering and divisor bit 16 in index bit 8.
    Channel(NonZeroU8),
}
/// Explicit USB UART request convention. These are not VID/PID discovery rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Bridge {
    /// FT232B/R-compatible requests and a two-byte status header on every USB packet.
    Ftdi(FtdiPort),
    /// `CP210x` interface-recipient requests, including CP2102N configuration restoration after purge.
    Cp210x {
        /// USB interface number.
        interface: u8,
    },
    /// CDC ACM class requests to the communications interface, with data on the selected bulk interface.
    CdcAcm {
        /// Communications interface number.
        control_interface: u8,
    },
}
/// A USB UART byte stream with line configuration, modem outputs and timed BREAK.
/// `link` must preserve bulk transfer boundaries, and use the exact endpoint packet size.
/// Interrupted mutations or reads require reconnecting. Always await the underlying link's
/// close, including after an adapter error, by passing a borrowed link or using `into_inner`.
pub struct UsbSerial<L, C> {
    link: L,
    clock: C,
    bridge: Bridge,
    packet_size: usize,
    write_timeout: Duration,
    settings: Option<SerialSettings>,
    dtr: bool,
    rts: bool,
    pending: Vec<u8>,
    offset: usize,
    poisoned: bool,
}
impl<L, C> UsbSerial<L, C> {
    /// Constructs an unconfigured bridge. Call `configure` before reading, writing or changing lines.
    /// `packet_size` must be the actual bulk IN packet size from 1 through 1024, or
    /// at least 2 for FTDI. Each input transfer allocates exactly that many bytes.
    ///
    /// # Errors
    /// Rejects invalid packet sizes or a zero write timeout before USB I/O.
    pub fn new(
        link: L,
        clock: C,
        bridge: Bridge,
        packet_size: usize,
        write_timeout: Duration,
    ) -> Result<Self> {
        if !(1..=1024).contains(&packet_size)
            || matches!(bridge, Bridge::Ftdi(_)) && packet_size < 2
            || write_timeout.is_zero()
        {
            return Err(Error::Unsupported("USB UART packet size or write timeout"));
        }
        Ok(Self {
            link,
            clock,
            bridge,
            packet_size,
            write_timeout,
            settings: None,
            dtr: false,
            rts: false,
            pending: Vec::new(),
            offset: 0,
            poisoned: false,
        })
    }
    /// Returns ownership of the link for awaited cleanup, even after an error.
    #[must_use]
    pub fn into_inner(self) -> L {
        self.link
    }
    fn ready(&self) -> Result<()> {
        if self.poisoned {
            Err(Error::Transport(
                "USB UART operation failed or was interrupted; reconnect".into(),
            ))
        } else if self.settings.is_none() {
            Err(Error::Unsupported("configure USB UART before use"))
        } else {
            Ok(())
        }
    }
}
impl<L: BulkTransfer + BulkWrite + ControlTransfer, C: MonotonicClock> UsbSerial<L, C> {
    async fn request(
        &mut self,
        kind: u8,
        command: u8,
        value: u16,
        index: u16,
        data: &[u8],
    ) -> Result<()> {
        self.link
            .control_out(
                ControlRequest::new(kind, command, value, index),
                data,
                CONTROL_TIMEOUT,
            )
            .await
    }
    async fn apply_settings(&mut self, settings: SerialSettings, initialize: bool) -> Result<()> {
        let format = line_format(settings)?;
        match self.bridge {
            Bridge::Ftdi(port) => {
                let (value, index) = ftdi_baud(settings.baud_rate(), port)?;
                let port = port_number(port);
                if initialize {
                    self.request(0x40, 0, 0, port, &[]).await?;
                }
                self.request(0x40, 3, value, index, &[]).await?;
                self.request(0x40, 4, format, port, &[]).await?;
                self.request(0x40, 2, 0, port, &[]).await?;
                self.request(0x40, 9, 2, port, &[]).await?;
            }
            Bridge::Cp210x { interface } => {
                let index = u16::from(interface);
                if initialize {
                    self.request(0x41, 0, 1, index, &[]).await?;
                }
                self.request(0x41, 0x1e, 0, index, &settings.baud_rate().to_le_bytes())
                    .await?;
                let bits = (format & 255) << 8;
                let parity = (format >> 8 & 7) << 4;
                let stops = format >> 11 & 7;
                self.request(0x41, 3, bits | parity | stops, index, &[])
                    .await?;
                // No automatic handshake flags or software flow-control flags.
                self.request(0x41, 0x13, 0, index, &[0; 16]).await?;
            }
            Bridge::CdcAcm { control_interface } => {
                let mut coding = settings.baud_rate().to_le_bytes().to_vec();
                coding.extend([
                    u8::try_from(format >> 11 & 7)
                        .map_err(|_| Error::Unsupported("USB UART stop bits"))?,
                    u8::try_from(format >> 8 & 7)
                        .map_err(|_| Error::Unsupported("USB UART parity"))?,
                    u8::try_from(format & 255)
                        .map_err(|_| Error::Unsupported("USB UART data bits"))?,
                ]);
                self.request(0x21, 0x20, 0, u16::from(control_interface), &coding)
                    .await?;
            }
        }
        self.apply_lines().await
    }
    async fn apply_lines(&mut self) -> Result<()> {
        let bits = u16::from(self.dtr) | u16::from(self.rts) << 1;
        match self.bridge {
            Bridge::Ftdi(port) => {
                self.request(0x40, 1, 0x0300 | bits, port_number(port), &[])
                    .await
            }
            Bridge::Cp210x { interface } => {
                self.request(0x41, 7, 0x0300 | bits, u16::from(interface), &[])
                    .await
            }
            Bridge::CdcAcm { control_interface } => {
                self.request(0x21, 0x22, bits, u16::from(control_interface), &[])
                    .await
            }
        }
    }
    async fn break_level(&mut self, level: bool) -> Result<()> {
        match self.bridge {
            Bridge::Ftdi(port) => {
                let settings = self
                    .settings
                    .ok_or(Error::Unsupported("USB UART settings"))?;
                self.request(
                    0x40,
                    4,
                    line_format(settings)? | if level { 0x4000 } else { 0 },
                    port_number(port),
                    &[],
                )
                .await
            }
            Bridge::Cp210x { interface } => {
                self.request(0x41, 5, u16::from(level), u16::from(interface), &[])
                    .await
            }
            Bridge::CdcAcm { control_interface } => {
                self.request(
                    0x21,
                    0x23,
                    if level { 0xffff } else { 0 },
                    u16::from(control_interface),
                    &[],
                )
                .await
            }
        }
    }
}
impl<L: BulkTransfer + BulkWrite + ControlTransfer, C: MonotonicClock> ByteStream
    for UsbSerial<L, C>
{
    async fn read(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize> {
        self.ready()?;
        if buffer.is_empty() {
            return Ok(0);
        }
        let deadline = self
            .clock
            .now()?
            .checked_add(timeout)
            .ok_or(Error::Unsupported("USB UART read deadline overflow"))?;
        while self.offset >= self.pending.len() {
            let remaining = deadline.saturating_sub(self.clock.now()?);
            if remaining.is_zero() {
                return Err(Error::Timeout);
            }
            let mut raw = vec![0; self.packet_size];
            self.poisoned = true;
            let count = match self.link.read_bulk(&mut raw, remaining).await {
                Ok(count) => count,
                Err(Error::Timeout) => {
                    self.poisoned = false;
                    return Err(Error::Timeout);
                }
                Err(error) => return Err(error),
            };
            let raw = raw
                .get(..count)
                .ok_or_else(|| Error::Protocol("USB UART bulk read exceeds capacity".into()))?;
            self.pending = decode_input(self.bridge, raw, self.packet_size)?;
            self.offset = 0;
            self.poisoned = false;
        }
        let pending = self
            .pending
            .get(self.offset..)
            .ok_or_else(|| Error::Protocol("USB UART pending offset".into()))?;
        let count = buffer.len().min(pending.len());
        if let (Some(out), Some(input)) = (buffer.get_mut(..count), pending.get(..count)) {
            out.copy_from_slice(input);
        }
        self.offset = self.offset.saturating_add(count);
        Ok(count)
    }
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        self.ready()?;
        self.poisoned = true;
        for chunk in data.chunks(65536) {
            self.link.write_bulk(chunk, self.write_timeout).await?;
        }
        self.poisoned = false;
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        self.ready()?;
        self.poisoned = true;
        self.pending.clear();
        self.offset = 0;
        match self.bridge {
            Bridge::Ftdi(port) => {
                self.request(0x40, 0, 1, port_number(port), &[]).await?;
                self.request(0x40, 0, 2, port_number(port), &[]).await?;
            }
            Bridge::Cp210x { interface } => {
                self.request(0x41, 0x12, 15, u16::from(interface), &[])
                    .await?;
                self.apply_settings(
                    self.settings
                        .ok_or(Error::Unsupported("USB UART settings"))?,
                    false,
                )
                .await?;
            }
            Bridge::CdcAcm { .. } => {
                let mut buffer = vec![0; self.packet_size];
                let mut drained = false;
                for _ in 0..32 {
                    match self
                        .link
                        .read_bulk(&mut buffer, Duration::from_millis(1))
                        .await
                    {
                        Ok(0) | Err(Error::Timeout) => {
                            drained = true;
                            break;
                        }
                        Ok(count) if count <= buffer.len() => {}
                        Ok(_) => {
                            return Err(Error::Protocol("USB UART purge exceeds capacity".into()));
                        }
                        Err(error) => return Err(error),
                    }
                }
                if !drained {
                    return Err(Error::Protocol("USB UART purge did not become idle".into()));
                }
            }
        }
        self.poisoned = false;
        Ok(())
    }
}
impl<L: BulkTransfer + BulkWrite + ControlTransfer, C: MonotonicClock> SerialControl
    for UsbSerial<L, C>
{
    async fn configure(&mut self, settings: SerialSettings) -> Result<()> {
        if self.poisoned {
            return Err(Error::Transport(
                "USB UART operation failed or was interrupted; reconnect".into(),
            ));
        }
        let _ = line_format(settings)?;
        if let Bridge::Ftdi(port) = self.bridge {
            let _ = ftdi_baud(settings.baud_rate(), port)?;
        }
        self.poisoned = true;
        self.apply_settings(settings, self.settings.is_none())
            .await?;
        self.settings = Some(settings);
        self.poisoned = false;
        Ok(())
    }
    async fn set_dtr(&mut self, level: bool) -> Result<()> {
        self.ready()?;
        self.poisoned = true;
        self.dtr = level;
        self.apply_lines().await?;
        self.poisoned = false;
        Ok(())
    }
    async fn set_rts(&mut self, level: bool) -> Result<()> {
        self.ready()?;
        self.poisoned = true;
        self.rts = level;
        self.apply_lines().await?;
        self.poisoned = false;
        Ok(())
    }
    async fn send_break(&mut self, duration: Duration) -> Result<()> {
        self.ready()?;
        self.poisoned = true;
        self.break_level(true).await?;
        self.clock.sleep(duration).await;
        self.break_level(false).await?;
        self.poisoned = false;
        Ok(())
    }
}
fn port_number(port: FtdiPort) -> u16 {
    match port {
        FtdiPort::Single => 0,
        FtdiPort::Channel(channel) => u16::from(channel.get()),
    }
}
fn line_format(settings: SerialSettings) -> Result<u16> {
    if settings.flow_control != FlowControl::None {
        return Err(Error::Unsupported("USB UART automatic flow control"));
    }
    let bits = match settings.data_bits {
        DataBits::Five => 5,
        DataBits::Six => 6,
        DataBits::Seven => 7,
        DataBits::Eight => 8,
        _ => return Err(Error::Unsupported("USB UART data bits")),
    };
    let parity = match settings.parity {
        Parity::None => 0,
        Parity::Odd => 1,
        Parity::Even => 2,
        _ => return Err(Error::Unsupported("USB UART parity")),
    };
    let stop = match settings.stop_bits {
        StopBits::One => 0,
        StopBits::Two => 2,
        _ => return Err(Error::Unsupported("USB UART stop bits")),
    };
    Ok(bits | parity << 8 | stop << 11)
}
fn ftdi_baud(baud: u32, port: FtdiPort) -> Result<(u16, u16)> {
    if baud == 0 {
        return Err(Error::Unsupported("FTDI zero baud"));
    }
    let d8 = 24_000_000u64
        .saturating_add(u64::from(baud) / 2)
        .checked_div(u64::from(baud))
        .ok_or(Error::Unsupported("FTDI zero baud"))?;
    if !(8..=131_071).contains(&d8) {
        return Err(Error::Unsupported("FTDI baud divisor range"));
    }
    let fraction = [0u32, 3, 2, 4, 1, 5, 6, 7]
        .get(usize::try_from(d8 & 7).map_err(|_| Error::Unsupported("FTDI fraction"))?)
        .copied()
        .ok_or(Error::Unsupported("FTDI fraction"))?;
    let mut encoded =
        u32::try_from(d8 >> 3).map_err(|_| Error::Unsupported("FTDI divisor"))? | fraction << 14;
    if encoded == 1 {
        encoded = 0;
    } else if encoded == 0x4001 {
        encoded = 1;
    }
    let value = u16::try_from(encoded & 65535).map_err(|_| Error::Unsupported("FTDI divisor"))?;
    let high = u16::try_from(encoded >> 16).map_err(|_| Error::Unsupported("FTDI divisor"))?;
    let index = match port {
        FtdiPort::Single => high,
        FtdiPort::Channel(channel) => u16::from(channel.get()) | high << 8,
    };
    Ok((value, index))
}
fn decode_input(bridge: Bridge, data: &[u8], packet_size: usize) -> Result<Vec<u8>> {
    if !matches!(bridge, Bridge::Ftdi(_)) {
        return Ok(data.to_vec());
    }
    if packet_size < 2 {
        return Err(Error::Unsupported("FTDI packet size"));
    }
    let mut output = Vec::new();
    for packet in data.chunks(packet_size) {
        let [_, status, payload @ ..] = packet else {
            return Err(Error::Protocol("FTDI truncated status header".into()));
        };
        if status & 0x1e != 0 {
            return Err(Error::Transport(
                "FTDI receive overrun, parity, framing or break error".into(),
            ));
        }
        output.extend(payload);
    }
    Ok(output)
}

#[cfg(test)]
mod tests;

mod pl2303;
pub use pl2303::{Pl2303, Pl2303Generation};
