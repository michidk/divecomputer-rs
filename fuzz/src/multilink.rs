//! Bounded scripted inputs exercise registration and stateful ML/MLR decoding.
use divecomputer_core::{Error, Result, transport::PacketLink};
use divecomputer_protocol::garmin_descent::multilink::{Multilink, Reliability};
use std::{
    collections::VecDeque,
    future::Future,
    num::NonZeroU64,
    pin::pin,
    task::{Context, Waker},
    time::Duration,
};

struct Script(VecDeque<Vec<u8>>);
impl PacketLink for Script {
    fn max_packet_len(&self) -> usize {
        20
    }
    async fn send(&mut self, _: &[u8]) -> Result<()> {
        Ok(())
    }
    async fn receive(&mut self, _: Duration) -> Result<Vec<u8>> {
        self.0.pop_front().ok_or(Error::Timeout)
    }
    async fn purge(&mut self) -> Result<()> {
        Ok(())
    }
}
pub(super) fn exercise(data: &[u8], selector: u8, fragment: u8) {
    let future = async {
        for raw_registration in [false, true] {
            let reliable = selector & 1 != 0;
            let registration = if raw_registration {
                data.to_vec()
            } else {
                let mut packet = vec![0, 1];
                packet.extend(2u64.to_le_bytes());
                packet.extend([
                    1,
                    0,
                    0,
                    if reliable { 0x83 } else { 0x21 },
                    u8::from(reliable),
                    1,
                ]);
                packet
            };
            let mut input = VecDeque::from([registration]);
            input.extend(
                data.chunks(usize::from(fragment).max(1))
                    .take(16)
                    .map(<[u8]>::to_vec),
            );
            if let Ok(mut link) = Multilink::connect(
                Script(input),
                NonZeroU64::new(2).unwrap(),
                Reliability::Reliable,
                Duration::from_millis(1),
                32,
            )
            .await
            {
                if selector & 2 != 0 {
                    let _ = link.send(&[1]).await;
                }
                let _ = link.receive(Duration::ZERO).await;
                let _ = link.purge().await;
                let _ = link.close().await;
            }
        }
    };
    let mut future = pin!(future);
    assert!(
        future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_ready()
    );
}
