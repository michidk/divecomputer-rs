//! Garmin GFDI multi-link and reliable multi-link carriage.
//! [Wire format](https://michidk.github.io/divecomputer-rs/spec/families/garmin-descent.html#multi-link-carriage).

use super::{Reader, Result};
use crate::error::invalid;
use crate::{Error, transport::PacketLink};
use alloc::{collections::VecDeque, vec::Vec};
use core::{num::NonZeroU64, time::Duration};

/// GATT service for multi-link and reliable multi-link.
pub const SERVICE_UUID: &str = "6a4e2800-667b-11e3-949a-0800200c9a66";
/// Notification/write pairs in discovery order. Some watches use the notification
/// characteristic for both directions when its paired write characteristic is absent.
pub const CHANNEL_UUIDS: &[(&str, &str)] = &[
    (
        "6a4e2810-667b-11e3-949a-0800200c9a66",
        "6a4e2820-667b-11e3-949a-0800200c9a66",
    ),
    (
        "6a4e2811-667b-11e3-949a-0800200c9a66",
        "6a4e2821-667b-11e3-949a-0800200c9a66",
    ),
    (
        "6a4e2812-667b-11e3-949a-0800200c9a66",
        "6a4e2822-667b-11e3-949a-0800200c9a66",
    ),
    (
        "6a4e2813-667b-11e3-949a-0800200c9a66",
        "6a4e2823-667b-11e3-949a-0800200c9a66",
    ),
    (
        "6a4e2814-667b-11e3-949a-0800200c9a66",
        "6a4e2824-667b-11e3-949a-0800200c9a66",
    ),
];
const SERVICE: u16 = 1;
const QUEUE_LIMIT: usize = 65_536;
const PACKET_LIMIT: usize = 256;
const ATTEMPTS: u32 = 3;

/// Requested carriage. The peer's registration response selects the actual mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reliability {
    /// One handle byte, without fragment acknowledgements.
    Ordinary,
    /// Two header bytes with modulo-64 sequence and acknowledgement counters.
    Reliable,
}

/// One registered GFDI service on an already subscribed, exclusively owned GATT pair.
/// Wrap this link with [`super::Session`] to use the ordinary GFDI downloader.
/// Reliable writes use a one-fragment window and retain incoming data while waiting
/// for acknowledgements. Buffering and retries are bounded. Await [`Self::close`]
/// before returning the underlying transport with [`Self::into_inner`].
pub struct Multilink<P> {
    link: P,
    client: NonZeroU64,
    handle: u8,
    mode: Reliability,
    outgoing: u8,
    outstanding: bool,
    incoming: u8,
    packets: VecDeque<Vec<u8>>,
    buffered: usize,
    timeout: Duration,
    budget: usize,
    ready: bool,
    closed: bool,
}

impl<P: PacketLink> Multilink<P> {
    /// Registers GFDI service 1. `client` must belong to this connection, and the
    /// host must select and subscribe an exact multi-link characteristic pair first.
    /// `timeout` bounds each receive and `budget` bounds packets per operation.
    /// The peer may select ordinary delivery even when reliable delivery is requested.
    ///
    /// # Errors
    /// Rejects zero limits, short ATT writes, malformed replies, authentication-required
    /// or other rejected registrations. No authentication or key exchange is invented.
    pub async fn connect(
        link: P,
        client: NonZeroU64,
        requested: Reliability,
        timeout: Duration,
        budget: usize,
    ) -> Result<Self> {
        if timeout.is_zero() || budget == 0 || link.max_packet_len() < 13 {
            return Err(invalid("multi-link limits or ATT capacity"));
        }
        let mut connection = Self {
            link,
            client,
            handle: 0,
            mode: Reliability::Ordinary,
            outgoing: 0,
            outstanding: false,
            incoming: 0,
            packets: VecDeque::new(),
            buffered: 0,
            timeout,
            budget,
            ready: false,
            closed: false,
        };
        let mut request = connection.management(0);
        request.push(match requested {
            Reliability::Ordinary => 0,
            Reliability::Reliable => 2,
        });
        connection.link.send(&request).await?;
        let response = connection.link.receive(timeout).await?;
        connection.check_management(&response, 1)?;
        let reader = Reader::new(&response);
        let status = reader.u8(12)?;
        if status != 0 {
            return Err(Error::Rejected {
                command: 0,
                code: status,
            });
        }
        if !(14..=16).contains(&response.len()) {
            return Err(invalid("multi-link registration response length"));
        }
        connection.handle = reader.u8(13)?;
        if connection.handle == 0 {
            return Err(invalid("multi-link zero handle"));
        }
        connection.mode = if response.get(14).is_some_and(|value| *value != 0) {
            if !(0x80..=0x87).contains(&connection.handle) {
                return Err(invalid("multi-link reliable handle range"));
            }
            Reliability::Reliable
        } else {
            Reliability::Ordinary
        };
        connection.ready = true;
        Ok(connection)
    }

    /// Actual format selected by the registration response.
    #[must_use]
    pub const fn reliability(&self) -> Reliability {
        self.mode
    }

    fn management(&self, operation: u8) -> Vec<u8> {
        let mut packet = alloc::vec![0, operation];
        packet.extend(self.client.get().to_le_bytes());
        packet.extend(SERVICE.to_le_bytes());
        packet
    }

    fn check_management(&self, packet: &[u8], operation: u8) -> Result<()> {
        let reader = Reader::new(packet);
        if reader.u8(0)? != 0
            || reader.u8(1)? != operation
            || reader.slice(2, 8)? != self.client.get().to_le_bytes()
            || reader.u16_le(10)? != SERVICE
        {
            return Err(invalid("multi-link management identity or operation"));
        }
        Ok(())
    }

    fn check_ready(&self) -> Result<()> {
        if self.closed {
            Err(Error::Disconnected)
        } else if !self.ready {
            Err(invalid(
                "failed or interrupted multi-link operation; reconnect",
            ))
        } else {
            Ok(())
        }
    }

    fn reliable_header(&self, sequence: u8) -> [u8; 2] {
        [
            0x80 | ((self.handle & 7) << 4) | (self.incoming >> 2),
            ((self.incoming & 3) << 6) | sequence,
        ]
    }

    fn retain(&mut self, payload: &[u8]) -> Result<()> {
        let size = self
            .buffered
            .checked_add(payload.len())
            .ok_or_else(|| invalid("multi-link inbox byte overflow"))?;
        if payload.is_empty() || size > QUEUE_LIMIT || self.packets.len() >= PACKET_LIMIT {
            return Err(invalid("multi-link empty fragment or inbox limit"));
        }
        self.packets.push_back(payload.to_vec());
        self.buffered = size;
        Ok(())
    }

    fn take_packet(&mut self) -> Option<Vec<u8>> {
        let packet = self.packets.pop_front()?;
        self.buffered = self.buffered.saturating_sub(packet.len());
        Some(packet)
    }

    // Returns whether the current outstanding fragment was acknowledged.
    async fn accept(&mut self, packet: &[u8], outstanding: bool) -> Result<bool> {
        let reader = Reader::new(packet);
        let first = reader.u8(0)?;
        if self.mode == Reliability::Ordinary {
            if first != self.handle {
                return Err(invalid("multi-link unexpected handle"));
            }
            self.retain(reader.slice(1, packet.len().saturating_sub(1))?)?;
            return Ok(false);
        }
        let second = reader.u8(1)?;
        if first & 0x80 == 0 || (first >> 4) & 7 != self.handle & 7 {
            return Err(invalid("multi-link reliable packet handle"));
        }
        let acknowledged = ((first & 15) << 2) | (second >> 6);
        let next = self.outgoing.wrapping_add(1) & 63;
        let complete = outstanding && acknowledged == next;
        let advance = acknowledged.wrapping_sub(self.outgoing) & 63;
        if advance != 0 && advance <= 32 && !complete {
            return Err(invalid(
                "multi-link acknowledgement exceeds outstanding data",
            ));
        }
        if packet.len() > 2 {
            if second & 63 == self.incoming {
                self.retain(reader.slice(2, packet.len().saturating_sub(2))?)?;
                self.incoming = self.incoming.wrapping_add(1) & 63;
            }
            // Repeat the expected sequence for duplicates and out-of-order data.
            let was_ready = self.ready;
            self.ready = false;
            let header = self.reliable_header(0);
            self.link.send(&header).await?;
            self.ready = was_ready;
        }
        Ok(complete)
    }

    async fn send_reliable(&mut self, payload: &[u8]) -> Result<()> {
        self.outstanding = true;
        for attempt in 0..ATTEMPTS {
            // Data and sequence stay fixed, but interleaved peer data may have
            // advanced the acknowledgement since the previous attempt.
            let mut packet = self.reliable_header(self.outgoing).to_vec();
            packet.extend(payload);
            self.link.send(&packet).await?;
            let factor = 1u32.checked_shl(attempt).unwrap_or(1);
            let timeout = self.timeout.checked_mul(factor).unwrap_or(self.timeout);
            for _ in 0..self.budget {
                match self.link.receive(timeout).await {
                    Ok(response) => {
                        if self.accept(&response, true).await? {
                            self.outgoing = self.outgoing.wrapping_add(1) & 63;
                            self.outstanding = false;
                            return Ok(());
                        }
                    }
                    Err(Error::Timeout) => break,
                    Err(error) => return Err(error),
                }
            }
        }
        Err(Error::Timeout)
    }

    /// Closes only this client's registered GFDI handle. The GATT owner must still
    /// unsubscribe and disconnect. Available after failed operations as best effort.
    ///
    /// # Errors
    /// Returns transport, malformed response or rejection errors. Cancellation leaves
    /// the carriage unusable, but the host can always recover its transport.
    pub async fn close(&mut self) -> Result<()> {
        if self.closed {
            return Ok(());
        }
        self.ready = false;
        let mut request = self.management(2);
        request.push(self.handle);
        self.link.send(&request).await?;
        for _ in 0..self.budget {
            let response = self.link.receive(self.timeout).await?;
            if response.first() == Some(&0) {
                self.check_management(&response, 3)?;
                let reader = Reader::new(&response);
                if response.len() != 14 || reader.u8(12)? != self.handle {
                    return Err(invalid("multi-link close response handle or length"));
                }
                let status = reader.u8(13)?;
                if status != 0 && status != 2 {
                    return Err(Error::Rejected {
                        command: 2,
                        code: status,
                    });
                }
                self.closed = true;
                self.packets.clear();
                self.buffered = 0;
                return Ok(());
            }
            if self.accept(&response, self.outstanding).await? {
                self.outgoing = self.outgoing.wrapping_add(1) & 63;
                self.outstanding = false;
            }
        }
        Err(invalid("multi-link close response budget"))
    }

    /// Returns the GATT transport, including after failed or canceled operations.
    #[must_use]
    pub fn into_inner(self) -> P {
        self.link
    }
}

impl<P: PacketLink> PacketLink for Multilink<P> {
    fn max_packet_len(&self) -> usize {
        self.link.max_packet_len().saturating_sub(match self.mode {
            Reliability::Ordinary => 1,
            Reliability::Reliable => 2,
        })
    }

    async fn send(&mut self, payload: &[u8]) -> Result<()> {
        self.check_ready()?;
        if payload.is_empty() || payload.len() > self.max_packet_len() {
            return Err(invalid("multi-link outgoing fragment size"));
        }
        self.ready = false;
        match self.mode {
            Reliability::Ordinary => {
                let mut packet = alloc::vec![self.handle];
                packet.extend(payload);
                self.link.send(&packet).await?;
            }
            Reliability::Reliable => self.send_reliable(payload).await?,
        }
        self.ready = true;
        Ok(())
    }

    async fn receive(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        self.check_ready()?;
        if let Some(packet) = self.take_packet() {
            return Ok(packet);
        }
        for _ in 0..self.budget {
            let response = match self.link.receive(timeout).await {
                Ok(packet) => packet,
                Err(Error::Timeout) => return Err(Error::Timeout),
                Err(error) => {
                    self.ready = false;
                    return Err(error);
                }
            };
            if let Err(error) = self.accept(&response, false).await {
                self.ready = false;
                return Err(error);
            }
            if let Some(packet) = self.take_packet() {
                return Ok(packet);
            }
        }
        self.ready = false;
        Err(invalid("multi-link incoming acknowledgement budget"))
    }

    async fn purge(&mut self) -> Result<()> {
        self.check_ready()?;
        // Discard payloads only after processing their sequence and ACK state.
        self.packets.clear();
        self.buffered = 0;
        for _ in 0..self.budget {
            match self.link.receive(Duration::ZERO).await {
                Err(Error::Timeout) => return Ok(()),
                Err(error) => {
                    self.ready = false;
                    return Err(error);
                }
                Ok(packet) => {
                    if let Err(error) = self.accept(&packet, false).await {
                        self.ready = false;
                        return Err(error);
                    }
                    self.packets.clear();
                    self.buffered = 0;
                }
            }
        }
        self.ready = false;
        Err(invalid("multi-link purge packet budget"))
    }
}
