//! Synthetic Aladin memory and serial transfers, not hardware captures.
#![cfg(feature = "uwatec-aladin-memomouse")]
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unused_async_trait_impl
)]
use divecomputer_core::{
    Error, Result,
    checksum::{Sum16, Xor8},
    transport::{ByteStream, Clock, SerialControl, SerialSettings},
};
use divecomputer_protocol::uwatec_aladin_memomouse::{
    ClockCorrelation, Session, decode_image, extract_image, extract_memomouse, parse,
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
        if let Poll::Ready(value) = f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            return value;
        }
    }
}
fn image() -> Vec<u8> {
    let mut bytes = vec![0; 2044];
    bytes[0x7f2..0x7f4].copy_from_slice(&1u16.to_be_bytes());
    bytes[0x7f4] = 1;
    bytes[0x7bc] = 0xf4;
    bytes[0x7ed..0x7f0].copy_from_slice(&[1, 2, 3]);
    bytes[0x7f8..0x7fc].copy_from_slice(&101u32.to_be_bytes());
    bytes[0x601] = 0x12;
    bytes[0x602..0x604].copy_from_slice(&(64u16 << 6).to_be_bytes());
    bytes[0x607..0x60b].copy_from_slice(&100u32.to_be_bytes());
    bytes[0x60b] = 0xf8;
    bytes[0] = 0xff;
    bytes[24] = 6;
    bytes[25..27].copy_from_slice(&((64u16 << 6) | 4).to_be_bytes());
    bytes[0x7f6] = 26;
    bytes
}
fn transfer() -> Vec<u8> {
    let mut bytes = vec![0xaa, 0xaa, 0xaa, 0];
    bytes.extend(image());
    bytes.extend(Sum16::of(&bytes).value().to_le_bytes());
    bytes
}
struct Timer;
impl Clock for Timer {
    async fn sleep(&self, _: Duration) {}
}
struct Port {
    bytes: VecDeque<u8>,
    writes: Vec<Vec<u8>>,
    dtr: Vec<bool>,
    baud: u32,
}
impl ByteStream for Port {
    async fn read(&mut self, output: &mut [u8], _: Duration) -> Result<usize> {
        let count = output.len().min(self.bytes.len()).min(17);
        if count == 0 {
            return Err(Error::Timeout);
        }
        for value in &mut output[..count] {
            *value = self.bytes.pop_front().ok_or(Error::Disconnected)?;
        }
        Ok(count)
    }
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        self.writes.push(data.to_vec());
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        Ok(())
    }
}
impl SerialControl for Port {
    async fn configure(&mut self, settings: SerialSettings) -> Result<()> {
        self.baud = settings.baud_rate();
        Ok(())
    }
    async fn set_dtr(&mut self, value: bool) -> Result<()> {
        self.dtr.push(value);
        Ok(())
    }
    async fn set_rts(&mut self, value: bool) -> Result<()> {
        assert!(!value);
        Ok(())
    }
    async fn send_break(&mut self, _: Duration) -> Result<()> {
        Err(Error::Unsupported("break"))
    }
}
fn port(bytes: Vec<u8>) -> Port {
    Port {
        bytes: bytes.into(),
        writes: vec![],
        dtr: vec![],
        baud: 0,
    }
}
fn outer(body: &[u8]) -> Vec<u8> {
    let mut inner = u16::try_from(body.len())
        .unwrap_or(0)
        .to_le_bytes()
        .to_vec();
    inner.extend(body);
    inner.push(Xor8::of(&inner).value());
    let mut wire = vec![];
    for chunk in inner.chunks(126) {
        let mut packet = vec![u8::try_from(chunk.len()).unwrap_or(0)];
        packet.extend(chunk);
        packet.push(Xor8::of(&packet).value());
        wire.extend(packet.into_iter().map(u8::reverse_bits));
    }
    wire
}
#[test]
fn image_parser_and_half_second_clock() -> Result<()> {
    let data = transfer();
    let memory = decode_image(&data)?;
    let records = extract_image(memory, None)?;
    assert_eq!(records.len(), 1);
    let local =
        jiff::civil::DateTime::new(2024, 1, 2, 12, 0, 0, 0).map_err(|_| Error::Disconnected)?;
    let dive = parse(records[0].data(), ClockCorrelation::new(local, 101))?;
    assert_eq!(
        dive.start,
        Some(
            local
                .checked_sub(jiff::Span::new().milliseconds(500))
                .map_err(|_| Error::Disconnected)?
        )
    );
    assert_eq!(dive.utc_offset, None);
    assert_eq!(dive.samples.len(), 1);
    assert!((dive.gas_mixes[0].oxygen.percent() - 32.0).abs() < 1e-9);
    assert_eq!(extract_image(memory, Some(100))?.len(), 0);
    let mut broken = data;
    broken[5] ^= 1;
    assert!(decode_image(&broken).is_err());
    Ok(())
}
#[test]
fn direct_serial_and_error_cleanup() -> Result<()> {
    run(async {
        let wire = transfer().into_iter().map(u8::reverse_bits).collect();
        let mut session = Session::aladin(port(wire)).await?;
        let mut records = vec![];
        assert_eq!(
            session
                .download_aladin(8, None, |raw| {
                    records.push(raw);
                    ControlFlow::Continue(())
                })
                .await?,
            101
        );
        let serial = session.close().await?;
        assert_eq!(serial.baud, 19_200);
        assert_eq!(serial.dtr, [true, false, false]);
        assert_eq!(records.len(), 1);
        let mut session = Session::aladin(port(vec![])).await?;
        assert!(
            session
                .download_aladin(2, None, |_| ControlFlow::Continue(()))
                .await
                .is_err()
        );
        assert_eq!(session.close().await?.dtr, [true, false, false]);
        Ok(())
    })
}
#[test]
fn memomouse_double_series_and_session() -> Result<()> {
    run(async {
        let records = extract_image(&image(), None)?;
        let raw = records[0].data();
        let mut body = vec![0];
        body.extend(101u32.to_le_bytes());
        body.extend(raw);
        body.extend(raw);
        assert_eq!(extract_memomouse(&body, 1)?.len(), 1);
        assert!(extract_memomouse(&body[..body.len() - raw.len() - 1], 1).is_err());
        let mut wire = outer(b"mouse");
        wire.push(0x60);
        wire.extend(outer(&body));
        let mut session = Session::memomouse(port(wire), &Timer, 4, 4096).await?;
        let mut downloaded = vec![];
        assert_eq!(
            session
                .download_memomouse(0, 4, 4096, 10, |raw| {
                    downloaded.push(raw);
                    ControlFlow::Continue(())
                })
                .await?,
            101
        );
        assert_eq!(downloaded.len(), 1);
        let serial = session.close().await?;
        assert_eq!(serial.baud, 9600);
        assert!(
            serial
                .writes
                .contains(&vec![0xe0, 0xa0, 0, 0xaa, 0, 0, 0, 0, 0xea])
        );
        assert_eq!(serial.dtr, [false, true, false, false]);
        Ok(())
    })
}
