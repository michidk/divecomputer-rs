//! Synthetic Commander memory and paced-serial replay, not hardware captures.
#![cfg(feature = "cochran-commander")]
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::float_cmp
)]
// Simulated serial operations complete on the first poll.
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
    transport::{ByteStream, Clock, SerialControl, SerialSettings, StopBits},
};
use divecomputer_protocol::cochran_commander::{
    Context, Model, Session, TickEpoch, extract, identify_block, memory_command, parse,
};
use std::{cell::RefCell, collections::VecDeque};
fn run<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = TaskContext::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
    }
}
#[derive(Default)]
struct Timer(RefCell<Vec<Duration>>);
impl Clock for Timer {
    async fn sleep(&self, d: Duration) {
        self.0.borrow_mut().push(d);
    }
}
fn record() -> Vec<u8> {
    let mut r = vec![0; 260];
    r[..6].copy_from_slice(&[30, 0, 5, 12, 24, 4]);
    r[6..10].copy_from_slice(&0x20000u32.to_le_bytes());
    r[30..34].copy_from_slice(&0x20000u32.to_le_bytes());
    r[56..58].copy_from_slice(&40u16.to_le_bytes());
    r[45] = 68;
    r[128..132].copy_from_slice(&0x20004u32.to_le_bytes());
    r[210..212].copy_from_slice(&(21u16 * 256).to_le_bytes());
    r[212..214].copy_from_slice(&(32u16 * 256).to_le_bytes());
    r[256..].copy_from_slice(&[4, 0, 0, 120]);
    r
}
fn config() -> Vec<u8> {
    let mut c = vec![0; 1024];
    c[0x46..0x48].copy_from_slice(&1u16.to_be_bytes());
    c[0x6c..0x70].copy_from_slice(&[0, 4, 0, 2]);
    c
}
fn image() -> Vec<u8> {
    let mut image = vec![255; 0x0010_0000];
    let r = record();
    image[..256].copy_from_slice(&r[..256]);
    image[0x0002_0000..0x0002_0004].copy_from_slice(&r[256..]);
    image
}
struct Serial {
    scripts: VecDeque<(Vec<u8>, Vec<u8>)>,
    pending: VecDeque<u8>,
    command: Vec<u8>,
    rates: Vec<u32>,
    breaks: usize,
}
impl ByteStream for Serial {
    async fn read(&mut self, buffer: &mut [u8], _: Duration) -> Result<usize> {
        let count = buffer.len().min(self.pending.len()).min(97);
        for out in buffer.iter_mut().take(count) {
            *out = self.pending.pop_front().ok_or(Error::Disconnected)?;
        }
        Ok(count)
    }
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        assert_eq!(data.len(), 1);
        self.command.extend_from_slice(data);
        let (expected, _) = self.scripts.front().ok_or(Error::Disconnected)?;
        assert_eq!(self.command, expected[..self.command.len()]);
        if self.command.len() == expected.len() {
            let (_, reply) = self.scripts.pop_front().ok_or(Error::Disconnected)?;
            self.pending.extend(reply);
            self.command.clear();
        }
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        self.pending.clear();
        self.pending.push_back(0xaa);
        Ok(())
    }
}
impl SerialControl for Serial {
    async fn configure(&mut self, settings: SerialSettings) -> Result<()> {
        assert_eq!(settings.stop_bits, StopBits::Two);
        self.rates.push(settings.baud_rate());
        Ok(())
    }
    async fn set_dtr(&mut self, _: bool) -> Result<()> {
        Err(Error::Unsupported("unused modem control"))
    }
    async fn set_rts(&mut self, _: bool) -> Result<()> {
        Err(Error::Unsupported("unused modem control"))
    }
    async fn send_break(&mut self, d: Duration) -> Result<()> {
        assert_eq!(d, Duration::from_millis(16));
        self.breaks += 1;
        Ok(())
    }
}
#[test]
fn paced_download_speed_switch_and_parse() -> Result<()> {
    let c = config();
    let mut id = vec![0; 67];
    id[..3].copy_from_slice(b"(C)");
    id[61..64].copy_from_slice(&[0x11, b'2', b'2']);
    let scripts = vec![
        (vec![5, 0x9d, 255, 0, 67, 0], id),
        (vec![0x96, 0], c[..512].to_vec()),
        (vec![0x96, 1], c[512..].to_vec()),
        (memory_command(Model::CommanderIi, 0, 0x0010_0000)?, image()),
    ];
    let mut session = Session::new(
        Serial {
            scripts: scripts.into(),
            pending: VecDeque::new(),
            command: Vec::new(),
            rates: Vec::new(),
            breaks: 0,
        },
        Timer::default(),
        Context::new(Model::CommanderIi),
    );
    assert_eq!(run(session.identify())?.len(), 67);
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
    let dive = parse(records[0].data(), &Context::new(Model::CommanderIi))?;
    assert_eq!(dive.samples.len(), 2);
    let depth = dive.samples[0].depth.ok_or(Error::Disconnected)?.metres();
    assert!((depth - 3.3528).abs() < 1e-8);
    let (serial, timer) = session.close();
    assert!(serial.scripts.is_empty());
    assert_eq!(serial.breaks, 4);
    assert_eq!(serial.rates.last(), Some(&115_200));
    assert!(timer.0.borrow().contains(&Duration::from_millis(45)));
    assert_eq!(
        extract(
            &config(),
            &image(),
            &Context::new(Model::CommanderIi),
            Some(records[0].fingerprint())
        )?,
        []
    );
    Ok(())
}
#[test]
fn command_vectors_and_models() -> Result<()> {
    assert_eq!(
        memory_command(Model::Emc14, 0, 512)?,
        [0x15, 0, 0, 0, 0, 0, 2, 0, 0, 5]
    );
    assert_eq!(
        memory_command(Model::CommanderTm, 0xff9d, 67)?,
        [5, 0x9d, 255, 0, 67, 0]
    );
    assert!(memory_command(Model::CommanderI, 0x0100_0000, 10).is_err());
    let mut id = vec![0; 67];
    for (code, model) in [
        (b"730", Model::Emc14),
        (b"A31", Model::Emc16),
        (b"231", Model::Emc20h),
    ] {
        id[61..64].copy_from_slice(code);
        assert_eq!(identify_block(&id)?, model);
    }
    id[61..64].fill(0);
    assert!(identify_block(&id).is_err());
    Ok(())
}
#[test]
fn epoch_options_and_malformed_profiles() -> Result<()> {
    let mut data = vec![0; 90];
    data[72] = 1;
    data[74..76].copy_from_slice(&(21u16 * 256).to_le_bytes());
    data[76..78].copy_from_slice(&(32u16 * 256).to_le_bytes());
    let mut context = Context::new(Model::CommanderTm);
    assert_eq!(parse(&data, &context)?.start, None);
    context.epoch = TickEpoch::LocalMidnight;
    assert_eq!(
        parse(&data, &context)?
            .start
            .map(jiff::civil::DateTime::year),
        Some(1992)
    );
    let mut broken = record();
    broken.push(0xab);
    assert!(parse(&broken, &Context::new(Model::CommanderIi)).is_err());
    let mut bad = record();
    bad[256] = 127;
    assert!(parse(&bad, &Context::new(Model::CommanderIi)).is_err());
    let mut config = config();
    config[0x6c..0x70].fill(0);
    assert!(extract(&config, &image(), &Context::new(Model::CommanderIi), None).is_err());
    Ok(())
}
