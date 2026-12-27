//! Synthetic Citizen records and serial replay, not hardware captures.
#![cfg(feature = "citizen-aqualand")]
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unused_async_trait_impl
)]
mod common;
use common::{NoDelay, run};
use divecomputer::protocol::citizen_aqualand::{Session, parse};
use divecomputer::{
    Error, Result,
    transport::{ByteStream, SerialControl, SerialSettings},
};
use std::{collections::VecDeque, ops::ControlFlow, time::Duration};
struct Link {
    input: VecDeque<u8>,
    writes: Vec<Vec<u8>>,
    dtr: Vec<bool>,
}
impl ByteStream for Link {
    async fn read(&mut self, out: &mut [u8], _: Duration) -> Result<usize> {
        match common::drain(&mut self.input, out, usize::MAX) {
            0 => Err(Error::Timeout),
            count => Ok(count),
        }
    }
    async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.writes.push(bytes.to_vec());
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        Ok(())
    }
}
impl SerialControl for Link {
    async fn configure(&mut self, s: SerialSettings) -> Result<()> {
        assert_eq!(s.baud_rate(), 4800);
        Ok(())
    }
    async fn set_dtr(&mut self, value: bool) -> Result<()> {
        self.dtr.push(value);
        Ok(())
    }
    async fn set_rts(&mut self, _: bool) -> Result<()> {
        Ok(())
    }
    async fn send_break(&mut self, _: Duration) -> Result<()> {
        Ok(())
    }
}
fn record() -> Vec<u8> {
    let mut data = vec![0; 64];
    data[5..13].copy_from_slice(&[0x20, 0x24, 0x07, 0x15, 0, 0x09, 0x30, 0]);
    data[0x12..0x14].copy_from_slice(&[0x18, 0x50]);
    data[0x16..0x18].copy_from_slice(&[0, 0x12]);
    data[32..39].copy_from_slice(&[0x12, 0x31, 0x50, 0xef, 0x22, 0x00, 0xff]);
    data[63] = 0xff;
    data
}
#[test]
fn bcd_tables_units_and_truncation() -> Result<()> {
    let raw = record();
    let dive = parse(&raw)?;
    assert_eq!(
        dive.start,
        Some(jiff::civil::date(2024, 7, 15).at(9, 30, 0, 0))
    );
    assert_eq!(dive.duration, Some(Duration::from_secs(720)));
    assert_eq!(dive.samples.len(), 2);
    assert!((dive.samples[0].depth.ok_or(Error::Disconnected)?.metres() - 12.3).abs() < 1e-9);
    assert!(
        (dive.samples[0]
            .temperature
            .ok_or(Error::Disconnected)?
            .celsius()
            - 22.0)
            .abs()
            < 1e-9
    );
    for length in 0..raw.len() {
        assert!(parse(&raw[..length]).is_err());
    }
    let mut bad = raw.clone();
    bad[7] = 0xfa;
    assert!(parse(&bad).is_err());
    Ok(())
}
#[test]
fn serial_download_fingerprint_and_cleanup() -> Result<()> {
    run(async {
        let raw = record();
        let link = Link {
            input: raw.clone().into(),
            writes: vec![],
            dtr: vec![],
        };
        let mut session = Session::open(link, NoDelay, 2).await?;
        let mut dives = vec![];
        session
            .download(
                None,
                || false,
                |raw| {
                    dives.push(raw);
                    ControlFlow::Break(())
                },
            )
            .await?;
        assert_eq!(dives.len(), 1);
        assert_eq!(dives[0].data(), raw);
        let link = session.close().await?;
        assert_eq!(
            link.writes,
            vec![vec![0x7f], vec![0xff], vec![0xff], vec![0xff]]
        );
        assert_eq!(link.dtr, vec![true, false, false]);
        let link = Link {
            input: raw.clone().into(),
            writes: vec![],
            dtr: vec![],
        };
        let mut session = Session::open(link, NoDelay, 2).await?;
        let mut calls = 0;
        session
            .download(
                Some(&raw[5..13]),
                || false,
                |_| {
                    calls += 1;
                    ControlFlow::Continue(())
                },
            )
            .await?;
        assert_eq!(calls, 0);
        Ok(())
    })
}
#[test]
fn failed_transfer_disables_dtr_and_reuse() -> Result<()> {
    run(async {
        let link = Link {
            input: vec![0; 32].into(),
            writes: vec![],
            dtr: vec![],
        };
        let mut session = Session::open(link, NoDelay, 1).await?;
        assert!(
            session
                .download(None, || false, |_| ControlFlow::Continue(()))
                .await
                .is_err()
        );
        assert!(
            session
                .download(None, || false, |_| ControlFlow::Continue(()))
                .await
                .is_err()
        );
        assert_eq!(session.close().await?.dtr, vec![true, false, false]);
        Ok(())
    })
}
