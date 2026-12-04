//! Synthetic raw-dongle transactions, not captured traffic.
use super::*;
use core::{
    cell::Cell,
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};
use divecomputer_core::transport::Clock;
use std::{collections::VecDeque, rc::Rc};
#[derive(Default)]
struct Link {
    registers: Vec<ControlRequest>,
    statuses: VecDeque<Vec<u8>>,
    input: VecDeque<Result<Vec<u8>>>,
    output: Vec<Vec<u8>>,
    wait: bool,
}
impl ControlTransfer for Link {
    async fn control_out(
        &mut self,
        request: ControlRequest,
        data: &[u8],
        _: Duration,
    ) -> Result<()> {
        if self.wait {
            core::future::pending::<()>().await;
        }
        assert_eq!(data, []);
        self.registers.push(request);
        Ok(())
    }
}
impl ControlRead for Link {
    async fn control_in(
        &mut self,
        request: ControlRequest,
        buffer: &mut [u8],
        _: Duration,
    ) -> Result<usize> {
        if self.wait {
            core::future::pending::<()>().await;
        }
        if request.request == 1 {
            assert_eq!(request, ControlRequest::new(0xc0, 1, 0, 5));
        } else {
            assert_eq!(request, ControlRequest::new(0xc0, 0x0f, 0, 7));
        }
        let bytes = self
            .statuses
            .pop_front()
            .unwrap_or_else(|| vec![0; buffer.len()]);
        buffer
            .get_mut(..bytes.len())
            .ok_or_else(invalid)?
            .copy_from_slice(&bytes);
        Ok(bytes.len())
    }
}
impl BulkTransfer for Link {
    async fn read_bulk(&mut self, buffer: &mut [u8], _: Duration) -> Result<usize> {
        if self.wait {
            core::future::pending::<()>().await;
        }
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
#[derive(Default)]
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
fn adapter(variant: Stir4200) -> Result<RawSir<Link, Timer>> {
    RawSir::new(Link::default(), Timer::default(), variant, 256, 64)
}
#[test]
fn initialization_variants_and_speed_register_are_explicit() -> Result<()> {
    for (variant, first, count) in [
        (Stir4200::Standard, (3, 1), 11),
        (Stir4200::Compatible1685, (8, 0x15), 9),
    ] {
        let mut link = adapter(variant)?;
        assert!(run(link.send(&[1, 2])).is_err());
        run(link.configure(9600, 11))?;
        assert_eq!(link.link.registers.len(), count);
        assert_eq!(
            link.link.registers.first().map(|r| (r.index, r.value)),
            Some(first)
        );
        assert_eq!(
            link.link.registers.last(),
            Some(&ControlRequest::new(0x40, 3, 0x77, 2))
        );
        run(link.configure(115_200, 0))?;
        assert_eq!(
            link.link.registers.last(),
            Some(&ControlRequest::new(0x40, 3, 9, 2))
        );
        assert!(run(link.configure(12345, 0)).is_err());
        assert!(run(link.configure(9600, 49)).is_err());
    }
    Ok(())
}
#[test]
fn sir_transmit_uses_specification_vector_and_polls_fifo() -> Result<()> {
    let mut link = adapter(Stir4200::Standard)?;
    run(link.configure(9600, 0))?;
    link.link.statuses.extend([vec![0x10, 0, 0], vec![0, 0, 0]]);
    run(link.send(&[0x55, 0x11]))?;
    assert_eq!(
        link.link.output,
        [vec![0x55, 0xaa, 6, 0, 0xc0, 0x55, 0x11, 0, 0xa3, 0xc1]]
    );
    assert_eq!(link.clock.now()?, Duration::from_millis(1));
    Ok(())
}
#[test]
fn partial_frame_survives_timeout_and_coalesced_frames_keep_tails() -> Result<()> {
    let mut link = adapter(Stir4200::Standard)?;
    run(link.configure(9600, 11))?;
    let frame = encode(&[0x54, 0x11], 0)?;
    let mut tail = frame.get(3..).ok_or_else(invalid)?.to_vec();
    tail.extend(encode(&[0x54, 0x31], 0)?);
    link.link.input.extend([
        Ok(frame.get(..3).ok_or_else(invalid)?.to_vec()),
        Err(Error::Timeout),
        Ok(tail),
    ]);
    assert!(matches!(
        run(link.receive(Duration::from_secs(1))),
        Err(Error::Timeout)
    ));
    assert_eq!(run(link.receive(Duration::from_secs(1)))?, [0x54, 0x11]);
    assert_eq!(run(link.receive(Duration::from_secs(1)))?, [0x54, 0x31]);
    Ok(())
}
#[test]
fn bad_fcs_short_status_and_busy_deadline_require_reconnect() -> Result<()> {
    let mut link = adapter(Stir4200::Standard)?;
    run(link.configure(9600, 11))?;
    link.link
        .input
        .push_back(Ok(vec![0xc0, 0x54, 0x11, 0, 0, 0xc1]));
    assert!(run(link.receive(Duration::from_secs(1))).is_err());
    assert!(run(link.send(&[1, 2])).is_err());
    let mut link = adapter(Stir4200::Standard)?;
    run(link.configure(9600, 11))?;
    link.link.statuses.push_back(vec![0]);
    assert!(run(link.send(&[1, 2])).is_err());
    assert!(run(link.send(&[1, 2])).is_err());
    let mut link = adapter(Stir4200::Standard)?;
    run(link.configure(9600, 11))?;
    link.link
        .statuses
        .extend((0..2048).map(|_| vec![0x10, 0, 0]));
    assert!(matches!(run(link.send(&[1, 2])), Err(Error::Timeout)));
    assert!(link.clock.now()? <= Duration::from_secs(2));
    Ok(())
}
#[test]
fn canceled_operations_and_nonidle_purge_are_bounded() -> Result<()> {
    for action in 0..3 {
        let mut link = adapter(Stir4200::Standard)?;
        run(link.configure(9600, 11))?;
        link.link.wait = true;
        let mut f: core::pin::Pin<Box<dyn Future<Output = Result<()>> + '_>> = match action {
            0 => Box::pin(link.send(&[1, 2])),
            1 => Box::pin(link.configure(115_200, 0)),
            _ => Box::pin(async { link.receive(Duration::from_secs(1)).await.map(|_| ()) }),
        };
        assert!(
            f.as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        drop(f);
        link.link.wait = false;
        assert!(run(link.send(&[1, 2])).is_err());
    }
    let mut link = adapter(Stir4200::Standard)?;
    run(link.configure(9600, 11))?;
    run(link.purge())?;
    link.link.input.extend((0..32).map(|_| Ok(vec![0; 64])));
    assert!(run(link.purge()).is_err());
    assert!(run(link.send(&[1, 2])).is_err());
    Ok(())
}

#[test]
fn mcs_registers_transmit_length_and_transfer_receive_are_explicit() -> Result<()> {
    let mut link =
        RawSir::mcs7780_transfer_experimental(Link::default(), Timer::default(), 256, 64)?;
    run(link.configure(9600, 0))?;
    assert_eq!(
        link.link.registers.first(),
        Some(&ControlRequest::new(0x40, 0x0e, 0xd722, 0))
    );
    assert_eq!(
        link.link.registers.last(),
        Some(&ControlRequest::new(0x40, 0x0e, 0x5620, 0))
    );
    assert_eq!(link.link.registers.len(), 10);
    link.link.statuses.extend([vec![1, 0], vec![0, 0]]);
    run(link.send(&[0x55, 0x11]))?;
    assert_eq!(
        link.link.output,
        [vec![9, 0, 0xc0, 0xc0, 0x55, 0x11, 0, 0xa3, 0xc1]]
    );
    assert_eq!(link.clock.now()?, Duration::from_millis(1));
    let wire = encode(&[0x54, 0xc1, 0x7d], 0)?;
    link.link.input.push_back(Ok(wire
        .get(1..wire.len().saturating_sub(1))
        .ok_or_else(invalid)?
        .to_vec()));
    assert_eq!(
        run(link.receive(Duration::from_secs(1)))?,
        [0x54, 0xc1, 0x7d]
    );
    run(link.configure(115_200, 11))?;
    assert_eq!(
        link.link.registers.last(),
        Some(&ControlRequest::new(0x40, 0x0e, 0x56a0, 0))
    );
    Ok(())
}
#[test]
fn mcs_partial_corrupt_or_unbounded_bodies_fail_without_prefix_acceptance() -> Result<()> {
    for input in [
        vec![0x54, 0x11, 0, 0],
        vec![0xc0, 0x54, 0x11],
        vec![0x54],
        vec![0; 576],
    ] {
        let mut link =
            RawSir::mcs7780_transfer_experimental(Link::default(), Timer::default(), 256, 64)?;
        run(link.configure(9600, 0))?;
        link.link.input.push_back(Ok(input));
        assert!(run(link.receive(Duration::from_secs(1))).is_err());
        assert!(run(link.send(&[1, 2])).is_err());
    }
    Ok(())
}
#[test]
fn mcs_timeout_is_reusable_but_canceled_input_requires_reconnect() -> Result<()> {
    let mut link =
        RawSir::mcs7780_transfer_experimental(Link::default(), Timer::default(), 256, 64)?;
    run(link.configure(9600, 0))?;
    assert!(matches!(
        run(link.receive(Duration::from_secs(1))),
        Err(Error::Timeout)
    ));
    run(link.send(&[0x55, 0x11]))?;
    link.link.wait = true;
    let mut future = Box::pin(link.receive(Duration::from_secs(1)));
    assert!(
        future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    drop(future);
    link.link.wait = false;
    assert!(run(link.receive(Duration::from_secs(1))).is_err());
    Ok(())
}
