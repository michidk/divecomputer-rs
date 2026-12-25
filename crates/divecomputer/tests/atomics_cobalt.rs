//! Specification-derived synthetic USB replays; no device capture.
#![cfg(feature = "atomics-cobalt")]
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::float_cmp
)]
// Synthetic USB operations complete immediately on the first poll.
#![allow(clippy::unused_async_trait_impl)]
use core::{
    future::Future,
    ops::ControlFlow,
    pin::pin,
    task::{Context as TaskContext, Poll, Waker},
    time::Duration,
};
use divecomputer::protocol::atomics_cobalt::{
    Context, Log, Session, ShortTransfer, decode_response, decode_version, parse,
};
use divecomputer::{
    Error, Result,
    checksum::Sum16,
    dive::DiveMode,
    transport::{BulkTransfer, ControlRequest, ControlTransfer},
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
fn checked(mut data: Vec<u8>) -> Vec<u8> {
    data.extend_from_slice(&Sum16::of(&data).value().to_le_bytes());
    data
}
struct Usb {
    script: VecDeque<(u8, Vec<u8>)>,
    pending: VecDeque<u8>,
}
impl ControlTransfer for Usb {
    async fn control_out(
        &mut self,
        request: ControlRequest,
        data: &[u8],
        timeout: Duration,
    ) -> Result<()> {
        assert_eq!(data, [0u8; 0]);
        assert_eq!(request.request_type, 0x40);
        assert_eq!(request.value, 0);
        assert_eq!(request.index, 0);
        assert_eq!(timeout, Duration::from_secs(2));
        let (cmd, reply) = self.script.pop_front().ok_or(Error::Disconnected)?;
        assert_eq!(request.request, cmd);
        self.pending = reply.into();
        Ok(())
    }
}
impl BulkTransfer for Usb {
    async fn read_bulk(&mut self, buffer: &mut [u8], _: Duration) -> Result<usize> {
        assert_eq!(buffer.len(), 8192);
        let count = buffer.len().min(self.pending.len());
        for output in buffer.iter_mut().take(count) {
            *output = self.pending.pop_front().ok_or(Error::Disconnected)?;
        }
        Ok(count)
    }
}
fn blob() -> Vec<u8> {
    let mut data = vec![0; 262];
    data[4..12].copy_from_slice(b"12345678");
    data[20..22].copy_from_slice(&2024u16.to_le_bytes());
    data[22..27].copy_from_slice(&[4, 5, 12, 30, 5]);
    data[36] = 2;
    data[38..40].copy_from_slice(&1000u16.to_le_bytes());
    data[42] = 1;
    data[80..82].copy_from_slice(&1u16.to_le_bytes());
    data[86..88].copy_from_slice(&2000u16.to_le_bytes());
    data[228] = 7;
    data[232] = 32;
    data[240..242].copy_from_slice(&1u16.to_le_bytes());
    data[246..248].copy_from_slice(&2000u16.to_le_bytes());
    data[248..250].copy_from_slice(&3000u16.to_le_bytes());
    data[250] = 7;
    data[251] = 12;
    data[254] = 68;
    data
}
#[test]
fn version_vector_and_checksum() -> Result<()> {
    let response = [
        0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 4, 0, 1, 0, 2, 0, 0xab, 1,
    ];
    let id = decode_version(&response)?;
    assert_eq!(id.serial, "12345678");
    assert_eq!(id.firmware_first, 4);
    let mut corrupt = response;
    corrupt[0] ^= 1;
    assert!(decode_version(&corrupt).is_err());
    assert!(decode_response(&[]).is_err());
    Ok(())
}
#[test]
fn usb_download_incremental_and_parse() -> Result<()> {
    let data = blob();
    let mut session = Session::new(
        Usb {
            script: vec![(9, checked(data.clone())), (10, vec![255, 255])].into(),
            pending: VecDeque::new(),
        },
        ShortTransfer::AnyShort,
    );
    let mut records = Vec::new();
    run(session.download(
        Log::Dives,
        None,
        || false,
        |r| {
            records.push(r);
            ControlFlow::Continue(())
        },
    ))?;
    assert_eq!(records.len(), 1);
    let dive = parse(records[0].data(), &Context::new(1025.0)?)?;
    assert_eq!(dive.mode, Some(DiveMode::OpenCircuit));
    assert_eq!(dive.samples.len(), 1);
    assert_eq!(dive.gas_mixes[0].oxygen.percent(), 32.0);
    assert_eq!(dive.samples[0].pressures.len(), 1);
    assert!(session.close().script.is_empty());
    let mut session = Session::new(
        Usb {
            script: vec![(2, checked(data))].into(),
            pending: VecDeque::new(),
        },
        ShortTransfer::AnyShort,
    );
    let mut count = 0;
    run(session.download(
        Log::Simulator,
        Some(records[0].fingerprint()),
        || false,
        |_| {
            count += 1;
            ControlFlow::Continue(())
        },
    ))?;
    assert_eq!(count, 0);
    assert!(session.close().script.is_empty());
    Ok(())
}
#[test]
fn malformed_records_and_safety_context() -> Result<()> {
    let data = blob();
    let context = Context::new(1025.0)?;
    for length in 0..data.len() {
        assert!(parse(&data[..length], &context).is_err());
    }
    let mut bad = data.clone();
    bad[250] = 8;
    assert!(parse(&bad, &context).is_err());
    let mut bad = data;
    bad[232] = 101;
    assert!(parse(&bad, &context).is_err());
    assert!(Context::new(0.0).is_err());
    assert!(Context::new(f64::NAN).is_err());
    Ok(())
}
