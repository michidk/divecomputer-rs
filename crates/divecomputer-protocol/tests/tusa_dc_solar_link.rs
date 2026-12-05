//! Specification-derived synthetic Solar Link replies, not hardware captures.
#![cfg(feature = "tusa-dc-solar-link")]
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unused_async_trait_impl
)]
use divecomputer_core::{
    Error, Result,
    transport::{Clock, PacketLink},
};
use divecomputer_protocol::tusa_dc_solar_link::{
    ControlLink, Markers, Model, Session, decode, parse,
};
use std::{
    collections::VecDeque,
    future::Future,
    ops::ControlFlow,
    pin::pin,
    task::{Context, Poll, Waker},
    time::Duration,
};
fn run<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            return v;
        }
    }
}
struct Timer;
impl Clock for Timer {
    async fn sleep(&self, duration: Duration) {
        assert_eq!(duration, Duration::from_millis(100));
    }
}
struct Link {
    input: VecDeque<Vec<u8>>,
    writes: VecDeque<Vec<u8>>,
    controls: Vec<u8>,
}
impl PacketLink for Link {
    fn max_packet_len(&self) -> usize {
        20
    }
    async fn purge(&mut self) -> Result<()> {
        Ok(())
    }
    async fn send(&mut self, data: &[u8]) -> Result<()> {
        assert_eq!(Some(data.to_vec()), self.writes.pop_front());
        Ok(())
    }
    async fn receive(&mut self, _: Duration) -> Result<Vec<u8>> {
        self.input.pop_front().ok_or(Error::Timeout)
    }
}
impl ControlLink for Link {
    async fn control(&mut self, value: u8) -> Result<()> {
        self.controls.push(value);
        Ok(())
    }
}
fn encode(bytes: &[u8]) -> Vec<u8> {
    let mut line = format!("?{:04X}", bytes.len()).into_bytes();
    for chunk in bytes.chunks(3) {
        let a = chunk[0];
        let b = chunk.get(1).copied().unwrap_or(0);
        let c = chunk.get(2).copied().unwrap_or(0);
        line.extend(
            [
                a >> 2,
                ((a & 3) << 4) | (b >> 4),
                ((b & 15) << 2) | (c >> 6),
                c & 63,
            ]
            .map(|v| v + 32),
        );
    }
    line.push(13);
    line
}
fn record() -> Vec<u8> {
    let mut raw = vec![0; 24];
    raw[..5].copy_from_slice(&[24, 11, 24, 10, 30]);
    raw[6] = 30;
    raw[15] = 10;
    raw[18] = 21;
    raw.extend([0x04, 100, 144, 0, 0x50, 0, 144, 0, 0x04, 200, 144, 0]);
    raw
}
#[test]
fn vector_geometry_and_marker_time() -> Result<()> {
    assert_eq!(decode(b"?0006 1@+& H>\r", 6)?, [1, 24, 11, 24, 10, 30]);
    assert!(decode(b"?0006 1@+& H>\r", 5).is_err());
    assert!(decode(b"?0006 1@+& H\r", 6).is_err());
    let raw = record();
    let dive = parse(&raw, Model::Iq1204, Markers::Skip)?;
    assert_eq!(dive.samples.len(), 2);
    assert_eq!(dive.samples[1].time, Duration::from_secs(30));
    assert_eq!(dive.duration, Some(Duration::from_secs(1800)));
    assert_eq!(
        parse(&raw, Model::Iq1204, Markers::Retain)?.samples.len(),
        3
    );
    assert!(parse(&raw[..raw.len() - 1], Model::Iq1204, Markers::Retain).is_err());
    Ok(())
}
#[test]
fn fragmented_session_and_date_mismatch_cleanup() -> Result<()> {
    run(async {
        let raw = record();
        let index = encode(&[1, 24, 11, 24, 10, 30]);
        let response = encode(&raw);
        let input = index
            .chunks(4)
            .chain(response.chunks(7))
            .map(<[u8]>::to_vec)
            .collect();
        let mut session = Session::connect(
            Link {
                input,
                writes: VecDeque::from([b"i\r\0\0\0".to_vec(), b"l01\r\0\0\0".to_vec()]),
                controls: vec![],
            },
            Timer,
            Model::Iq1204,
            1,
            1024,
        )
        .await?;
        let mut records = vec![];
        session
            .download(None, |r| {
                records.push(r);
                ControlFlow::Continue(())
            })
            .await?;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].data(), raw);
        let link = session.close().await?;
        assert_eq!(link.controls, [1, 2]);
        assert!(link.writes.is_empty());
        let mut wrong = record();
        wrong[2] = 23;
        let mut session = Session::connect(
            Link {
                input: VecDeque::from([index, encode(&wrong)]),
                writes: VecDeque::from([b"i\r\0\0\0".to_vec(), b"l01\r\0\0\0".to_vec()]),
                controls: vec![],
            },
            Timer,
            Model::Iq1204,
            1,
            1024,
        )
        .await?;
        assert!(
            session
                .download(None, |_| ControlFlow::Continue(()))
                .await
                .is_err()
        );
        assert!(
            session
                .download(None, |_| ControlFlow::Continue(()))
                .await
                .is_err()
        );
        assert_eq!(session.close().await?.controls, [1, 2]);
        Ok(())
    })
}

impl divecomputer_core::transport::AuxiliaryPacketLink for Link {
    async fn send_auxiliary(&mut self, packet: &[u8]) -> Result<()> {
        match packet {
            [value] => self.control(*value).await,
            _ => Err(Error::Disconnected),
        }
    }
}
#[test]
fn auxiliary_transport_adapter_preserves_start_end_and_shared_input() -> Result<()> {
    use divecomputer_protocol::tusa_dc_solar_link::AuxiliaryLink;
    let mut link = Link {
        input: VecDeque::from([vec![7], vec![8, 9]]),
        writes: VecDeque::from([vec![3]]),
        controls: Vec::new(),
    };
    {
        let mut adapter = AuxiliaryLink::new(&mut link);
        run(adapter.control(1))?;
        run(adapter.send(&[3]))?;
        assert_eq!(run(adapter.receive(Duration::from_secs(1)))?, [7]);
        assert_eq!(run(adapter.receive(Duration::from_secs(1)))?, [8, 9]);
        run(adapter.control(2))?;
    }
    assert_eq!(link.controls, [1, 2]);
    assert_eq!(link.writes, VecDeque::new());
    Ok(())
}
