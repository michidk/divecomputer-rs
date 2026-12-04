//! Synthetic memory and serial replay, not a captured device session.
#![cfg(feature = "mares-iconhd")]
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
    task::{Context as TaskContext, Poll, Waker},
    time::Duration,
};
use divecomputer_core::{
    Error, Result,
    transport::{ByteStream, Clock},
};
use divecomputer_protocol::mares_iconhd::{Context, Model, Session, extract, parse, wire::Mode};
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
struct Memory {
    image: Vec<u8>,
    pending: VecDeque<u8>,
    awaiting: bool,
    next: usize,
}
impl ByteStream for Memory {
    async fn read(&mut self, buf: &mut [u8], _: Duration) -> Result<usize> {
        let count = buf.len().min(self.pending.len()).min(11);
        for output in buf.iter_mut().take(count) {
            *output = self.pending.pop_front().ok_or(Error::Disconnected)?;
        }
        Ok(count)
    }
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        if self.awaiting {
            assert!(self.pending.is_empty());
            let address = u32::from_le_bytes(
                data[..4]
                    .try_into()
                    .map_err(|_| Error::Unsupported("test address"))?,
            );
            let size = u32::from_le_bytes(
                data[4..]
                    .try_into()
                    .map_err(|_| Error::Unsupported("test size"))?,
            );
            assert_eq!(usize::try_from(address).ok(), Some(self.next));
            assert_eq!(size, 256);
            self.pending.extend(&self.image[self.next..self.next + 256]);
            self.pending.push_back(0xea);
            self.next += 256;
            self.awaiting = false;
        } else {
            assert_eq!(data, [0xe7, 0x42]);
            self.awaiting = true;
            self.pending.push_back(0xaa);
        }
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        self.pending.clear();
        Ok(())
    }
}
fn record() -> Vec<u8> {
    let n = 40usize;
    let total = 4 + n * 8 + 92;
    let mut data = vec![0; total];
    data[..4].copy_from_slice(&u32::try_from(total).unwrap_or_default().to_le_bytes());
    let h = 4 + n * 8;
    data[h + 2..h + 4].copy_from_slice(&40u16.to_le_bytes());
    data[h + 4..h + 6].copy_from_slice(&250u16.to_le_bytes());
    for (offset, value) in [
        (6, 12u16),
        (8, 30),
        (10, 5),
        (12, 3),
        (14, 124),
        (16, 1 << 10),
    ] {
        data[h + offset..h + offset + 2].copy_from_slice(&value.to_le_bytes());
    }
    for i in 0..n {
        let p = 4 + i * 8;
        data[p..p + 2].copy_from_slice(&250u16.to_le_bytes());
        data[p + 2..p + 4].copy_from_slice(&180u16.to_le_bytes());
    }
    data
}
fn image() -> Vec<u8> {
    let mut image = vec![255; 0x40000];
    let record = record();
    let cursor = 0xa000 + record.len();
    image[0x2001..0x2005].copy_from_slice(&u32::try_from(cursor).unwrap_or_default().to_le_bytes());
    image[0xa000..cursor].copy_from_slice(&record);
    image
}
#[test]
fn serial_dump_replay_and_parse() -> Result<()> {
    let mut session = Session::new(
        Memory {
            image: image(),
            pending: VecDeque::new(),
            awaiting: false,
            next: 0,
        },
        Timer,
        Model::Puck,
        Mode::Serial,
    );
    let mut records = Vec::new();
    run(session.download(None, |record| {
        records.push(record);
        ControlFlow::Continue(())
    }))?;
    assert_eq!(records.len(), 1);
    let dive = parse(records[0].data(), &Context::new(Model::Puck))?;
    assert_eq!(dive.samples.len(), 40);
    assert_eq!(
        dive.max_depth.map(divecomputer_core::units::Depth::metres),
        Some(25.0)
    );
    assert_eq!(dive.duration, Some(Duration::from_secs(20)));
    assert_eq!(dive.start.map(jiff::civil::DateTime::year), Some(2024));
    assert_eq!(session.close().0.next, 0x40000);
    assert_eq!(
        extract(&image(), Model::Puck, Some(records[0].fingerprint()))?,
        Vec::<divecomputer_core::dive::RawDive>::new()
    );
    Ok(())
}
#[test]
fn fallback_pointer_and_wrap() -> Result<()> {
    let mut image = image();
    let record = record();
    let cursor = 0xa010;
    let split = cursor - 0xa000;
    image[0xa000..0xa000 + record.len()].fill(255);
    image[0x40000 - (record.len() - split)..].copy_from_slice(&record[..record.len() - split]);
    image[0xa000..cursor].copy_from_slice(&record[record.len() - split..]);
    image[0x2001..0x2005].fill(0);
    image[0x3001..0x3005].copy_from_slice(&u32::try_from(cursor).unwrap_or_default().to_le_bytes());
    assert_eq!(extract(&image, Model::Puck, None)?.len(), 1);
    image[0x3001..0x3005].fill(0);
    assert!(extract(&image, Model::Puck, None).is_err());
    Ok(())
}
#[test]
fn truncated_invalid_date_gas_and_length() {
    let data = record();
    for n in 0..data.len() {
        assert!(parse(&data[..n], &Context::new(Model::Puck)).is_err());
    }
    let mut bad = data.clone();
    let h = bad.len() - 92;
    bad[h + 12..h + 14].copy_from_slice(&12u16.to_le_bytes());
    assert!(parse(&bad, &Context::new(Model::Puck)).is_err());
    let mut bad = data.clone();
    bad[7] = 0x10;
    assert!(parse(&bad, &Context::new(Model::Puck)).is_err());
    let mut bad = data;
    bad[0] = 0;
    assert!(parse(&bad, &Context::new(Model::Puck)).is_err());
}
#[test]
fn empty_memory() -> Result<()> {
    let image = vec![255; 0x40000];
    assert_eq!(
        extract(&image, Model::Puck, None)?,
        Vec::<divecomputer_core::dive::RawDive>::new()
    );
    assert!(extract(&image, Model::Puck, Some(&[0; 4])).is_err());
    Ok(())
}

#[test]
fn exact_memory_products_and_quad_flash_layouts() -> Result<()> {
    use divecomputer_protocol::mares_iconhd::Product;
    for (name, code, model, ble) in [
        ("Matrix", 0x0f, Model::Matrix, false),
        ("Smart", 0x10, Model::Smart, true),
        ("Smart Apnea", 0x10, Model::SmartApnea, true),
        ("Icon HD", 0x14, Model::IconHd, false),
        ("Icon AIR", 0x15, Model::IconHdNet, false),
        ("Puck Pro", 0x18, Model::Puck, true),
        ("Nemo Wide 2", 0x19, Model::Puck, false),
        ("Puck 2", 0x1f, Model::Puck, false),
        ("Quad Air", 0x23, Model::QuadAir, true),
        ("Smart Air", 0x24, Model::SmartAir, true),
        ("Quad", 0x29, Model::Quad, true),
    ] {
        let mut version = vec![0; 140];
        version[0x46..0x46 + name.len()].copy_from_slice(name.as_bytes());
        let product = Product::from_version(&version)?;
        assert_eq!(product.name(), name);
        assert_eq!(product.code(), code);
        assert_eq!(product.model(None)?, model);
        assert_eq!(product.supports_ble(), ble);
        if name == "Quad" {
            assert_eq!(product.model(Some(0x40000))?, Model::Quad);
            assert_eq!(product.model(Some(0x0010_0000))?, Model::QuadLarge);
            assert!(product.model(Some(0)).is_err());
        }
        version[0x55] = b'X';
        assert!(Product::from_version(&version).is_err());
    }
    assert!(Product::from_version(&[]).is_err());
    Ok(())
}
