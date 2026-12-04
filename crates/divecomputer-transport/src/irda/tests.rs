//! Synthetic USB request replays, not captures or hardware validation.
use super::{ClassBridge, Header, bofs, invalid, speed};
use core::time::Duration;
use core::{
    cell::Cell,
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};
use divecomputer_core::{
    Error, Result,
    irda::link::Physical,
    transport::{BulkTransfer, BulkWrite, MonotonicClock, PacketLink},
};
use divecomputer_core::{
    irda::link::Stream,
    transport::{ByteStream, Clock},
};
use std::{collections::VecDeque, rc::Rc};
#[derive(Default)]
struct Link {
    input: VecDeque<Result<Vec<u8>>>,
    output: Vec<Vec<u8>>,
    wait: bool,
    elapsed: Rc<Cell<Duration>>,
}
impl BulkTransfer for Link {
    async fn read_bulk(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize> {
        if self.wait {
            core::future::pending::<()>().await;
        }
        self.elapsed.set(
            self.elapsed
                .get()
                .saturating_add(Duration::from_millis(1).min(timeout)),
        );
        let data = self.input.pop_front().unwrap_or(Err(Error::Timeout))?;
        buffer
            .get_mut(..data.len())
            .ok_or_else(invalid)?
            .copy_from_slice(&data);
        Ok(data.len())
    }
}
impl BulkWrite for Link {
    async fn write_bulk(&mut self, data: &[u8], _: Duration) -> Result<()> {
        if self.wait {
            core::future::pending::<()>().await;
        }
        self.output.push(data.to_vec());
        Ok(())
    }
}
#[derive(Default, Clone)]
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
fn run<T>(future: impl Future<Output = T>) -> T {
    let mut f = pin!(future);
    match f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(v) => v,
        Poll::Pending => panic!("fixture unexpectedly blocked"),
    }
}
fn adapter(header: Header) -> Result<ClassBridge<Link, Timer>> {
    let timer = Timer::default();
    let link = Link {
        elapsed: Rc::clone(&timer.0),
        ..Link::default()
    };
    ClassBridge::new(link, timer, header, 256, 64)
}
#[test]
fn standard_settings_and_header_boundaries() -> Result<()> {
    let mut bridge = adapter(Header::Standard)?;
    assert!(run(bridge.send(&[1, 2])).is_err());
    run(bridge.configure(9600, 11))?;
    run(bridge.send(&[0x55, 0x11]))?;
    run(bridge.configure(115_200, 0))?;
    assert_eq!(
        bridge.link.output,
        [vec![0x32], vec![0, 0x55, 0x11], vec![0x86]]
    );
    bridge.link.input.push_back(Ok(vec![0, 0x54, 0x11]));
    assert_eq!(run(bridge.receive(Duration::from_secs(1)))?, [0x54, 0x11]);
    assert!(run(bridge.send(&[1])).is_err());
    assert!(run(bridge.send(&[1; 257])).is_err());
    assert!(run(bridge.configure(12345, 0)).is_err());
    assert!(run(bridge.configure(9600, 49)).is_err());
    Ok(())
}
#[test]
fn provisional_three_byte_header_is_explicit() -> Result<()> {
    let mut bridge = adapter(Header::Stir421xExperimental)?;
    run(bridge.configure(9600, 11))?;
    run(bridge.configure(115_200, 0))?;
    run(bridge.send(&[0x55, 0x11]))?;
    assert_eq!(
        bridge.link.output,
        [
            vec![2, 0, 0],
            vec![0x32, 0, 0],
            vec![6, 0, 0],
            vec![0x76, 0, 0],
            vec![0, 0, 4, 0x55, 0x11]
        ]
    );
    bridge.link.input.push_back(Ok(vec![0, 0, 4, 0x54, 0x11]));
    assert_eq!(run(bridge.receive(Duration::from_secs(1)))?, [0x54, 0x11]);
    assert!(run(bridge.configure(19200, 0)).is_err());
    Ok(())
}
#[test]
fn idle_packets_and_timeouts_keep_total_deadline_and_retry() -> Result<()> {
    let mut bridge = adapter(Header::Standard)?;
    run(bridge.configure(9600, 11))?;
    bridge
        .link
        .input
        .extend([Ok(vec![0]), Ok(vec![0]), Ok(vec![0, 0x54, 0x11])]);
    assert_eq!(run(bridge.receive(Duration::from_millis(5)))?, [0x54, 0x11]);
    bridge.link.input.extend((0..10).map(|_| Ok(vec![0])));
    assert!(matches!(
        run(bridge.receive(Duration::from_millis(2))),
        Err(Error::Timeout)
    ));
    bridge.link.input.clear();
    bridge.link.input.push_back(Ok(vec![0, 0x54, 0x11]));
    assert_eq!(run(bridge.receive(Duration::from_secs(1)))?, [0x54, 0x11]);
    Ok(())
}
#[test]
fn malformed_headers_and_failed_or_canceled_io_poison() -> Result<()> {
    for packet in [vec![0], vec![0, 0, 0, 1]] {
        let mut bridge = adapter(Header::Stir421xExperimental)?;
        run(bridge.configure(9600, 11))?;
        bridge.link.input.push_back(Ok(packet));
        assert!(run(bridge.receive(Duration::from_secs(1))).is_err());
        assert!(run(bridge.send(&[1, 2])).is_err());
    }
    for action in 0..3 {
        let mut bridge = adapter(Header::Standard)?;
        run(bridge.configure(9600, 11))?;
        bridge.link.wait = true;
        let mut future: core::pin::Pin<Box<dyn Future<Output = Result<()>> + '_>> = match action {
            0 => Box::pin(bridge.send(&[1, 2])),
            1 => Box::pin(bridge.configure(115_200, 0)),
            _ => Box::pin(async { bridge.receive(Duration::from_secs(1)).await.map(|_| ()) }),
        };
        assert!(
            future
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        drop(future);
        bridge.link.wait = false;
        assert!(run(bridge.send(&[1, 2])).is_err());
    }
    Ok(())
}
#[test]
fn purge_is_bounded_and_requires_reusable_idle_timeouts() -> Result<()> {
    let mut bridge = adapter(Header::Standard)?;
    run(bridge.configure(9600, 11))?;
    bridge
        .link
        .input
        .extend([Ok(vec![0, 0x54, 0x11]), Err(Error::Timeout)]);
    run(bridge.purge())?;
    bridge
        .link
        .input
        .extend((0..32).map(|_| Ok(vec![0, 0x54, 0x11])));
    assert!(run(bridge.purge()).is_err());
    assert!(run(bridge.send(&[1, 2])).is_err());
    Ok(())
}
#[test]
fn core_link_runs_over_actual_bridge_adapter_and_closes() -> Result<()> {
    let host = [1, 2, 3, 4];
    let remote = [5, 6, 7, 8];
    let mut ua = vec![0, 0x54, 0x73];
    ua.extend(remote);
    ua.extend(host);
    ua.extend([
        1, 2, 0x20, 0, 0x82, 1, 1, 0x83, 1, 1, 0x84, 1, 1, 0x85, 1, 0x80, 0x86, 1, 1, 8, 1, 1,
    ]);
    let mut bridge = adapter(Header::Standard)?;
    bridge.link.input.extend([
        Ok(ua),
        Ok(vec![0, 0x54, 0x11]),
        Ok(vec![0, 0x54, 0x30, 0x82, 1, 0x81, 0, 16]),
        Ok(vec![0, 0x54, 0x51]),
        Ok(vec![0, 0x54, 0x52, 2, 1, 0, 0xaa]),
        Ok(vec![0, 0x54, 0x73]),
    ]);
    let mut stream = run(Stream::connect(
        &mut bridge,
        Timer::default(),
        host,
        remote,
        0x2a,
        2,
    ))?;
    run(stream.write(&[0xc1]))?;
    let mut byte = [0];
    assert_eq!(run(stream.read(&mut byte, Duration::from_secs(1)))?, 1);
    assert_eq!(byte, [0xaa]);
    run(stream.close())?;
    drop(stream);
    assert_eq!(bridge.link.output.first(), Some(&vec![0x32]));
    assert_eq!(bridge.link.output.last(), Some(&vec![0x32]));
    Ok(())
}
#[test]
fn allocation_and_mode_limits_fail_before_io() -> Result<()> {
    for (maximum, packet) in [(65, 64), (4097, 64), (256, 0), (256, 1025)] {
        assert!(
            ClassBridge::new(
                Link::default(),
                Timer::default(),
                Header::Standard,
                maximum,
                packet
            )
            .is_err()
        );
    }
    let bridge = adapter(Header::Standard)?;
    assert_eq!(bridge.allocation, 320);
    assert_eq!(bofs(11)?, 3);
    assert_eq!(bofs(0)?, 8);
    assert_eq!(speed(115_200)?, 6);
    Ok(())
}
