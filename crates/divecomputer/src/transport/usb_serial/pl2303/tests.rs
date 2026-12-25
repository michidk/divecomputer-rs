//! Synthetic register and stream replays, not device captures.
use super::*;
use crate::transport::{Clock, Parity, StopBits};
use core::{
    cell::Cell,
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};
use std::{collections::VecDeque, rc::Rc};
struct Link {
    requests: Vec<ControlRequest>,
    data: Vec<Vec<u8>>,
    input: VecDeque<Vec<u8>>,
    read_size: usize,
    wait: bool,
    resets: Vec<u8>,
}
impl Default for Link {
    fn default() -> Self {
        Self {
            requests: Vec::new(),
            data: Vec::new(),
            input: VecDeque::new(),
            read_size: 1,
            wait: false,
            resets: Vec::new(),
        }
    }
}
impl EndpointReset for Link {
    async fn clear_halt(&mut self, endpoint: u8) -> Result<()> {
        if self.wait {
            core::future::pending::<()>().await;
        }
        self.resets.push(endpoint);
        Ok(())
    }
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
        self.requests.push(request);
        self.data.push(data.to_vec());
        Ok(())
    }
}
impl ControlRead for Link {
    async fn control_in(
        &mut self,
        request: ControlRequest,
        data: &mut [u8],
        _: Duration,
    ) -> Result<usize> {
        if self.wait {
            core::future::pending::<()>().await;
        }
        self.requests.push(request);
        self.data.push(Vec::new());
        if let Some(byte) = data.first_mut() {
            *byte = 0xab;
        }
        Ok(self.read_size)
    }
}
impl BulkTransfer for Link {
    async fn read_bulk(&mut self, buffer: &mut [u8], _: Duration) -> Result<usize> {
        if self.wait {
            core::future::pending::<()>().await;
        }
        let data = self.input.pop_front().ok_or(Error::Timeout)?;
        buffer
            .get_mut(..data.len())
            .ok_or(Error::Disconnected)?
            .copy_from_slice(&data);
        Ok(data.len())
    }
}
impl BulkWrite for Link {
    async fn write_bulk(&mut self, data: &[u8], _: Duration) -> Result<()> {
        if self.wait {
            core::future::pending::<()>().await;
        }
        self.data.push(data.to_vec());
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
fn port(generation: Pl2303Generation) -> Result<Pl2303<Link, Timer>> {
    run(Pl2303::open(
        Link::default(),
        Timer::default(),
        generation,
        (0x83, 2),
        64,
        SerialSettings::new(9600)?,
    ))
}
#[test]
fn vendor_exchange_order_generation_and_flow_flags_are_preserved() -> Result<()> {
    for (generation, last) in [
        (Pl2303Generation::Legacy, 0x24),
        (Pl2303Generation::Hx, 0x44),
    ] {
        let port = port(generation)?;
        let requests = &port.serial.link.requests;
        assert_eq!(
            requests.get(..11),
            Some(
                [
                    ControlRequest::new(0xc0, 1, 0x8484, 0),
                    ControlRequest::new(0x40, 1, 0x0404, 0),
                    ControlRequest::new(0xc0, 1, 0x8484, 0),
                    ControlRequest::new(0xc0, 1, 0x8383, 0),
                    ControlRequest::new(0xc0, 1, 0x8484, 0),
                    ControlRequest::new(0x40, 1, 0x0404, 1),
                    ControlRequest::new(0xc0, 1, 0x8484, 0),
                    ControlRequest::new(0xc0, 1, 0x8383, 0),
                    ControlRequest::new(0x40, 1, 0, 1),
                    ControlRequest::new(0x40, 1, 1, 0),
                    ControlRequest::new(0x40, 1, 2, last)
                ]
                .as_slice()
            )
        );
        assert_eq!(
            requests.last(),
            Some(&ControlRequest::new(0x40, 1, 0, 0x0b))
        );
        assert_eq!(
            requests.iter().filter(|r| r.request_type == 0xc0).count(),
            7
        );
        match generation {
            Pl2303Generation::Legacy => assert_eq!(port.serial.link.resets, [0x83, 2]),
            Pl2303Generation::Hxn => unreachable!("separate HXN replay"),
            Pl2303Generation::Hx => {
                assert_eq!(requests.get(11), Some(&ControlRequest::new(0x40, 1, 8, 0)));
            }
        }
    }
    Ok(())
}
#[test]
fn shared_cdc_line_coding_modem_break_and_stream_tails() -> Result<()> {
    let mut port = port(Pl2303Generation::Hx)?;
    let mut settings = SerialSettings::new(57600)?;
    settings.parity = Parity::Odd;
    settings.stop_bits = StopBits::Two;
    run(port.configure(settings))?;
    run(port.set_dtr(true))?;
    run(port.set_rts(true))?;
    run(port.send_break(Duration::from_millis(16)))?;
    assert!(
        port.serial
            .link
            .data
            .contains(&vec![0, 0xe1, 0, 0, 2, 1, 8])
    );
    assert!(
        port.serial
            .link
            .requests
            .contains(&ControlRequest::new(0x21, 0x22, 3, 0))
    );
    assert!(
        port.serial
            .link
            .requests
            .contains(&ControlRequest::new(0x21, 0x23, 65535, 0))
    );
    port.serial.link.input.push_back(vec![1, 2, 3]);
    let mut byte = [0];
    for expected in [1, 2, 3] {
        assert_eq!(run(port.read(&mut byte, Duration::from_secs(1)))?, 1);
        assert_eq!(byte, [expected]);
    }
    run(port.write(&[4, 5]))?;
    assert_eq!(port.serial.link.data.last(), Some(&vec![4, 5]));
    Ok(())
}
#[test]
fn purge_uses_variant_reset_and_discards_buffered_input() -> Result<()> {
    for generation in [Pl2303Generation::Legacy, Pl2303Generation::Hx] {
        let mut port = port(generation)?;
        port.serial.pending = vec![8, 9];
        port.serial.link.requests.clear();
        port.serial.link.resets.clear();
        run(port.purge())?;
        assert_eq!(port.serial.pending, [0u8; 0]);
        match generation {
            Pl2303Generation::Legacy => {
                assert_eq!(port.serial.link.resets, [0x83, 2]);
                assert_eq!(port.serial.link.requests, []);
            }
            Pl2303Generation::Hxn => unreachable!("separate HXN replay"),
            Pl2303Generation::Hx => {
                assert_eq!(port.serial.link.resets, [0u8; 0]);
                assert_eq!(
                    port.serial.link.requests,
                    [
                        ControlRequest::new(0x40, 1, 8, 0),
                        ControlRequest::new(0x40, 1, 9, 0)
                    ]
                );
            }
        }
    }
    Ok(())
}
#[test]
fn invalid_inputs_and_short_register_reads_fail_before_session_use() -> Result<()> {
    for endpoints in [(3, 2), (0x83, 0x82)] {
        let mut link = Link::default();
        assert!(
            run(Pl2303::open(
                &mut link,
                Timer::default(),
                Pl2303Generation::Hx,
                endpoints,
                64,
                SerialSettings::new(9600)?
            ))
            .is_err()
        );
        assert_eq!(link.requests, []);
    }
    let mut link = Link::default();
    assert!(
        run(Pl2303::open(
            &mut link,
            Timer::default(),
            Pl2303Generation::Hx,
            (0x83, 2),
            64,
            SerialSettings::new(850_000)?
        ))
        .is_err()
    );
    assert_eq!(link.requests, []);
    let mut link = Link {
        read_size: 0,
        ..Link::default()
    };
    assert!(
        run(Pl2303::open(
            &mut link,
            Timer::default(),
            Pl2303Generation::Hx,
            (0x83, 2),
            64,
            SerialSettings::new(9600)?
        ))
        .is_err()
    );
    assert_eq!(link.requests.len(), 1);
    Ok(())
}
#[test]
fn interrupted_configuration_or_purge_requires_reconnection() -> Result<()> {
    for action in 0..2 {
        let mut port = port(Pl2303Generation::Hx)?;
        port.serial.link.wait = true;
        let mut f: core::pin::Pin<Box<dyn Future<Output = Result<()>> + '_>> = if action == 0 {
            Box::pin(port.configure(SerialSettings::new(115_200)?))
        } else {
            Box::pin(port.purge())
        };
        assert!(
            f.as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        drop(f);
        port.serial.link.wait = false;
        assert!(run(port.write(&[1])).is_err());
    }
    Ok(())
}

#[test]
fn hxn_uses_distinct_registers_and_preserves_unrelated_flow_flags() -> Result<()> {
    let mut port = port(Pl2303Generation::Hxn)?;
    assert_eq!(
        port.serial.link.requests,
        [
            ControlRequest::new(0x40, 0x80, 7, 3),
            ControlRequest::new(0x21, 0x20, 0, 0),
            ControlRequest::new(0x21, 0x22, 0, 0),
            ControlRequest::new(0xc0, 0x81, 10, 0),
            ControlRequest::new(0x40, 0x80, 10, 0xbf),
        ]
    );
    assert_eq!(port.serial.link.resets, [0u8; 0]);
    port.serial.pending = vec![1, 2];
    port.serial.link.requests.clear();
    run(port.purge())?;
    assert_eq!(port.serial.pending, [0u8; 0]);
    assert_eq!(
        port.serial.link.requests,
        [ControlRequest::new(0x40, 0x80, 7, 3)]
    );
    port.serial.link.input.push_back(vec![5, 6]);
    let mut buffer = [0; 2];
    assert_eq!(run(port.read(&mut buffer, Duration::from_secs(1)))?, 2);
    assert_eq!(buffer, [5, 6]);
    run(port.set_dtr(true))?;
    assert_eq!(
        port.serial.link.requests.last(),
        Some(&ControlRequest::new(0x21, 0x22, 1, 0))
    );
    Ok(())
}
#[test]
fn hxn_short_register_reply_and_interrupted_reset_prevent_further_io() -> Result<()> {
    let mut link = Link {
        read_size: 0,
        ..Link::default()
    };
    assert!(
        run(Pl2303::open(
            &mut link,
            Timer::default(),
            Pl2303Generation::Hxn,
            (0x83, 2),
            64,
            SerialSettings::new(9600)?
        ))
        .is_err()
    );
    assert_eq!(
        link.requests.last(),
        Some(&ControlRequest::new(0xc0, 0x81, 10, 0))
    );
    let mut port = port(Pl2303Generation::Hxn)?;
    port.serial.link.wait = true;
    {
        let mut future = pin!(port.purge());
        assert!(
            future
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
    }
    port.serial.link.wait = false;
    assert!(run(port.write(&[1])).is_err());
    Ok(())
}
