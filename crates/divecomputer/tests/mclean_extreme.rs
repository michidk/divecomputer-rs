//! Synthetic `McLean` framed exchanges, not captured traffic.
#![cfg(feature = "mclean-extreme")]
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unused_async_trait_impl
)]
mod common;
use common::{NoDelay, Scripted, run};
use divecomputer::protocol::mclean_extreme::{Session, decode, encode, parse};
use divecomputer::{Error, Result};
use std::{collections::VecDeque, ops::ControlFlow, time::Duration};
fn record() -> Vec<u8> {
    let mut data = vec![0; 98];
    data[1] = 21;
    data[3] = 32;
    data[0x13] = 130;
    data[0x1e..0x20].copy_from_slice(&1000u16.to_le_bytes());
    data[0x23] = 1;
    data[0x2c] = 2;
    data[0x2d..0x31].copy_from_slice(&100u32.to_le_bytes());
    data[0x39..0x3d].copy_from_slice(&110u32.to_le_bytes());
    data[0x43..0x45].copy_from_slice(&2000u16.to_le_bytes());
    data[0x45..0x47].copy_from_slice(&1500u16.to_le_bytes());
    data[0x5c..0x5e].copy_from_slice(&1u16.to_le_bytes());
    data[94..98].copy_from_slice(&[0x2c, 1, 18, 0x84]);
    data
}
#[test]
fn documented_frames_and_parser() -> Result<()> {
    assert_eq!(
        encode(0xad, &[])?,
        vec![0x7e, 0, 0, 0, 0, 0, 0xad, 0x64, 0x47, 0, 0]
    );
    let raw = record();
    let dive = parse(&raw)?;
    assert_eq!(dive.duration, Some(Duration::from_secs(10)));
    assert_eq!(dive.samples.len(), 1);
    assert!((dive.samples[0].depth.ok_or(Error::Disconnected)?.metres() - 30.0).abs() < 1e-9);
    assert!((dive.samples[0].setpoint.ok_or(Error::Disconnected)?.bar() - 1.3).abs() < 1e-9);
    for end in 0..raw.len() {
        assert!(parse(&raw[..end]).is_err());
    }
    let mut corrupt = encode(0xa3, &raw)?;
    corrupt[10] ^= 1;
    assert!(decode(&corrupt, 0xa3).is_err());
    assert!(decode(&encode(0xa3, &[])?, 0xad).is_err());
    Ok(())
}
#[test]
fn multi_frame_download_fingerprint_and_close() -> Result<()> {
    run(async {
        let raw = record();
        let mut config = vec![0; 151];
        config[0x19..0x1b].copy_from_slice(&2u16.to_le_bytes());
        let mut input = encode(0xad, &4u32.to_le_bytes())?;
        input.extend(encode(0x91, b"opaque serial")?);
        input.extend(encode(0xa0, &config)?);
        for _ in 0..2 {
            input.extend(encode(0xa3, &raw[..94])?);
            input.extend(encode(0xa3, &raw[94..96])?);
            input.extend(encode(0xa3, &raw[96..])?);
        }
        let commands = VecDeque::from([
            encode(0xad, &[])?,
            encode(0x91, &[])?,
            encode(0xa0, &[])?,
            encode(0xa3, &1u16.to_le_bytes())?,
            encode(0xa3, &0u16.to_le_bytes())?,
            encode(0xaa, &[])?,
        ]);
        let mut session = Session::connect(Scripted::new(input, commands, 3), NoDelay).await?;
        let mut records = vec![];
        session
            .download(
                None,
                || false,
                |raw| {
                    records.push(raw);
                    ControlFlow::Continue(())
                },
            )
            .await?;
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].data(), raw);
        assert_eq!(session.close().await?.expected.len(), 0);
        Ok(())
    })
}
#[test]
fn invalid_reply_poisons_but_close_still_works() -> Result<()> {
    run(async {
        let input = encode(0xad, &[0; 3])?;
        let commands = VecDeque::from([encode(0xad, &[])?, encode(0xaa, &[])?]);
        let mut session = Session::connect(Scripted::new(input, commands, 3), NoDelay).await?;
        assert!(session.identify().await.is_err());
        assert!(session.identify().await.is_err());
        assert_eq!(session.close().await?.expected.len(), 0);
        Ok(())
    })
}
