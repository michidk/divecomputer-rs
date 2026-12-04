//! Synthetic object exchange and profile vectors, not hardware captures.
#![cfg(feature = "mares-genius")]
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::float_cmp
)]
// Synthetic transports complete immediately while exercising async trait callers.
#![allow(clippy::unused_async_trait_impl)]
use core::{
    future::Future,
    ops::ControlFlow,
    pin::pin,
    task::{Context, Poll, Waker},
    time::Duration,
};
use divecomputer_core::{
    Error, Result,
    checksum::CRC_16_XMODEM,
    transport::{Clock, PacketLink},
};
use divecomputer_protocol::mares_genius::{
    ObjectTransport, Session, VariableLink, parse, parse_record,
};
use std::collections::VecDeque;
fn run<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
    }
}
struct Replay {
    commands: VecDeque<(u8, Vec<u8>, Vec<u8>)>,
}
impl ObjectTransport for Replay {
    fn segment_size(&self) -> usize {
        241
    }
    async fn exchange(&mut self, command: u8, payload: &[u8], _: usize) -> Result<Vec<u8>> {
        let (c, p, r) = self.commands.pop_front().ok_or(Error::Disconnected)?;
        assert_eq!(command, c);
        assert_eq!(payload, p);
        Ok(r)
    }
}
fn upload(index: u16, sub: u8, data: &[u8]) -> Vec<(u8, Vec<u8>, Vec<u8>)> {
    let [lo, hi] = index.to_le_bytes();
    let mut request = vec![0x40, lo, hi, sub];
    request.resize(16, 0);
    let mut response = vec![0x41, lo, hi, sub];
    response.extend_from_slice(&u32::try_from(data.len()).unwrap_or_default().to_le_bytes());
    response.resize(16, 0);
    let mut exchanges = vec![(0xbf, request, response)];
    for (i, chunk) in data.chunks(241).enumerate() {
        let toggle = u8::from(i % 2 != 0);
        let mut reply = vec![toggle << 4 | u8::from((i + 1) * 241 >= data.len())];
        reply.extend_from_slice(chunk);
        exchanges.push((if toggle == 0 { 0xac } else { 0xfe }, Vec::new(), reply));
    }
    exchanges
}
fn header() -> Vec<u8> {
    let mut h = vec![0; 184];
    h[..2].copy_from_slice(&1u16.to_le_bytes());
    h[8..12].copy_from_slice(&0x7e77_7bce_u32.to_le_bytes());
    h[34..36].copy_from_slice(&250u16.to_le_bytes());
    h[32..34].copy_from_slice(&1u16.to_le_bytes());
    let mix = 0x15u32 | (0x4f << 7) | (1 << 21);
    h[84..88].copy_from_slice(&mix.to_le_bytes());
    h
}
fn record(tag: &[u8], length: usize) -> Vec<u8> {
    let mut r = vec![0; length];
    r[..4].copy_from_slice(tag);
    r[length - 4..].copy_from_slice(tag);
    r
}
fn finish(record: &mut [u8]) {
    let n = record.len();
    let crc = CRC_16_XMODEM.checksum(&record[4..n - 6]);
    record[n - 6..n - 4].copy_from_slice(&crc.to_le_bytes());
}
fn profile() -> Vec<u8> {
    let mut p = vec![0; 4];
    let mut r = record(b"DPRS", 34);
    r[4..6].copy_from_slice(&250u16.to_le_bytes());
    r[8..10].copy_from_slice(&180u16.to_le_bytes());
    r[14..16].copy_from_slice(&12u16.to_le_bytes());
    finish(&mut r);
    p.extend_from_slice(&r);
    p
}
#[test]
fn synthetic_profile_and_crc() -> Result<()> {
    let h = header();
    let p = profile();
    let dive = parse(&h, Some(&p))?;
    assert_eq!(dive.samples.len(), 1);
    assert_eq!(
        dive.samples[0]
            .depth
            .map(divecomputer_core::units::Depth::metres),
        Some(25.0)
    );
    assert_eq!(dive.start.map(jiff::civil::DateTime::year), Some(2023));
    assert_eq!(dive.duration, None);
    let raw = [h.as_slice(), p.as_slice()].concat();
    assert_eq!(parse_record(&raw)?, dive);
    let mut bad = p;
    bad[10] ^= 1;
    assert!(parse(&h, Some(&bad)).is_err());
    Ok(())
}
#[test]
fn abort_and_fingerprint_download() -> Result<()> {
    let h = header();
    let mut commands = upload(0x2008, 1, &1u16.to_le_bytes());
    commands.extend(upload(0x3000, 2, &h));
    let mut request = vec![0x40, 0, 0x30, 3];
    request.resize(16, 0);
    let mut abort = vec![0x80, 0, 0x30, 3, 0x20, 0, 0, 8];
    abort.resize(16, 0);
    commands.push((0xbf, request, abort));
    let mut session = Session::new(Replay {
        commands: commands.into(),
    });
    let mut records = Vec::new();
    run(session.download(
        None,
        || false,
        |r| {
            records.push(r);
            ControlFlow::Continue(())
        },
    ))?;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].data(), h);
    assert_eq!(records[0].fingerprint(), &h[8..12]);
    assert!(session.close().commands.is_empty());
    let mut commands = upload(0x2008, 1, &1u16.to_le_bytes());
    commands.extend(upload(0x3000, 2, &h));
    let mut session = Session::new(Replay {
        commands: commands.into(),
    });
    let mut emitted = false;
    run(session.download(
        Some(&h[8..12]),
        || false,
        |_| {
            emitted = true;
            ControlFlow::Break(())
        },
    ))?;
    assert!(!emitted);
    assert!(session.close().commands.is_empty());
    Ok(())
}
#[test]
fn toggles_abort_on_segment_and_cancel() -> Result<()> {
    let data = vec![7; 500];
    let mut exchanges = upload(0x3000, 3, &data);
    let mut session = Session::new(Replay {
        commands: exchanges.clone().into(),
    });
    assert_eq!(run(session.object(0x3000, 3, None))?, Some(data));
    assert!(session.close().commands.is_empty());
    exchanges[2].2[0] = 0;
    let mut session = Session::new(Replay {
        commands: exchanges.into(),
    });
    assert!(run(session.object(0x3000, 3, None)).is_err());
    assert!(run(session.object(0x3000, 3, None)).is_err());
    let mut commands = upload(0x3000, 3, &[1]);
    commands[1].2 = vec![0x80, 0, 0x30, 3, 0x20, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0];
    let mut session = Session::new(Replay {
        commands: commands.into(),
    });
    assert_eq!(run(session.object(0x3000, 3, None))?, None);
    let mut session = Session::new(Replay {
        commands: upload(0x2008, 1, &1u16.to_le_bytes()).into(),
    });
    run(session.download(None, || true, |_| ControlFlow::Continue(())))?;
    assert!(run(session.object(0x3000, 2, None)).is_err());
    Ok(())
}
struct Timer;
impl Clock for Timer {
    async fn sleep(&self, _: Duration) {}
}
struct Packets {
    writes: VecDeque<Vec<u8>>,
    replies: VecDeque<Vec<u8>>,
}
impl PacketLink for Packets {
    fn max_packet_len(&self) -> usize {
        20
    }
    async fn send(&mut self, p: &[u8]) -> Result<()> {
        assert_eq!(Some(p.to_vec()), self.writes.pop_front());
        Ok(())
    }
    async fn receive(&mut self, _: Duration) -> Result<Vec<u8>> {
        self.replies.pop_front().ok_or(Error::Timeout)
    }
    async fn purge(&mut self) -> Result<()> {
        Ok(())
    }
}
#[test]
fn variable_ble_packet_order() -> Result<()> {
    let mut init = vec![0x42, 0, 0x20, 2, 0x1c, 0, 0, 0];
    init.resize(16, 0);
    init.push(0xea);
    let mut request = vec![0x40, 0, 0x20, 2];
    request.resize(16, 0);
    let packets = Packets {
        writes: vec![vec![0xbf, 0x1a], request].into(),
        replies: vec![vec![0xaa], init].into(),
    };
    let mut session = Session::new(VariableLink::new(packets, Timer));
    assert_eq!(
        run(session.object(0x2000, 2, Some(4)))?,
        Some(vec![0x1c, 0, 0, 0])
    );
    let (packets, _) = session.close().close();
    assert!(packets.writes.is_empty());
    assert!(packets.replies.is_empty());
    Ok(())
}
#[test]
fn malformed_profile_boundaries() {
    let h = header();
    let p = profile();
    for n in 0..h.len() {
        assert!(parse(&h[..n], None).is_err());
    }
    for n in 0..p.len() {
        assert!(parse(&h, Some(&p[..n])).is_err());
    }
    let mut bad = p.clone();
    bad[4] = b'Z';
    assert!(parse(&h, Some(&bad)).is_err());
    let mut bad = p;
    let n = bad.len();
    bad[n - 1] = b'Z';
    assert!(parse(&h, Some(&bad)).is_err());
}

#[test]
fn exact_version_names_select_only_documented_ble_carriages() -> Result<()> {
    use divecomputer_protocol::mares_genius::{BleMode, Product};
    let mut version = [0; 140];
    for (name, code, mode) in [
        ("Genius", 0x1c, BleMode::Fixed),
        ("Puck Air 2", 0x2d, BleMode::Variable),
        ("Sirius", 0x2f, BleMode::Variable),
        ("Quad Ci", 0x31, BleMode::Variable),
        ("Quad2", 0x32, BleMode::Variable),
        ("Sirius L", 0x33, BleMode::Variable),
        ("Puck4", 0x35, BleMode::Variable),
        ("Puck Lite", 0x35, BleMode::Variable),
        ("Puck", 0x35, BleMode::Variable),
        ("Puck Pro U", 0x35, BleMode::Variable),
    ] {
        version.fill(0);
        version[0x46..0x46 + name.len()].copy_from_slice(name.as_bytes());
        let product = Product::from_version(&version)?;
        assert_eq!(product.name(), name);
        assert_eq!(product.code(), code);
        assert_eq!(product.ble_mode(), mode);
    }
    for name in ["Horizon", "Quad", "Smart", "genius", "Unknown"] {
        version.fill(0);
        version[0x46..0x46 + name.len()].copy_from_slice(name.as_bytes());
        assert!(Product::from_version(&version).is_err());
    }
    version.fill(0);
    version[0x46..0x4c].copy_from_slice(b"Genius");
    version[0x50] = b'X';
    assert!(Product::from_version(&version).is_err());
    assert!(Product::from_version(&version[..139]).is_err());
    Ok(())
}

#[test]
fn object_identity_cross_checks_version_and_preserves_six_digit_serial() -> Result<()> {
    use divecomputer_protocol::mares_genius::Product;
    let mut version = [0; 140];
    version[0x46..0x4c].copy_from_slice(b"Sirius");
    let product = Product::from_version(&version)?;
    let mut serial = vec![0; 16];
    serial[10..].copy_from_slice(b"001234");
    let mut script = upload(0x2000, 2, &0x2fu32.to_le_bytes());
    script.extend(upload(0x2000, 4, &serial));
    let mut session = Session::new(Replay {
        commands: script.into(),
    });
    let identity = run(session.identify(product))?;
    assert_eq!(identity.serial, "001234");
    assert_eq!(identity.product, product);
    assert!(session.close().commands.is_empty());
    let mut mismatch = Session::new(Replay {
        commands: upload(0x2000, 2, &0x31u32.to_le_bytes()).into(),
    });
    assert!(run(mismatch.identify(product)).is_err());
    for bytes in [&b"bad123"[..], &b"12345"[..]] {
        let mut serial = vec![0; 10];
        serial.extend_from_slice(bytes);
        let mut script = upload(0x2000, 2, &0x2fu32.to_le_bytes());
        script.extend(upload(0x2000, 4, &serial));
        let mut bad = Session::new(Replay {
            commands: script.into(),
        });
        assert!(run(bad.identify(product)).is_err());
    }
    Ok(())
}
