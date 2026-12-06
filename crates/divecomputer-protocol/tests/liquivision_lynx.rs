//! Synthetic serial/memory fixtures generated from the factual family document.
#![cfg(feature = "liquivision-lynx")]
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::float_cmp
)]
// In-memory transport operations intentionally complete on their first poll.
#![allow(clippy::unused_async_trait_impl)]
use core::{
    future::Future,
    ops::ControlFlow,
    pin::pin,
    task::{Context as TaskContext, Poll, Waker},
    time::Duration,
};
use divecomputer_core::{
    Error, Result,
    checksum::{CRC_16_IBM_3740, CRC_32_BZIP2},
    transport::{ByteStream, Clock},
};
use divecomputer_protocol::liquivision_lynx::{
    Context, Model, SampleLayout, Session, XenCrc, decode_reply, extract, parse, segment_command,
    validate_header,
};
use std::collections::VecDeque;
fn run<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = TaskContext::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
    }
}
struct Timer;
impl Clock for Timer {
    async fn sleep(&self, _: Duration) {}
}
fn context() -> Result<Context> {
    Context::new(
        Model::Lynx,
        0x6748_8404,
        SampleLayout::Compact,
        XenCrc::ExcludeTwo,
    )
}
fn checksum(header: &mut [u8], key: u32, excluded: usize) {
    let mut digest = CRC_32_BZIP2.digest();
    digest.update(&key.to_le_bytes());
    digest.update(&header[4..header.len() - excluded]);
    header[..4].copy_from_slice(&digest.finalize().to_le_bytes());
}
fn header() -> Vec<u8> {
    let mut h = vec![0; 96];
    h[4..8].copy_from_slice(&30u32.to_le_bytes());
    h[8..12].copy_from_slice(&1u32.to_le_bytes());
    h[12..16].copy_from_slice(&2u32.to_le_bytes());
    h[16..20].copy_from_slice(&0x19000u32.to_le_bytes());
    h[26..28].copy_from_slice(&1000u16.to_le_bytes());
    h[28..30].copy_from_slice(&2500u16.to_le_bytes());
    h[52..54].copy_from_slice(&4u16.to_le_bytes());
    h[56..58].copy_from_slice(&3u16.to_le_bytes());
    h[58..60].copy_from_slice(&2024u16.to_le_bytes());
    checksum(&mut h, 0x6748_8404, 2);
    h
}
fn profile() -> Vec<u8> {
    let mut p = vec![7, 128, 0, 0, 0, 0, 32, 0, 15, 128, 0, 0, 0, 0, 1, 0];
    p.extend_from_slice(&20000u16.to_le_bytes());
    p.extend_from_slice(&[0, 0]);
    p.extend_from_slice(&2500u16.to_le_bytes());
    p.extend_from_slice(&180i16.to_le_bytes());
    p
}
fn image() -> Vec<u8> {
    let mut image = vec![255; 0x0020_0000];
    image[0x46..0x4a].copy_from_slice(&[0, 0, 1, 0]);
    image[0x4a..0x4e].copy_from_slice(&0x19000u32.to_le_bytes());
    image[0x4e..0x52].copy_from_slice(&(0x19000u32 + 24).to_le_bytes());
    image[0x1000..0x1060].copy_from_slice(&header());
    image[0x0001_9000..0x0001_9018].copy_from_slice(&profile());
    image
}
fn frame(payload: &[u8]) -> Vec<u8> {
    let mut f = vec![0xc5];
    f.extend_from_slice(payload);
    f.extend_from_slice(&CRC_16_IBM_3740.checksum(payload).to_be_bytes());
    f
}
struct Memory {
    image: Vec<u8>,
    pending: VecDeque<u8>,
    wake: usize,
    reads: usize,
    finished: bool,
}
impl ByteStream for Memory {
    async fn read(&mut self, buffer: &mut [u8], _: Duration) -> Result<usize> {
        let count = buffer.len().min(self.pending.len()).min(23);
        for output in buffer.iter_mut().take(count) {
            *output = self.pending.pop_front().ok_or(Error::Disconnected)?;
        }
        Ok(count)
    }
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        if data.iter().all(|b| *b == 0xaa) {
            self.wake += data.len();
            return Ok(());
        }
        assert_eq!(&data[..2], &[0, 0xb1]);
        assert_eq!(&data[14..], &[0x0b, 0x0e]);
        let text = &data[2..14];
        let payload = if text == b"INFOINFOINFO" {
            vec![2, 0, 4, 0x84, 0x48, 0x67]
        } else if text == b"MOREINFOMORE" {
            vec![0; 12]
        } else if text == b"FINISHFINISH" {
            self.finished = true;
            return Ok(());
        } else {
            assert_eq!(&text[..4], b"PAGE");
            let page = std::str::from_utf8(&text[4..7])
                .map_err(|_| Error::Disconnected)?
                .parse::<usize>()
                .map_err(|_| Error::Disconnected)?;
            assert_eq!(&text[4..7], &text[7..10]);
            assert_eq!(text[10], text[11]);
            let segment = usize::from(text[10] - b'0');
            let address = page * 4096 + segment * 1024;
            self.reads += 1;
            self.image[address..address + 1024].to_vec()
        };
        self.pending.extend(frame(&payload));
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        self.pending.clear();
        Ok(())
    }
}
#[test]
fn command_and_crc_vectors() -> Result<()> {
    assert_eq!(
        segment_command(25 * 4096 + 2 * 1024)?,
        [&[0, 0xb1], b"PAGE02502522".as_slice(), &[0x0b, 0x0e]].concat()
    );
    let response = [0xc5, 2, 0, 4, 0x84, 0x48, 0x67, 0x30, 0x1f];
    assert_eq!(decode_reply(&response, 6)?, &response[1..7]);
    let mut bad = response;
    bad[2] ^= 1;
    assert!(decode_reply(&bad, 6).is_err());
    assert!(segment_command(1).is_err());
    Ok(())
}
#[test]
fn full_serial_replay_and_incremental() -> Result<()> {
    let mut session = Session::new(
        Memory {
            image: image(),
            pending: VecDeque::new(),
            wake: 0,
            reads: 0,
            finished: false,
        },
        Timer,
        context()?,
        false,
    );
    assert_eq!(run(session.identify())?.len(), 12);
    let mut records = Vec::new();
    run(session.download(
        None,
        || false,
        |r| {
            records.push(r);
            ControlFlow::Continue(())
        },
    ))?;
    run(session.finish())?;
    let (memory, _) = session.into_inner();
    assert_eq!(memory.wake, 6000);
    assert_eq!(memory.reads, 2048);
    assert!(memory.finished);
    assert_eq!(records.len(), 1);
    let dive = parse(records[0].data(), &context()?)?;
    assert_eq!(dive.samples.len(), 1);
    assert_eq!(dive.gas_mixes[0].oxygen.percent(), 32.0);
    assert_eq!(dive.samples[0].pressures[0].pressure.bar(), 200.0);
    assert_eq!(
        extract(&image(), &context()?, Some(records[0].fingerprint()))?,
        []
    );
    Ok(())
}
#[test]
fn malformed_headers_profiles_and_options() -> Result<()> {
    let h = header();
    let p = profile();
    let data = [h.as_slice(), p.as_slice()].concat();
    for length in 0..data.len() {
        assert!(parse(&data[..length], &context()?).is_err());
    }
    let mut bad = h.clone();
    bad[4] ^= 1;
    assert!(validate_header(&bad, &context()?).is_err());
    assert!(
        Context::new(
            Model::Xen,
            0x8332_1485,
            SampleLayout::Compact,
            XenCrc::ExcludeTwo
        )
        .is_err()
    );
    assert!(
        Context::new(
            Model::Xeo,
            0x1748_8402,
            SampleLayout::Compact,
            XenCrc::ExcludeTwo
        )
        .is_err()
    );
    for layout in [SampleLayout::Extended16, SampleLayout::Extended18] {
        assert!(Context::new(Model::Xeo, 0x1748_8402, layout, XenCrc::ExcludeTwo).is_ok());
    }
    Ok(())
}

#[test]
fn detects_firmware_before_constructing_download_context() -> Result<()> {
    use divecomputer_protocol::liquivision_lynx::{ExtendedSamples, Probe};
    let probe = Probe::new(
        Memory {
            image: image(),
            pending: VecDeque::new(),
            wake: 0,
            reads: 0,
            finished: false,
        },
        Timer,
        false,
    );
    let (mut session, identity) =
        run(probe.identify(ExtendedSamples::Eighteen, XenCrc::ExcludeTwo))?;
    assert_eq!(identity.model, Model::Lynx);
    assert_eq!(identity.key, 0x6748_8404);
    assert_eq!(identity.serial, 0);
    let mut records = Vec::new();
    run(session.download(
        None,
        || false,
        |raw| {
            records.push(raw);
            ControlFlow::Continue(())
        },
    ))?;
    assert_eq!(records.len(), 1);
    let context = Context::with_extended_policy(
        identity.model,
        identity.key,
        ExtendedSamples::Eighteen,
        XenCrc::ExcludeTwo,
    )?;
    assert_eq!(context.samples, SampleLayout::Compact);
    assert!(parse(records[0].data(), &context).is_ok());
    run(session.finish())?;
    assert!(session.into_inner().0.finished);
    for (model, key) in [(Model::Xeo, 0x1748_8402), (Model::Kaon, 0x4748_8402)] {
        let a = Context::with_extended_policy(
            model,
            key,
            ExtendedSamples::Sixteen,
            XenCrc::ExcludeTwo,
        )?;
        let b = Context::with_extended_policy(
            model,
            key,
            ExtendedSamples::Eighteen,
            XenCrc::ExcludeTwo,
        )?;
        assert_eq!(a.samples, SampleLayout::Extended16);
        assert_eq!(b.samples, SampleLayout::Extended18);
        assert_eq!(Model::from_code(model.code())?, model);
    }
    assert!(
        Context::with_extended_policy(Model::Lynx, 0, ExtendedSamples::Sixteen, XenCrc::ExcludeTwo)
            .is_err()
    );
    assert!(Model::from_code(4).is_err());
    Ok(())
}

#[test]
fn recorded_stop_depth_persists_until_cleared_without_inventing_duration() -> Result<()> {
    use divecomputer_core::{
        dive::{Deco, EventKind},
        units::Depth,
    };
    let mut h = header();
    h[8..12].copy_from_slice(&6u32.to_le_bytes());
    h[12..16].copy_from_slice(&3u32.to_le_bytes());
    checksum(&mut h, 0x6748_8404, 2);
    let mut raw = h;
    let sample = [0xc4, 0x09, 180, 0];
    raw.extend(sample);
    raw.extend([5, 0x80, 0, 0, 0, 0]);
    raw.extend(615u16.to_le_bytes());
    raw.extend(sample);
    raw.extend(sample);
    raw.extend([5, 0x80, 0, 0, 0, 0]);
    raw.extend(300u16.to_le_bytes());
    raw.extend(sample);
    raw.extend([5, 0x80, 0, 0, 0, 0]);
    raw.extend(0u16.to_le_bytes());
    raw.extend(sample);
    raw.extend(sample);
    let dive = parse(&raw, &context()?)?;
    assert_eq!(dive.samples.len(), 6);
    assert_eq!(dive.samples[0].deco, None);
    assert_eq!(
        dive.samples[1].deco,
        Some(Deco::Stop {
            depth: Depth::from_metres(6.15),
            time: None
        })
    );
    assert_eq!(dive.samples[2].deco, dive.samples[1].deco);
    assert_eq!(
        dive.samples[3].deco,
        Some(Deco::Stop {
            depth: Depth::from_metres(3.0),
            time: None
        })
    );
    assert_eq!(dive.samples[4].deco, None);
    assert_eq!(dive.samples[5].deco, None);
    assert!(dive.samples.iter().all(|sample| sample.ceiling.is_none()));
    assert_eq!(
        dive.events
            .iter()
            .map(|event| event.time.as_secs())
            .collect::<Vec<_>>(),
        [2, 4, 5]
    );
    assert_eq!(
        dive.events[0].kind,
        EventKind::Vendor {
            code: 5,
            value: 615
        }
    );
    assert_eq!(dive.events[2].kind, EventKind::Vendor { code: 5, value: 0 });
    Ok(())
}
