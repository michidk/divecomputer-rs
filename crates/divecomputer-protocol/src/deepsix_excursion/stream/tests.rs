//! Synthetic byte-stream fragmentation and failure cases, not captured traffic.
#![allow(clippy::panic)]
use super::*;
use crate::deepsix_excursion::encode_frame;
use alloc::{boxed::Box, collections::VecDeque, vec};
use core::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};
use divecomputer_core::transport::Clock;
#[derive(Default)]
struct Stream {
    input: VecDeque<Vec<u8>>,
    writes: Vec<Vec<u8>>,
    wait: bool,
}
impl ByteStream for Stream {
    async fn read(&mut self, buffer: &mut [u8], _: Duration) -> Result<usize> {
        if self.wait {
            core::future::pending::<()>().await;
        }
        let bytes = self.input.pop_front().ok_or(Error::Timeout)?;
        let take = bytes.len().min(buffer.len());
        buffer
            .get_mut(..take)
            .ok_or_else(|| invalid("fixture buffer"))?
            .copy_from_slice(bytes.get(..take).ok_or_else(|| invalid("fixture bytes"))?);
        if take < bytes.len() {
            self.input.push_front(
                bytes
                    .get(take..)
                    .ok_or_else(|| invalid("fixture tail"))?
                    .to_vec(),
            );
        }
        Ok(take)
    }
    fn write(&mut self, data: &[u8]) -> impl Future<Output = Result<()>> {
        self.writes.push(data.to_vec());
        core::future::ready(Ok(()))
    }
    fn purge(&mut self) -> impl Future<Output = Result<()>> {
        self.input.clear();
        core::future::ready(Ok(()))
    }
}
struct Timer;
impl Clock for Timer {
    async fn sleep(&self, _: Duration) {}
}
impl MonotonicClock for Timer {
    fn now(&self) -> Result<Duration> {
        Ok(Duration::ZERO)
    }
}
fn run<T>(future: impl Future<Output = T>) -> T {
    let mut future = pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("fixture blocked"),
    }
}
#[test]
fn split_headers_payloads_and_coalesced_frames_preserve_bytes() -> Result<()> {
    let frame = encode_frame(0xa1, 1, 1, &[1; 255])?;
    for split in 1..frame.len() {
        let mut stream = Stream::default();
        stream
            .input
            .push_back(frame.get(..split).ok_or_else(|| invalid("split"))?.to_vec());
        let mut tail = frame.get(split..).ok_or_else(|| invalid("tail"))?.to_vec();
        tail.extend(&frame);
        stream.input.push_back(tail);
        let mut link = FrameLink::new(stream, Timer);
        for _ in 0..2 {
            assert_eq!(run(link.receive(Duration::from_secs(3)))?, frame);
        }
    }
    Ok(())
}
#[test]
fn outgoing_frame_validation_and_purge_are_checked() -> Result<()> {
    let mut link = FrameLink::new(Stream::default(), Timer);
    let frame = encode_frame(0xa0, 1, 1, &[])?;
    assert_eq!(link.max_packet_len(), 260);
    assert!(run(link.send(&[1, 2, 3])).is_err());
    run(link.send(&frame))?;
    assert_eq!(link.stream.writes, [frame]);
    link.stream.input.push_back(vec![1]);
    run(link.purge())?;
    assert_eq!(link.into_inner().input.len(), 0);
    Ok(())
}
#[test]
fn truncated_corrupt_and_canceled_receives_poison_the_link() -> Result<()> {
    for bytes in [vec![0xa1, 1], vec![0xa1, 1, 1, 0, 0]] {
        let mut stream = Stream::default();
        stream.input.push_back(bytes);
        let mut link = FrameLink::new(stream, Timer);
        assert!(run(link.receive(Duration::from_secs(3))).is_err());
        assert!(run(link.purge()).is_err());
    }
    let mut link = FrameLink::new(
        Stream {
            wait: true,
            ..Stream::default()
        },
        Timer,
    );
    let mut receive = Box::pin(link.receive(Duration::from_secs(3)));
    assert!(
        receive
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    drop(receive);
    assert!(run(link.send(&encode_frame(0xa0, 1, 1, &[])?)).is_err());
    Ok(())
}

struct AdvancingTimer(core::cell::RefCell<VecDeque<Duration>>);
impl Clock for AdvancingTimer {
    async fn sleep(&self, _: Duration) {}
}
impl MonotonicClock for AdvancingTimer {
    fn now(&self) -> Result<Duration> {
        self.0
            .borrow_mut()
            .pop_front()
            .ok_or_else(|| invalid("fixture clock exhausted"))
    }
}
#[test]
fn final_read_past_deadline_times_out_and_poisons_link() -> Result<()> {
    let mut stream = Stream::default();
    stream.input.push_back(encode_frame(0xa1, 1, 1, &[])?);
    let timer = AdvancingTimer(core::cell::RefCell::new(
        [0, 0, 1, 2, 4].map(Duration::from_secs).into(),
    ));
    let mut link = FrameLink::new(stream, timer);
    assert_eq!(
        run(link.receive(Duration::from_secs(3))),
        Err(Error::Timeout)
    );
    assert!(run(link.purge()).is_err());
    Ok(())
}
