//! Synthetic request replays, not captures or hardware validation.
use super::*;
use core::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};
use divecomputer_core::transport::Clock;
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
};
#[derive(Default)]
struct Link {
    controls: Vec<(ControlRequest, Vec<u8>)>,
    input: VecDeque<Result<Vec<u8>>>,
    output: Vec<Vec<u8>>,
    fail: bool,
    wait: bool,
    elapsed: Rc<Cell<Duration>>,
    read_timeouts: Vec<Duration>,
}
impl ControlTransfer for Link {
    async fn control_out(
        &mut self,
        request: ControlRequest,
        data: &[u8],
        _: Duration,
    ) -> Result<()> {
        if self.wait {
            std::future::pending::<()>().await;
        }
        if self.fail {
            return Err(Error::Disconnected);
        }
        self.controls.push((request, data.to_vec()));
        Ok(())
    }
}
impl BulkTransfer for Link {
    async fn read_bulk(&mut self, data: &mut [u8], timeout: Duration) -> Result<usize> {
        if self.wait {
            std::future::pending::<()>().await;
        }
        self.read_timeouts.push(timeout);
        self.elapsed.set(
            self.elapsed
                .get()
                .saturating_add(Duration::from_millis(2).min(timeout)),
        );
        let bytes = self.input.pop_front().unwrap_or(Err(Error::Timeout))?;
        let out = data
            .get_mut(..bytes.len())
            .ok_or_else(|| Error::Protocol("fixture exceeds read buffer".into()))?;
        out.copy_from_slice(&bytes);
        Ok(bytes.len())
    }
}
impl BulkWrite for Link {
    async fn write_bulk(&mut self, data: &[u8], _: Duration) -> Result<()> {
        if self.wait {
            std::future::pending::<()>().await;
        }
        if self.fail {
            return Err(Error::Disconnected);
        }
        self.output.push(data.to_vec());
        Ok(())
    }
}
#[derive(Default, Clone)]
struct Timer(Rc<RefCell<Vec<Duration>>>, Rc<Cell<Duration>>);
impl Clock for Timer {
    async fn sleep(&self, duration: Duration) {
        self.0.borrow_mut().push(duration);
        self.1.set(self.1.get().saturating_add(duration));
    }
}
impl MonotonicClock for Timer {
    fn now(&self) -> Result<Duration> {
        Ok(self.1.get())
    }
}
fn run<T>(future: impl Future<Output = T>) -> T {
    let mut future = pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("synthetic replay unexpectedly blocked"),
    }
}
fn adapter(bridge: Bridge) -> Result<UsbSerial<Link, Timer>> {
    let timer = Timer::default();
    let link = Link {
        elapsed: Rc::clone(&timer.1),
        ..Link::default()
    };
    UsbSerial::new(link, timer, bridge, 64, Duration::from_secs(2))
}
#[test]
fn published_baud_and_character_format_vectors() -> Result<()> {
    for (baud, value) in [
        (1200, 0x09c4),
        (2400, 0x04e2),
        (4800, 0x0271),
        (9600, 0x4138),
        (19200, 0x809c),
        (38400, 0xc04e),
        (57600, 0xc034),
        (115_200, 0x001a),
        (230_400, 0x000d),
        (460_800, 0x4006),
        (2_000_000, 1),
        (3_000_000, 0),
    ] {
        assert_eq!(ftdi_baud(baud, FtdiPort::Single)?, (value, 0));
    }
    assert!(ftdi_baud(0, FtdiPort::Single).is_err());
    assert!(ftdi_baud(1, FtdiPort::Single).is_err());
    assert!(ftdi_baud(4_000_000, FtdiPort::Single).is_err());
    let channel =
        FtdiPort::Channel(NonZeroU8::new(2).ok_or(Error::Unsupported("fixture channel"))?);
    assert_eq!(ftdi_baud(9600, channel)?, (0x4138, 2));
    assert_eq!(ftdi_baud(961, channel)?, (0x8c31, 0x102));
    let mut settings = SerialSettings::new(9600)?;
    assert_eq!(line_format(settings)?, 8);
    settings.parity = Parity::Odd;
    assert_eq!(line_format(settings)?, 0x108);
    settings.parity = Parity::Even;
    settings.stop_bits = StopBits::Two;
    assert_eq!(line_format(settings)?, 0x1208);
    Ok(())
}
#[test]
fn ftdi_removes_status_from_each_packet_and_rejects_line_errors() -> Result<()> {
    let bridge = Bridge::Ftdi(FtdiPort::Single);
    assert_eq!(
        decode_input(bridge, &[1, 0x60, 10, 11, 1, 0x60, 12], 4)?,
        [10, 11, 12]
    );
    assert!(decode_input(bridge, &[1], 64).is_err());
    for error in [2, 4, 8, 16] {
        assert!(decode_input(bridge, &[1, error, 10], 64).is_err());
    }
    assert_eq!(decode_input(bridge, &[1, 0x60], 64)?, Vec::<u8>::new());
    Ok(())
}
#[test]
fn ftdi_request_sequence_modem_lines_break_and_purge() -> Result<()> {
    run(async {
        let mut serial = adapter(Bridge::Ftdi(FtdiPort::Single))?;
        assert!(serial.write(&[1]).await.is_err());
        serial.configure(SerialSettings::new(9600)?).await?;
        assert_eq!(
            serial
                .link
                .controls
                .iter()
                .map(|(r, _)| (r.request_type, r.request, r.value, r.index))
                .collect::<Vec<_>>(),
            [
                (0x40, 0, 0, 0),
                (0x40, 3, 0x4138, 0),
                (0x40, 4, 8, 0),
                (0x40, 2, 0, 0),
                (0x40, 9, 2, 0),
                (0x40, 1, 0x300, 0)
            ]
        );
        serial.set_dtr(true).await?;
        serial.set_rts(true).await?;
        assert_eq!(
            serial.link.controls.last().map(|(r, _)| r.value),
            Some(0x303)
        );
        serial.send_break(Duration::from_millis(16)).await?;
        assert_eq!(*serial.clock.0.borrow(), [Duration::from_millis(16)]);
        assert_eq!(
            serial
                .link
                .controls
                .iter()
                .rev()
                .take(2)
                .map(|(r, _)| r.value)
                .collect::<Vec<_>>(),
            [8, 0x4008]
        );
        serial.purge().await?;
        assert_eq!(
            serial
                .link
                .controls
                .iter()
                .rev()
                .take(2)
                .map(|(r, _)| (r.request, r.value))
                .collect::<Vec<_>>(),
            [(0, 2), (0, 1)]
        );
        Ok(())
    })
}
#[test]
fn cp210x_purge_restores_baud_format_flow_and_modem_state() -> Result<()> {
    run(async {
        let mut serial = adapter(Bridge::Cp210x { interface: 3 })?;
        let mut settings = SerialSettings::new(57600)?;
        settings.parity = Parity::Odd;
        settings.stop_bits = StopBits::Two;
        serial.configure(settings).await?;
        serial.set_dtr(true).await?;
        serial.set_rts(true).await?;
        serial.link.controls.clear();
        serial.purge().await?;
        let controls = &serial.link.controls;
        assert_eq!(
            controls
                .iter()
                .map(|(r, _)| (r.request_type, r.request, r.value, r.index))
                .collect::<Vec<_>>(),
            [
                (0x41, 0x12, 15, 3),
                (0x41, 0x1e, 0, 3),
                (0x41, 3, 0x812, 3),
                (0x41, 0x13, 0, 3),
                (0x41, 7, 0x303, 3)
            ]
        );
        assert_eq!(
            controls.get(1).map(|(_, data)| data.as_slice()),
            Some(57600u32.to_le_bytes().as_slice())
        );
        assert_eq!(
            controls.get(3).map(|(_, data)| data.as_slice()),
            Some([0; 16].as_slice())
        );
        Ok(())
    })
}
#[test]
fn cdc_line_coding_break_and_bounded_host_drain() -> Result<()> {
    run(async {
        let mut serial = adapter(Bridge::CdcAcm {
            control_interface: 2,
        })?;
        let mut settings = SerialSettings::new(115_200)?;
        settings.parity = Parity::Even;
        serial.configure(settings).await?;
        assert_eq!(
            serial.link.controls.first(),
            Some(&(
                ControlRequest::new(0x21, 0x20, 0, 2),
                vec![0, 0xc2, 1, 0, 0, 2, 8]
            ))
        );
        serial.send_break(Duration::from_millis(20)).await?;
        assert_eq!(
            serial
                .link
                .controls
                .iter()
                .rev()
                .take(2)
                .map(|(r, _)| (r.request, r.value))
                .collect::<Vec<_>>(),
            [(0x23, 0), (0x23, 0xffff)]
        );
        serial.link.input.push_back(Ok(vec![1; 64]));
        serial.purge().await?;
        serial.link.input.extend((0..32).map(|_| Ok(vec![1; 64])));
        assert!(serial.purge().await.is_err());
        assert!(serial.write(&[1]).await.is_err());
        Ok(())
    })
}
#[test]
fn reads_keep_tails_and_allow_completed_timeouts() -> Result<()> {
    run(async {
        let mut serial = adapter(Bridge::Ftdi(FtdiPort::Single))?;
        serial.configure(SerialSettings::new(9600)?).await?;
        serial.link.input.extend([
            Ok(vec![1, 0x60, 1, 2, 3]),
            Err(Error::Timeout),
            Ok(vec![1, 0x60]),
            Ok(vec![1, 0x60, 4]),
        ]);
        let mut buffer = [0; 2];
        assert_eq!(serial.read(&mut buffer, Duration::from_secs(1)).await?, 2);
        assert_eq!(buffer, [1, 2]);
        assert_eq!(serial.read(&mut buffer, Duration::from_secs(1)).await?, 1);
        assert_eq!(buffer.first(), Some(&3));
        assert!(matches!(
            serial.read(&mut buffer, Duration::from_secs(1)).await,
            Err(Error::Timeout)
        ));
        assert_eq!(serial.read(&mut buffer, Duration::from_secs(1)).await?, 1);
        assert_eq!(buffer.first(), Some(&4));
        serial.write(&vec![1; 65537]).await?;
        assert_eq!(
            serial.link.output.iter().map(Vec::len).collect::<Vec<_>>(),
            [65536, 1]
        );
        Ok(())
    })
}
#[test]
fn failed_and_interrupted_operations_require_reconnect() -> Result<()> {
    for action in 0..3 {
        let mut serial = adapter(Bridge::Cp210x { interface: 0 })?;
        run(serial.configure(SerialSettings::new(9600)?))?;
        serial.link.wait = true;
        let mut buffer = [0; 1];
        let pending: std::pin::Pin<Box<dyn Future<Output = Result<()>> + '_>> = match action {
            0 => Box::pin(serial.write(&[1])),
            1 => Box::pin(serial.set_dtr(true)),
            _ => Box::pin(async {
                serial
                    .read(&mut buffer, Duration::from_secs(1))
                    .await
                    .map(|_| ())
            }),
        };
        let mut pending = pending;
        assert!(
            pending
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        drop(pending);
        serial.link.wait = false;
        assert!(run(serial.write(&[1])).is_err());
    }
    let mut serial = adapter(Bridge::Cp210x { interface: 0 })?;
    run(serial.configure(SerialSettings::new(9600)?))?;
    serial.link.fail = true;
    assert!(run(serial.set_rts(true)).is_err());
    serial.link.fail = false;
    assert!(run(serial.write(&[1])).is_err());
    Ok(())
}

#[test]
fn status_heartbeats_do_not_end_a_read_before_its_deadline() -> Result<()> {
    run(async {
        let mut serial = adapter(Bridge::Ftdi(FtdiPort::Single))?;
        serial.configure(SerialSettings::new(9600)?).await?;
        serial
            .link
            .input
            .extend([Ok(vec![1, 0x60]), Ok(vec![1, 0x60]), Ok(vec![1, 0x60, 42])]);
        let mut buffer = [0; 1];
        assert_eq!(
            serial.read(&mut buffer, Duration::from_millis(10)).await?,
            1
        );
        assert_eq!(buffer, [42]);
        assert_eq!(
            serial.link.read_timeouts,
            [
                Duration::from_millis(10),
                Duration::from_millis(8),
                Duration::from_millis(6)
            ]
        );
        serial.link.input.extend((0..10).map(|_| Ok(vec![1, 0x60])));
        serial.link.read_timeouts.clear();
        assert!(matches!(
            serial.read(&mut buffer, Duration::from_millis(5)).await,
            Err(Error::Timeout)
        ));
        assert_eq!(
            serial.link.read_timeouts,
            [
                Duration::from_millis(5),
                Duration::from_millis(3),
                Duration::from_millis(1)
            ]
        );
        Ok(())
    })
}
