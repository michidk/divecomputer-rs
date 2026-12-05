//! Synthetic link exchanges, not recorded device sessions.
extern crate std;
use super::{PARAMETERS, Physical, State, Stream, decode_discovery, discover, validate_ua};
use crate::{
    Error, Result,
    transport::{ByteStream, Clock, MonotonicClock, PacketLink},
};
use alloc::{vec, vec::Vec};
use core::{
    cell::Cell,
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
    time::Duration,
};
use std::{collections::VecDeque, rc::Rc};
const HOST: [u8; 4] = [0x12, 0x34, 0x56, 0x78];
const REMOTE: [u8; 4] = [4, 3, 2, 1];
#[derive(Default)]
struct Link {
    input: VecDeque<Result<Vec<u8>>>,
    output: Vec<Vec<u8>>,
    settings: Vec<(u32, u8)>,
    elapsed: Rc<Cell<Duration>>,
    wait: bool,
    reset_fail: bool,
}
#[derive(Clone, Default)]
struct Timer(Rc<Cell<Duration>>);
impl Clock for Timer {
    async fn sleep(&self, duration: Duration) {
        self.0.set(self.0.get().saturating_add(duration));
    }
}
impl MonotonicClock for Timer {
    fn now(&self) -> Result<Duration> {
        Ok(self.0.get())
    }
}
impl PacketLink for Link {
    fn max_packet_len(&self) -> usize {
        258
    }
    async fn send(&mut self, frame: &[u8]) -> Result<()> {
        if self.wait {
            core::future::pending::<()>().await;
        }
        self.output.push(frame.to_vec());
        Ok(())
    }
    async fn receive(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        if self.wait {
            core::future::pending::<()>().await;
        }
        let result = self.input.pop_front().unwrap_or(Err(Error::Timeout));
        if matches!(result, Err(Error::Timeout)) {
            self.elapsed.set(self.elapsed.get().saturating_add(timeout));
        }
        result
    }
    fn purge(&mut self) -> impl Future<Output = Result<()>> {
        core::future::ready(Ok(()))
    }
}
impl Physical for Link {
    fn configure(&mut self, baud: u32, extra_bofs: u8) -> impl Future<Output = Result<()>> {
        let result = if baud == 9600 && self.settings.len() > 1 && self.reset_fail {
            Err(Error::Disconnected)
        } else {
            self.settings.push((baud, extra_bofs));
            Ok(())
        };
        core::future::ready(result)
    }
}
fn run<T>(future: impl Future<Output = T>) -> T {
    let mut future = pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(v) => v,
        Poll::Pending => panic!("fixture unexpectedly blocked"),
    }
}
fn ua() -> Vec<u8> {
    let mut data = vec![0x54, 0x73];
    data.extend(REMOTE);
    data.extend(HOST);
    data.extend(PARAMETERS);
    data
}
fn connected(extra: impl IntoIterator<Item = Result<Vec<u8>>>) -> Result<Stream<Link, Timer>> {
    let timer = Timer::default();
    let mut input = VecDeque::from([
        Ok(ua()),
        Ok(vec![0x54, 0x11]),
        Ok(vec![0x54, 0x30, 0x82, 1, 0x81, 0, 16]),
    ]);
    input.extend(extra);
    run(Stream::connect(
        Link {
            input,
            elapsed: Rc::clone(&timer.0),
            ..Link::default()
        },
        timer,
        HOST,
        REMOTE,
        0x2a,
        2,
    ))
}
#[test]
fn discovery_slots_addresses_hints_and_nickname() -> Result<()> {
    let mut response = vec![0xfe, 0xbf, 1];
    response.extend(REMOTE);
    response.extend(HOST);
    response.extend([1, 0, 0, 0x82, 0x20, 0]);
    response.extend(b"UWATEC Galileo");
    let device = decode_discovery(&response, HOST)?;
    assert_eq!(device.address, REMOTE);
    assert_eq!(device.nickname, b"UWATEC Galileo");
    for count in 0..15 {
        assert!(decode_discovery(response.get(..count).unwrap_or_default(), HOST).is_err());
    }
    let timer = Timer::default();
    let mut link = Link {
        input: VecDeque::from([Ok(response.clone()), Ok(response)]),
        elapsed: Rc::clone(&timer.0),
        ..Link::default()
    };
    let found = run(discover(&mut link, &timer, HOST, b"divecomputer-rs"))?;
    assert_eq!(found, [device]);
    assert_eq!(link.output.len(), 7);
    assert_eq!(link.output.first().and_then(|v| v.get(12)), Some(&0));
    assert_eq!(link.output.last().and_then(|v| v.get(12)), Some(&255));
    assert!(timer.now()? >= Duration::from_millis(600));
    Ok(())
}
#[test]
fn qos_rejects_missing_duplicate_truncated_and_incompatible_parameters() -> Result<()> {
    validate_ua(&ua(), HOST, REMOTE, 0x2a)?;
    for count in 0..ua().len() {
        assert!(validate_ua(ua().get(..count).unwrap_or_default(), HOST, REMOTE, 0x2a).is_err());
    }
    let mut duplicate = ua();
    duplicate.extend([1, 2, 0x20, 0]);
    assert!(validate_ua(&duplicate, HOST, REMOTE, 0x2a).is_err());
    let mut incompatible = ua();
    *incompatible.get_mut(12).ok_or(Error::Disconnected)? = 2;
    assert!(validate_ua(&incompatible, HOST, REMOTE, 0x2a).is_err());
    assert!(validate_ua(&ua(), REMOTE, HOST, 0x2a).is_err());
    Ok(())
}
#[test]
fn connect_splits_commands_and_restores_discovery_mode_on_close() -> Result<()> {
    let mut stream = connected([
        Ok(vec![0x54, 0x51]),
        Ok(vec![0x54, 0x71]),
        Ok(vec![0x54, 0x91]),
        Ok(vec![0x54, 0x73]),
    ])?;
    assert_eq!(stream.link.settings, [(9600, 11), (115_200, 0)]);
    run(stream.write(&[9; 130]))?;
    assert_eq!(
        stream
            .link
            .output
            .iter()
            .skip(3)
            .map(Vec::len)
            .collect::<Vec<_>>(),
        [66, 66, 13]
    );
    assert_eq!(stream.tx, 4);
    run(stream.close())?;
    run(stream.close())?;
    assert_eq!(stream.link.settings.last(), Some(&(9600, 11)));
    assert!(matches!(run(stream.write(&[1])), Err(Error::Disconnected)));
    Ok(())
}
#[test]
fn duplicate_frames_do_not_repeat_data_or_credits_and_tails_survive() -> Result<()> {
    let first = vec![0x54, 0x32, 2, 1, 0, 10, 11];
    let mut stream = connected([
        Ok(first.clone()),
        Ok(first),
        Ok(vec![0x54, 0x34, 2, 1, 0, 12]),
        Ok(vec![0x54, 0x51]),
        Ok(vec![0x54, 0x71]),
    ])?;
    let mut data = [0; 1];
    for value in [10, 11, 12] {
        assert_eq!(run(stream.read(&mut data, Duration::from_secs(2)))?, 1);
        assert_eq!(data, [value]);
    }
    assert_eq!(stream.rx, 3);
    assert_eq!(stream.grant, 2);
    run(stream.write(&[42]))?;
    assert_eq!(stream.rx_credits, 16);
    assert_eq!(stream.tx_credits, 15);
    assert_eq!(
        stream
            .link
            .output
            .iter()
            .rev()
            .nth(1)
            .and_then(|v| v.get(2..)),
        Some([1, 2, 2].as_slice())
    );
    Ok(())
}
#[test]
fn receiver_busy_can_acknowledge_outstanding_frame_during_poll() -> Result<()> {
    let mut stream = connected([Ok(vec![0x54, 0x35]), Ok(vec![0x54, 0x51])])?;
    run(stream.write(&[1]))?;
    assert_eq!(stream.tx, 2);
    assert_eq!(stream.link.output.len(), 5);
    assert_eq!(stream.link.output.last(), Some(&vec![0x55, 0x31]));
    Ok(())
}
#[test]
fn timeout_retries_poison_and_cleanup_remains_available() -> Result<()> {
    let mut stream = connected([
        Err(Error::Timeout),
        Err(Error::Timeout),
        Err(Error::Timeout),
        Ok(vec![0x54, 0x73]),
    ])?;
    assert!(matches!(run(stream.write(&[1])), Err(Error::Timeout)));
    assert_eq!(stream.link.output.len(), 6);
    assert!(run(stream.write(&[1])).is_err());
    run(stream.close())?;
    assert_eq!(stream.link.settings.last(), Some(&(9600, 11)));
    Ok(())
}
#[test]
fn canceled_future_poisoning_and_invalid_sequences() -> Result<()> {
    let mut stream = connected([])?;
    stream.link.wait = true;
    {
        let mut future = pin!(stream.write(&[1]));
        assert!(
            future
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
    }
    stream.link.wait = false;
    assert!(run(stream.write(&[2])).is_err());
    for invalid in [
        vec![0x54, 0x72, 2, 1, 0, 1],
        vec![0x54, 0x36, 2, 1, 0, 1],
        vec![0x54, 0x32, 2, 1, 0x80, 1],
        vec![0x55, 0x31],
        vec![0x54, 0x21],
    ] {
        let mut stream = connected([Ok(invalid)])?;
        assert!(run(stream.read(&mut [0; 1], Duration::from_secs(1))).is_err());
        assert!(stream.state == State::InFlight);
    }
    Ok(())
}
#[test]
fn credit_exhaustion_and_sequence_wrap_are_checked() -> Result<()> {
    let mut replies = Vec::new();
    for nr in [2, 3, 4, 5, 6, 7, 0, 1] {
        replies.push(Ok(vec![0x54, (nr << 5) | 0x11]));
    }
    let mut stream = connected(replies)?;
    for _ in 0..8 {
        run(stream.write(&[1]))?;
    }
    assert_eq!(stream.tx, 1);
    assert_eq!(stream.tx_credits, 8);
    stream.rx_credits = 0;
    assert!(stream.multiplex(&[2, 1, 0, 1]).is_err());
    Ok(())
}

#[test]
fn buffered_payload_precedes_failing_credit_maintenance() -> Result<()> {
    let mut stream = connected([
        Ok(vec![0x54, 0x32, 2, 1, 0, 10]),
        Ok(vec![0x54, 0x34, 2, 1, 0, 11]),
        Err(Error::Timeout),
        Err(Error::Timeout),
        Err(Error::Timeout),
    ])?;
    let mut byte = [0; 1];
    for value in [10, 11] {
        assert_eq!(run(stream.read(&mut byte, Duration::from_secs(2)))?, 1);
        assert_eq!(byte, [value]);
    }
    assert!(matches!(
        run(stream.read(&mut byte, Duration::from_secs(2))),
        Err(Error::Timeout)
    ));
    Ok(())
}
#[test]
fn canceled_close_and_failed_physical_reset_can_be_retried() -> Result<()> {
    let mut stream = connected([
        Ok(vec![0x54, 0x73]),
        Ok(vec![0x54, 0x73]),
        Ok(vec![0x54, 0x73]),
    ])?;
    stream.link.wait = true;
    {
        let mut closing = pin!(stream.close());
        assert!(
            closing
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
    }
    stream.link.wait = false;
    stream.link.reset_fail = true;
    assert!(run(stream.close()).is_err());
    assert!(stream.state == State::InFlight);
    stream.link.reset_fail = false;
    run(stream.close())?;
    assert_eq!(stream.link.settings.last(), Some(&(9600, 11)));
    Ok(())
}
