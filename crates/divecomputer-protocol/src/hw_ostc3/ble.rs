//! Credit-controlled serial emulation for Terminal I/O and u-blox SPS radios.
use super::invalid;
use alloc::{collections::VecDeque, vec::Vec};
use core::{future::poll_fn, pin::pin, task::Poll, time::Duration};
use divecomputer_core::{
    Error, Result,
    transport::{ByteStream, PacketLink},
};
/// BLE UART profile, determining the subscription/characteristic roles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RadioProfile {
    /// Telit/Stollmann FEFB Terminal I/O service.
    TerminalIo,
    /// u-blox SPS2456E1B9 service.
    Ublox,
}
/// Notification from the selected serial service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notification {
    /// Device grants host transmit-packet credits.
    Credits(u8),
    /// One credited serial notification, at most20bytes.
    Data(Vec<u8>),
}
/// GATT adapter exposing the distinct data and credit channels. Methods must wait
/// for acknowledged subscription and credit writes before returning.
#[allow(async_fn_in_trait)]
pub trait CreditLink {
    /// Enables credit indications, including required bonding if the module asks.
    /// # Errors
    /// Returns backend subscription/security errors.
    async fn subscribe_credits(&mut self, profile: RadioProfile) -> Result<()>;
    /// Enables UART data notifications, after credit subscription completes.
    /// # Errors
    /// Returns backend subscription errors.
    async fn subscribe_data(&mut self, profile: RadioProfile) -> Result<()>;
    /// Grants device transmit credits with a write-with-response.
    /// # Errors
    /// Returns backend write errors.
    async fn grant_credits(&mut self, count: u8) -> Result<()>;
    /// Writes one1..20-byte UART packet without response.
    /// # Errors
    /// Returns backend write errors.
    async fn write_data(&mut self, data: &[u8]) -> Result<()>;
    /// Reads the next credit indication or data notification.
    /// # Errors
    /// Returns timeout/disconnect/backend errors.
    async fn receive(&mut self, timeout: Duration) -> Result<Notification>;
}
/// Two already subscribed packet channels on one caller-owned BLE connection.
/// The host must subscribe credits before data, use acknowledged credit writes,
/// and use writes without response for data. Both links must preserve pending
/// packets when a receive future is dropped, since reads poll both channels.
pub struct SubscribedChannels<C, D> {
    credits: C,
    data: D,
}
impl<C, D> SubscribedChannels<C, D> {
    /// Returns both channels in subscription order for host cleanup.
    #[must_use]
    pub fn into_channels(self) -> (C, D) {
        (self.credits, self.data)
    }
}
impl<C: PacketLink, D: PacketLink> CreditLink for SubscribedChannels<C, D> {
    fn subscribe_credits(
        &mut self,
        _: RadioProfile,
    ) -> impl core::future::Future<Output = Result<()>> {
        core::future::ready(Ok(()))
    }
    fn subscribe_data(
        &mut self,
        _: RadioProfile,
    ) -> impl core::future::Future<Output = Result<()>> {
        core::future::ready(Ok(()))
    }
    async fn grant_credits(&mut self, count: u8) -> Result<()> {
        self.credits.send(&[count]).await
    }
    async fn write_data(&mut self, data: &[u8]) -> Result<()> {
        self.data.send(data).await
    }
    async fn receive(&mut self, timeout: Duration) -> Result<Notification> {
        let mut credit = pin!(self.credits.receive(timeout));
        let mut data = pin!(self.data.receive(timeout));
        poll_fn(|cx| {
            if let Poll::Ready(result) = credit.as_mut().poll(cx) {
                return Poll::Ready(result.and_then(|bytes| match bytes.as_slice() {
                    [count] => Ok(Notification::Credits(*count)),
                    _ => Err(invalid("BLE credit indication must contain one byte")),
                }));
            }
            data.as_mut()
                .poll(cx)
                .map(|result| result.map(Notification::Data))
        })
        .await
    }
}
impl<C: PacketLink, D: PacketLink> CreditStream<SubscribedChannels<C, D>> {
    /// Opens a credit UART over channels already subscribed in credit/data order.
    /// Hosts retain the connection and should pass borrowed links for awaited cleanup.
    /// See [`SubscribedChannels`] for required write modes and cancellation behavior.
    ///
    /// # Errors
    /// Returns insufficient packet capacity or initial credit-write errors.
    pub async fn from_subscribed_channels(credits: C, data: D) -> Result<Self> {
        if credits.max_packet_len() < 1 || data.max_packet_len() < 20 {
            return Err(invalid("BLE credit/data channel write capacity"));
        }
        let mut link = SubscribedChannels { credits, data };
        link.grant_credits(254).await?;
        Ok(Self {
            link,
            tx_credits: 0,
            rx_credits: 254,
            pending: VecDeque::new(),
        })
    }
}
/// Credit-aware `ByteStream`, usable directly with the OSTC download session.
/// The radio remains caller-owned; [`Self::into_inner`] returns it for disconnect.
pub struct CreditStream<L> {
    link: L,
    tx_credits: u16,
    rx_credits: u8,
    pending: VecDeque<u8>,
}
impl<L: CreditLink> CreditStream<L> {
    /// Performs the mandatory ordered credit subscription, data subscription and
    /// initial254-credit write. This is valid for both documented radio profiles.
    /// # Errors
    /// Returns GATT setup errors.
    pub async fn open(mut link: L, profile: RadioProfile) -> Result<Self> {
        link.subscribe_credits(profile).await?;
        link.subscribe_data(profile).await?;
        link.grant_credits(254).await?;
        Ok(Self {
            link,
            tx_credits: 0,
            rx_credits: 254,
            pending: VecDeque::new(),
        })
    }
    /// Returns the radio adapter, discarding only this wrapper's buffered UART bytes.
    #[must_use]
    pub fn into_inner(self) -> L {
        self.link
    }
    async fn receive(&mut self, timeout: Duration) -> Result<()> {
        match self.link.receive(timeout).await? {
            Notification::Credits(n) => {
                self.tx_credits = self
                    .tx_credits
                    .checked_add(u16::from(n))
                    .filter(|n| *n <= 255)
                    .ok_or_else(|| invalid("BLE transmit credits overflow"))?;
            }
            Notification::Data(data) => {
                if data.is_empty() || data.len() > 20 || self.rx_credits == 0 {
                    return Err(invalid("BLE data length or missing receive credit"));
                }
                if self.pending.len() + data.len() > 65536 {
                    return Err(invalid("BLE UART buffer exceeds64KiB"));
                }
                self.rx_credits -= 1;
                self.pending.extend(data);
                if self.rx_credits == 32 {
                    self.link.grant_credits(222).await?;
                    self.rx_credits = 254;
                }
            }
        }
        Ok(())
    }
}
impl<L: CreditLink> ByteStream for CreditStream<L> {
    async fn read(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize> {
        if buf.is_empty() {
            return Err(invalid("empty UART read buffer"));
        }
        for _ in 0..4096 {
            if !self.pending.is_empty() {
                let mut count = 0;
                for dst in buf {
                    let Some(value) = self.pending.pop_front() else {
                        break;
                    };
                    *dst = value;
                    count += 1;
                }
                return Ok(count);
            }
            self.receive(timeout).await?;
        }
        Err(invalid("BLE credit-only receive budget exhausted"))
    }
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        for chunk in data.chunks(20) {
            let mut ready = self.tx_credits != 0;
            for _ in 0..4096 {
                if ready {
                    break;
                }
                self.receive(Duration::from_secs(3)).await?;
                ready = self.tx_credits != 0;
            }
            if !ready {
                return Err(invalid("BLE transmit-credit budget exhausted"));
            }
            self.link.write_data(chunk).await?;
            self.tx_credits -= 1;
        }
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        self.pending.clear();
        for _ in 0..4096 {
            match self.receive(Duration::ZERO).await {
                Ok(()) => self.pending.clear(),
                Err(Error::Timeout) => return Ok(()),
                Err(error) => return Err(error),
            }
        }
        Err(invalid("BLE purge notification budget exhausted"))
    }
}
