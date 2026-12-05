//! Synthetic Oceans text/XMODEM fixtures, not device captures.
#![cfg(feature = "oceans-s1")]
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unused_async_trait_impl
)]
use divecomputer_core::{Error, Result, checksum::CRC_16_XMODEM, transport::PacketLink};
use divecomputer_protocol::oceans_s1::{Session, extract, parse};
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
struct Link {
    input: VecDeque<Vec<u8>>,
    writes: VecDeque<Vec<u8>>,
}
impl PacketLink for Link {
    fn max_packet_len(&self) -> usize {
        244
    }
    async fn receive(&mut self, _: Duration) -> Result<Vec<u8>> {
        self.input.pop_front().ok_or(Error::Timeout)
    }
    async fn send(&mut self, bytes: &[u8]) -> Result<()> {
        assert_eq!(Some(bytes.to_vec()), self.writes.pop_front());
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        Ok(())
    }
}
const PROFILE: &str = "divelog v1,10s/sample\ndive 12,0,32,1700000000\n120,24,1\ncontinue 350,20\n350,-2,0\nenddive 1840,60\nendlog\n";
fn transfer(text: &[u8]) -> Vec<Vec<u8>> {
    let mut data = text.to_vec();
    data.resize(512, b'\n');
    let mut block = vec![1, 1, 0xfe];
    block.extend(&data);
    block.extend(CRC_16_XMODEM.checksum(&data).to_be_bytes());
    let mut packets = block.chunks(100).map(<[u8]>::to_vec).collect::<Vec<_>>();
    packets.push(vec![4]);
    packets
}
#[test]
fn text_continuations_events_and_expansion_bounds() -> Result<()> {
    let records = extract(PROFILE.as_bytes())?;
    assert_eq!(records.len(), 1);
    let dive = parse(records[0].data(), 10)?;
    assert_eq!(dive.number, Some(12));
    assert_eq!(dive.samples.len(), 5);
    assert_eq!(dive.events.len(), 1);
    assert_eq!(dive.samples[2].time, Duration::from_secs(30));
    assert!((dive.samples[3].depth.ok_or(Error::Disconnected)?.metres() - 3.5).abs() < 1e-9);
    assert!(parse(records[0].data(), 4).is_err());
    assert!(extract(b"dive 1,0,21,1\n").is_err());
    assert!(parse(b"dive 1,0,101,1\nenddive 0,0\n", 1).is_err());
    Ok(())
}
#[test]
fn fragmented_blocks_download_and_timestamp_stop() -> Result<()> {
    run(async {
        let list = b"divelog v1,10s/sample\ndive 12,0,32,1700000000\nenddive 1840,60\nendlog\n";
        let mut input = vec![
            b"version>ok 1.6 2a4f\r\n".to_vec(),
            b"dllist>xmr\r\n".to_vec(),
        ];
        input.extend(transfer(list));
        input.push(b"dlget>xmr\r\n".to_vec());
        input.extend(transfer(PROFILE.as_bytes()));
        let writes = VecDeque::from([
            b"version\n".to_vec(),
            b"dllist\n".to_vec(),
            vec![0x43],
            vec![6],
            vec![6],
            b"dlget 12 13\n".to_vec(),
            vec![0x43],
            vec![6],
            vec![6],
        ]);
        let mut session = Session::connect(
            Link {
                input: input.into(),
                writes,
            },
            2048,
        )
        .await?;
        assert_eq!(session.version().await?, "1.6 2a4f");
        let mut records = vec![];
        session
            .download(None, |raw| {
                records.push(raw);
                ControlFlow::Continue(())
            })
            .await?;
        assert_eq!(records.len(), 1);
        assert_eq!(session.close().writes.len(), 0);
        let mut input = vec![b"dllist>xmr\n".to_vec()];
        input.extend(transfer(list));
        let writes = VecDeque::from([b"dllist\n".to_vec(), vec![0x43], vec![6], vec![6]]);
        let mut session = Session::connect(
            Link {
                input: input.into(),
                writes,
            },
            2048,
        )
        .await?;
        let mut count = 0;
        session
            .download(Some(&1_700_000_000u64.to_be_bytes()), |_| {
                count += 1;
                ControlFlow::Break(())
            })
            .await?;
        assert_eq!(count, 0);
        assert_eq!(session.close().writes.len(), 0);
        Ok(())
    })
}
#[test]
fn corrupt_crc_fails_without_ack_and_prevents_reuse() -> Result<()> {
    run(async {
        let mut packets = transfer(PROFILE.as_bytes());
        packets[1][0] ^= 1;
        let mut input = vec![b"dllist>xmr\n".to_vec()];
        input.extend(packets);
        let writes = VecDeque::from([b"dllist\n".to_vec(), vec![0x43]]);
        let mut session = Session::connect(
            Link {
                input: input.into(),
                writes,
            },
            2048,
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
        assert_eq!(session.close().writes.len(), 0);
        Ok(())
    })
}
