//! Primary-side window-one link and unsegmented `TinyTP` from the `IrDA` specification.
//! The initial implementation offers only 115200 baud, 64-byte information fields,
//! zero extra BOFs after connection and a 10 ms minimum turnaround. Other negotiated
//! modes and segmented `TinyTP` are rejected explicitly.
use super::malformed;
use crate::{
    Error, Result,
    transport::{ByteStream, MonotonicClock, PacketLink},
};
use alloc::{vec, vec::Vec};
use core::time::Duration;

const TURNAROUND: Duration = Duration::from_millis(10);
const TIMEOUT: Duration = Duration::from_secs(2);
const CREDITS: u8 = 16;
const MAX_PENDING: usize = 65536;
// Section 3.3: baud 115200, 500 ms turnaround, 64 bytes, window one,
// zero extra BOFs, 10 ms minimum turnaround and 3-second disconnect threshold.
const PARAMETERS: &[u8] = &[
    1, 2, 0x20, 0, 0x82, 1, 1, 0x83, 1, 1, 0x84, 1, 1, 0x85, 1, 0x80, 0x86, 1, 1, 8, 1, 1,
];

/// Checked physical frames without SIR delimiters or FCS. USB bridges and raw SIR
/// dongle drivers implement this same interface. Configuration must complete before
/// any frame at the new speed is sent. The physical driver owns I/O deadlines.
#[allow(async_fn_in_trait)]
pub trait Physical: PacketLink {
    /// Applies a baud rate and transmitted extra-BOF count.
    ///
    /// # Errors
    /// Returns unsupported settings or device I/O errors.
    async fn configure(&mut self, baud: u32, extra_bofs: u8) -> Result<()>;
}
impl<T: Physical + ?Sized> Physical for &mut T {
    async fn configure(&mut self, baud: u32, extra_bofs: u8) -> Result<()> {
        (**self).configure(baud, extra_bofs).await
    }
}
/// A discovered remote device. Addresses remain opaque wire-order bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Discovered {
    /// Device address copied unchanged into SNRM.
    pub address: [u8; 4],
    /// Character-set identifier. Zero is ASCII.
    pub charset: u8,
    /// Original nickname bytes without guessing an encoding.
    pub nickname: Vec<u8>,
}
/// Parses an XID response addressed to this host, including extended hint bytes.
///
/// # Errors
/// Rejects unrelated, truncated or oversized responses and invalid addresses.
pub fn decode_discovery(frame: &[u8], host: [u8; 4]) -> Result<Discovered> {
    if frame.len() > 256 {
        return Err(malformed());
    }
    let [address, control, 1, source @ ..] = frame else {
        return Err(malformed());
    };
    if address & 1 != 0 || control & 0xef != 0xaf {
        return Err(malformed());
    }
    let source_address: [u8; 4] = source
        .get(..4)
        .and_then(|v| v.try_into().ok())
        .ok_or_else(malformed)?;
    if !valid_address(source_address)
        || source_address == host
        || source.get(4..8) != Some(host.as_slice())
    {
        return Err(malformed());
    }
    let [flags, slot, version, info @ ..] = source.get(8..).ok_or_else(malformed)? else {
        return Err(malformed());
    };
    if flags & !7 != 0 || !matches!(*slot, 0..=15 | 255) || *version != 0 {
        return Err(malformed());
    }
    let mut info = info;
    // Each hint byte with its high bit set announces one following hint byte.
    loop {
        let (hint, tail) = info.split_first().ok_or_else(malformed)?;
        info = tail;
        if hint & 0x80 == 0 {
            break;
        }
    }
    let (&charset, nickname) = info.split_first().ok_or_else(malformed)?;
    if nickname.len() > 64 {
        return Err(malformed());
    }
    Ok(Discovered {
        address: source_address,
        charset,
        nickname: nickname.to_vec(),
    })
}
fn valid_address(address: [u8; 4]) -> bool {
    address != [0; 4] && address != [255; 4]
}
fn xid(host: [u8; 4], slot: u8, nickname: &[u8]) -> Vec<u8> {
    let mut frame = vec![255, 0x3f, 1];
    frame.extend(host);
    frame.extend([255; 4]);
    frame.extend([1, slot, 0]);
    if slot == 255 {
        frame.extend([0x82, 0x20, 0]);
        frame.extend(nickname);
    }
    frame
}
/// Executes one six-slot discovery round at 9600 baud, returning distinct devices.
/// The caller may repeat rounds with its own cancellation and retry policy.
///
/// # Errors
/// Invalid host/nickname, physical errors, or more than 32 discovered addresses.
/// Foreign and malformed discovery responses are ignored within each slot deadline.
pub async fn discover(
    link: &mut impl Physical,
    clock: &impl MonotonicClock,
    host: [u8; 4],
    nickname: &[u8],
) -> Result<Vec<Discovered>> {
    if !valid_address(host) || nickname.len() > 64 || !nickname.is_ascii() {
        return Err(malformed());
    }
    link.configure(9600, 11).await?;
    link.purge().await?;
    let mut devices = Vec::new();
    for slot in 0..6 {
        link.send(&xid(host, slot, &[])).await?;
        let deadline = deadline(clock, Duration::from_millis(100))?;
        // Both elapsed time and a packet count bound noisy or broken drivers.
        for _ in 0..64 {
            let wait = remaining(clock, deadline)?;
            if wait.is_zero() {
                break;
            }
            let frame = match link.receive(wait).await {
                Ok(v) => v,
                Err(Error::Timeout) => break,
                Err(e) => return Err(e),
            };
            if let Ok(device) = decode_discovery(&frame, host)
                && !devices
                    .iter()
                    .any(|d: &Discovered| d.address == device.address)
            {
                if devices.len() >= 32 {
                    return Err(malformed());
                }
                devices.push(device);
            }
        }
        let wait = remaining(clock, deadline)?;
        clock.sleep(wait).await;
    }
    link.send(&xid(host, 255, nickname)).await?;
    Ok(devices)
}
/// Validates the peer's UA `QoS` against the supported fixed operating mode.
/// Unknown TLVs are retained on the wire but ignored. Duplicate known parameters
/// and missing required parameters are errors. No defaults are inferred.
///
/// # Errors
/// Malformed UA, address mismatch, missing parameters or an incompatible offer.
pub fn validate_ua(frame: &[u8], host: [u8; 4], remote: [u8; 4], connection: u8) -> Result<()> {
    if !(1..=126).contains(&connection) || frame.len() > 256 {
        return Err(malformed());
    }
    if frame.first() != Some(&(connection << 1))
        || frame.get(1).map(|v| v & 0xef) != Some(0x63)
        || frame.get(2..6) != Some(remote.as_slice())
        || frame.get(6..10) != Some(host.as_slice())
    {
        return Err(malformed());
    }
    let mut parameters = frame.get(10..).ok_or_else(malformed)?;
    let mut seen = 0u8;
    while !parameters.is_empty() {
        let [id, len, tail @ ..] = parameters else {
            return Err(malformed());
        };
        let count = usize::from(*len);
        let value = tail.get(..count).ok_or_else(malformed)?;
        parameters = tail.get(count..).ok_or_else(malformed)?;
        let (flag, mask) = match *id {
            1 => (1, 0x20),
            0x82 => (2, 1),
            0x83 => (4, 1),
            0x84 => (8, 1),
            0x85 => (16, 0x80),
            0x86 => (32, 1),
            8 => (64, 1),
            _ => continue,
        };
        if seen & flag != 0
            || value.len() != if *id == 1 { 2 } else { 1 }
            || value.first().is_none_or(|v| v & mask == 0)
        {
            return Err(Error::Unsupported(
                "IrDA peer does not offer fixed 115200/64/window-one mode",
            ));
        }
        seen |= flag;
    }
    if seen != 127 {
        return Err(malformed());
    }
    Ok(())
}
fn deadline(clock: &impl MonotonicClock, timeout: Duration) -> Result<Duration> {
    clock.now()?.checked_add(timeout).ok_or_else(malformed)
}
fn remaining(clock: &impl MonotonicClock, deadline: Duration) -> Result<Duration> {
    Ok(deadline.saturating_sub(clock.now()?))
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Connecting,
    Ready,
    InFlight,
    Closed,
}
/// Connected primary-side `IrLAP`/`IrLMP`/`TinyTP` byte stream for LSAP 1.
/// All failed or interrupted operations require reconnecting. Always await `close`
/// and release the physical driver even after an error. Incoming application data
/// is bounded to 64 KiB. No IAS server or segmented data is implemented.
pub struct Stream<P, C> {
    link: P,
    clock: C,
    connection: u8,
    lsap: u8,
    tx: u8,
    rx: u8,
    tx_credits: u16,
    rx_credits: u8,
    grant: u8,
    remote_busy: bool,
    state: State,
    pending: Vec<u8>,
    offset: usize,
}
impl<P, C> Stream<P, C> {
    /// Returns the physical driver for awaited USB/serial cleanup.
    /// Call `close` first when possible.
    #[must_use]
    pub fn into_inner(self) -> P {
        self.link
    }
    fn ready(&self) -> Result<()> {
        if self.state == State::Closed {
            Err(Error::Disconnected)
        } else if self.state != State::Ready {
            Err(Error::Transport(
                "IrDA operation failed or was interrupted; reconnect".into(),
            ))
        } else {
            Ok(())
        }
    }
}
impl<P: Physical, C: MonotonicClock> Stream<P, C> {
    /// Connects an explicit discovered device. Host address must be generated by the
    /// caller. `connection` is 1..126 and local LSAP is 2..127. This method offers the
    /// fixed mode documented on this module, then connects remote LSAP 1 with 16 credits.
    /// Pass a borrowed physical driver to retain cleanup access on connection failure.
    ///
    /// # Errors
    /// Invalid identifiers, incompatible `QoS`, handshake, timeout or transport failure.
    pub async fn connect(
        link: P,
        clock: C,
        host: [u8; 4],
        remote: [u8; 4],
        connection: u8,
        lsap: u8,
    ) -> Result<Self> {
        if link.max_packet_len() < 66
            || !valid_address(host)
            || !valid_address(remote)
            || host == remote
            || !(1..=126).contains(&connection)
            || !(2..=127).contains(&lsap)
        {
            return Err(malformed());
        }
        let mut stream = Self {
            link,
            clock,
            connection,
            lsap,
            tx: 0,
            rx: 0,
            tx_credits: 0,
            rx_credits: CREDITS,
            grant: 0,
            remote_busy: false,
            state: State::Connecting,
            pending: Vec::new(),
            offset: 0,
        };
        stream.link.configure(9600, 11).await?;
        let mut snrm = vec![255, 0x93];
        snrm.extend(host);
        snrm.extend(remote);
        snrm.push(connection << 1);
        snrm.extend(PARAMETERS);
        stream.link.send(&snrm).await?;
        let ua = stream.link.receive(TIMEOUT).await?;
        validate_ua(&ua, host, remote, connection)?;
        stream.link.configure(115_200, 0).await?;
        let until = deadline(&stream.clock, TIMEOUT)?;
        stream.poll(until).await?;
        let request = [0x81, lsap, 1, 0, CREDITS];
        stream.information(&request, until).await?;
        for _ in 0..64 {
            if stream.state == State::Ready {
                return Ok(stream);
            }
            stream.poll(until).await?;
        }
        Err(Error::Timeout)
    }
    async fn send(&mut self, frame: &[u8], until: Duration) -> Result<Vec<u8>> {
        if remaining(&self.clock, until)? <= TURNAROUND {
            return Err(Error::Timeout);
        }
        self.clock.sleep(TURNAROUND).await;
        self.link.send(frame).await?;
        let wait = remaining(&self.clock, until)?;
        if wait.is_zero() {
            return Err(Error::Timeout);
        }
        let response = self
            .link
            .receive(wait.min(Duration::from_millis(500)))
            .await?;
        if response.len() > 66 || response.first() != Some(&(self.connection << 1)) {
            return Err(malformed());
        }
        let control = *response.get(1).ok_or_else(malformed)?;
        if control & 0x10 == 0 {
            return Err(malformed());
        }
        if matches!(control & 0xef, 0x43 | 0x0f) {
            return Err(Error::Disconnected);
        }
        Ok(response)
    }
    // Returns the peer acknowledgement. An unacknowledged I-frame is retransmitted.
    fn response(&mut self, frame: &[u8]) -> Result<u8> {
        let control = *frame.get(1).ok_or_else(malformed)?;
        let nr = control >> 5;
        if control & 1 == 0 {
            let ns = control >> 1 & 7;
            if ns == self.rx {
                self.multiplex(frame.get(2..).ok_or_else(malformed)?)?;
                self.rx = self.rx.wrapping_add(1) & 7;
            } else if ns != self.rx.wrapping_add(7) & 7 {
                return Err(malformed());
            }
            self.remote_busy = false;
            Ok(nr)
        } else {
            if frame.len() != 2 {
                return Err(malformed());
            }
            match control & 15 {
                1 | 9 => {
                    self.remote_busy = false;
                    Ok(nr)
                }
                5 => {
                    self.remote_busy = true;
                    Ok(nr)
                }
                _ => Err(malformed()),
            }
        }
    }
    async fn poll(&mut self, until: Duration) -> Result<()> {
        let response = self
            .send(&[(self.connection << 1) | 1, (self.rx << 5) | 0x11], until)
            .await?;
        let nr = self.response(&response)?;
        if nr != self.tx {
            return Err(malformed());
        }
        Ok(())
    }
    async fn information(&mut self, info: &[u8], until: Duration) -> Result<()> {
        if info.len() > 64 {
            return Err(malformed());
        }
        for _ in 0..64 {
            if !self.remote_busy {
                break;
            }
            self.poll(until).await?;
        }
        if self.remote_busy {
            return Err(Error::Timeout);
        }
        for _ in 0..3 {
            let mut frame = vec![
                (self.connection << 1) | 1,
                (self.rx << 5) | 0x10 | (self.tx << 1),
            ];
            frame.extend(info);
            let response = match self.send(&frame, until).await {
                Ok(v) => v,
                Err(Error::Timeout) => continue,
                Err(e) => return Err(e),
            };
            let nr = self.response(&response)?;
            if nr == self.tx.wrapping_add(1) & 7 {
                self.tx = nr;
                return Ok(());
            }
            if nr != self.tx {
                return Err(malformed());
            }
            if self.remote_busy {
                for _ in 0..64 {
                    let response = self
                        .send(&[(self.connection << 1) | 1, (self.rx << 5) | 0x11], until)
                        .await?;
                    let nr = self.response(&response)?;
                    if nr == self.tx.wrapping_add(1) & 7 {
                        self.tx = nr;
                        return Ok(());
                    }
                    if nr != self.tx {
                        return Err(malformed());
                    }
                    if !self.remote_busy {
                        break;
                    }
                }
                if self.remote_busy {
                    return Err(Error::Timeout);
                }
            }
        }
        Err(Error::Timeout)
    }
    fn multiplex(&mut self, info: &[u8]) -> Result<()> {
        let [destination, source, body @ ..] = info else {
            return Err(malformed());
        };
        if destination & 127 != self.lsap || *source != 1 {
            return Err(malformed());
        }
        if destination & 128 != 0 {
            let [opcode, reserved, tail @ ..] = body else {
                return Err(malformed());
            };
            if *opcode == 2 {
                return Err(Error::Disconnected);
            }
            if *opcode != 0x81 || *reserved != 0 || self.state != State::Connecting {
                return Err(malformed());
            }
            let [credits] = tail else {
                return Err(Error::Unsupported("IrDA TinyTP connect parameters"));
            };
            if credits & 128 != 0 {
                return Err(Error::Unsupported("IrDA TinyTP connect parameters"));
            }
            self.tx_credits = u16::from(*credits);
            self.state = State::Ready;
            return Ok(());
        }
        if self.state == State::Connecting {
            return Err(malformed());
        }
        let (&credits, data) = body.split_first().ok_or_else(malformed)?;
        if credits & 128 != 0 {
            return Err(Error::Unsupported("IrDA TinyTP segmentation"));
        }
        self.tx_credits = self
            .tx_credits
            .checked_add(u16::from(credits))
            .ok_or_else(malformed)?;
        if !data.is_empty() {
            self.rx_credits = self.rx_credits.checked_sub(1).ok_or_else(malformed)?;
            self.grant = self.grant.checked_add(1).ok_or_else(malformed)?;
            if self.offset > 0 {
                self.pending.drain(..self.offset);
                self.offset = 0;
            }
            if self.pending.len().saturating_add(data.len()) > MAX_PENDING {
                return Err(malformed());
            }
            self.pending.extend(data);
        }
        Ok(())
    }
    async fn replenish(&mut self, until: Duration) -> Result<()> {
        if self.grant < 2 {
            return Ok(());
        }
        let grant = self.grant;
        self.grant = 0;
        self.rx_credits = self.rx_credits.checked_add(grant).ok_or_else(malformed)?;
        self.information(&[1, self.lsap, grant], until).await
    }
    /// Sends DISC, awaits UA, then restores 9600 baud and 11 extra BOFs even if
    /// disconnect fails. May be called after a poisoned operation. Repeated close is idle.
    ///
    /// # Errors
    /// Disconnect failure or failure restoring the physical mode.
    pub async fn close(&mut self) -> Result<()> {
        if self.state == State::Closed {
            return Ok(());
        }
        self.state = State::InFlight;
        let result = async {
            let until = deadline(&self.clock, TIMEOUT)?;
            let response = self
                .send(&[(self.connection << 1) | 1, 0x53], until)
                .await?;
            if response.as_slice() != [self.connection << 1, 0x73] {
                return Err(malformed());
            }
            Ok(())
        }
        .await;
        let reset = self.link.configure(9600, 11).await;
        if reset.is_ok() {
            self.state = State::Closed;
        }
        result.and(reset)
    }
    async fn read_inner(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize> {
        let until = deadline(&self.clock, timeout)?;
        for _ in 0..1024 {
            if self.offset < self.pending.len() {
                let source = self.pending.get(self.offset..).ok_or_else(malformed)?;
                let count = source.len().min(buffer.len());
                buffer
                    .get_mut(..count)
                    .ok_or_else(malformed)?
                    .copy_from_slice(source.get(..count).ok_or_else(malformed)?);
                self.offset = self.offset.saturating_add(count);
                return Ok(count);
            }
            self.replenish(until).await?;
            if self.offset == self.pending.len() {
                self.poll(until).await?;
            }
        }
        Err(Error::Timeout)
    }
}
impl<P: Physical, C: MonotonicClock> ByteStream for Stream<P, C> {
    async fn read(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize> {
        self.ready()?;
        if buffer.is_empty() {
            return Ok(0);
        }
        self.state = State::InFlight;
        let count = self.read_inner(buffer, timeout).await?;
        self.state = State::Ready;
        Ok(count)
    }
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        self.ready()?;
        if data.len() > MAX_PENDING {
            return Err(malformed());
        }
        self.state = State::InFlight;
        for chunk in data.chunks(61) {
            let until = deadline(&self.clock, TIMEOUT)?;
            self.replenish(until).await?;
            for _ in 0..64 {
                if self.tx_credits > 0 {
                    break;
                }
                self.poll(until).await?;
            }
            self.tx_credits = self.tx_credits.checked_sub(1).ok_or(Error::Timeout)?;
            let grant = self.grant;
            self.grant = 0;
            self.rx_credits = self.rx_credits.checked_add(grant).ok_or_else(malformed)?;
            let mut info = vec![1, self.lsap, grant];
            info.extend(chunk);
            self.information(&info, until).await?;
        }
        self.state = State::Ready;
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        self.ready()?;
        self.state = State::InFlight;
        let until = deadline(&self.clock, TIMEOUT)?;
        for _ in 0..64 {
            self.pending.clear();
            self.offset = 0;
            self.replenish(until).await?;
            self.poll(until).await?;
            if self.pending.is_empty() {
                self.state = State::Ready;
                return Ok(());
            }
        }
        Err(malformed())
    }
}

#[cfg(test)]
#[path = "link_tests.rs"]
mod tests;
