//! Specification-derived ML/MLR replays. These are not recorded device captures.
#![cfg(feature = "garmin-descent")]
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unused_async_trait_impl
)]

use divecomputer_core::{Error, Result, transport::PacketLink};
use divecomputer_protocol::garmin_descent::multilink::{Multilink, Reliability};
use std::{
    collections::VecDeque,
    future::{Future, pending},
    num::NonZeroU64,
    pin::pin,
    task::{Context, Poll, Waker},
    time::Duration,
};

fn run<T>(future: impl Future<Output = Result<T>>) -> Result<T> {
    let mut future = pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(value) => value,
        Poll::Pending => Err(Error::Protocol(
            "synthetic replay unexpectedly blocked".into(),
        )),
    }
}
struct Link {
    input: VecDeque<Result<Vec<u8>>>,
    writes: Vec<Vec<u8>>,
    block_write: bool,
}
impl PacketLink for Link {
    fn max_packet_len(&self) -> usize {
        20
    }
    async fn send(&mut self, data: &[u8]) -> Result<()> {
        self.writes.push(data.to_vec());
        if self.block_write && self.writes.len() > 1 {
            pending::<()>().await;
        }
        Ok(())
    }
    async fn receive(&mut self, _: Duration) -> Result<Vec<u8>> {
        self.input.pop_front().unwrap_or(Err(Error::Timeout))
    }
    async fn purge(&mut self) -> Result<()> {
        Err(Error::Unsupported("must process reliable sequence state"))
    }
}
fn management(operation: u8) -> Vec<u8> {
    let mut bytes = vec![0, operation];
    bytes.extend(2u64.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes
}
fn registration(handle: u8, reliable: bool) -> Vec<u8> {
    let mut bytes = management(1);
    bytes.extend([0, handle, u8::from(reliable), 1]);
    bytes
}
fn header(handle: u8, request: u8, sequence: u8) -> Vec<u8> {
    vec![
        0x80 | (handle << 4) | (request >> 2),
        ((request & 3) << 6) | sequence,
    ]
}
fn connect(input: impl IntoIterator<Item = Result<Vec<u8>>>) -> Result<Multilink<Link>> {
    run(Multilink::connect(
        Link {
            input: input.into_iter().collect(),
            writes: vec![],
            block_write: false,
        },
        NonZeroU64::new(2).ok_or(Error::Disconnected)?,
        Reliability::Reliable,
        Duration::from_secs(1),
        300,
    ))
}

#[test]
fn ordinary_high_bit_handle_and_scoped_close() -> Result<()> {
    let mut closed = management(3);
    closed.extend([0x86, 0]);
    let mut link = connect([
        Ok(registration(0x86, false)),
        Ok(vec![0x86, 8, 9]),
        Ok(closed),
    ])?;
    assert_eq!(link.reliability(), Reliability::Ordinary);
    assert_eq!(link.max_packet_len(), 19);
    run(link.send(&[4, 5]))?;
    assert_eq!(run(link.receive(Duration::ZERO))?, [8, 9]);
    run(link.close())?;
    run(link.close())?;
    assert!(matches!(run(link.send(&[1])), Err(Error::Disconnected)));
    let transport = link.into_inner();
    let mut request = management(0);
    request.push(2);
    let mut close = management(2);
    close.push(0x86);
    assert_eq!(transport.writes, [request, vec![0x86, 4, 5], close]);
    Ok(())
}

#[test]
fn reliable_send_buffers_peer_data_and_acknowledges_immediately() -> Result<()> {
    let mut data = header(3, 0, 0);
    data.push(7);
    let mut link = connect([Ok(registration(0x83, true)), Ok(data), Ok(header(3, 1, 0))])?;
    assert_eq!(link.reliability(), Reliability::Reliable);
    assert_eq!(link.max_packet_len(), 18);
    run(link.send(&[8]))?;
    assert_eq!(run(link.receive(Duration::ZERO))?, [7]);
    assert!(matches!(
        run(link.receive(Duration::ZERO)),
        Err(Error::Timeout)
    ));
    let transport = link.into_inner();
    assert_eq!(transport.writes[1], [0xb0, 0, 8]);
    assert_eq!(transport.writes[2], [0xb0, 0x40]);
    Ok(())
}

#[test]
fn reliable_retries_identical_fragment_then_advances_sequence() -> Result<()> {
    let mut link = connect([
        Ok(registration(0x83, true)),
        Err(Error::Timeout),
        Ok(header(3, 1, 0)),
        // A delayed old acknowledgement must not poison the next send.
        Ok(header(3, 0, 0)),
        Ok(header(3, 2, 0)),
    ])?;
    run(link.send(&[1]))?;
    run(link.send(&[2]))?;
    let transport = link.into_inner();
    assert_eq!(transport.writes[1], [0xb0, 0, 1]);
    assert_eq!(transport.writes[2], transport.writes[1]);
    assert_eq!(transport.writes[3], [0xb0, 1, 2]);
    Ok(())
}

#[test]
fn reliable_duplicates_and_out_of_order_packets_are_not_delivered() -> Result<()> {
    let packet = |sequence, value| {
        let mut bytes = header(3, 0, sequence);
        bytes.push(value);
        Ok(bytes)
    };
    let mut link = connect([
        Ok(registration(0x83, true)),
        packet(0, 1),
        packet(0, 1),
        packet(2, 99),
        packet(1, 2),
    ])?;
    assert_eq!(run(link.receive(Duration::ZERO))?, [1]);
    assert_eq!(run(link.receive(Duration::ZERO))?, [2]);
    let transport = link.into_inner();
    assert_eq!(
        &transport.writes[1..],
        &[
            vec![0xb0, 0x40],
            vec![0xb0, 0x40],
            vec![0xb0, 0x40],
            vec![0xb0, 0x80]
        ]
    );
    Ok(())
}

#[test]
fn both_reliable_counters_wrap_modulo_64() -> Result<()> {
    let mut input = vec![Ok(registration(0x83, true))];
    for sequence in 0..65u8 {
        input.push(Ok(header(3, sequence.wrapping_add(1) & 63, 0)));
    }
    for sequence in 0..65u8 {
        let mut bytes = header(3, 1, sequence & 63);
        bytes.push(sequence);
        input.push(Ok(bytes));
    }
    let mut link = connect(input)?;
    for value in 0..65u8 {
        run(link.send(&[value]))?;
    }
    for value in 0..65u8 {
        assert_eq!(run(link.receive(Duration::ZERO))?, [value]);
    }
    let transport = link.into_inner();
    assert_eq!(transport.writes[64], [0xb0, 63, 63]);
    assert_eq!(transport.writes[65], [0xb0, 0, 64]);
    assert_eq!(transport.writes.last(), Some(&vec![0xb0, 0x40]));
    Ok(())
}

#[test]
fn invalid_acknowledgements_and_exhausted_retries_poison_writes() -> Result<()> {
    for response in [Ok(header(3, 2, 0)), Err(Error::Timeout)] {
        let mut link = connect([Ok(registration(0x83, true)), response])?;
        assert!(run(link.send(&[1])).is_err());
        assert!(run(link.send(&[2])).is_err());
        assert!(run(link.receive(Duration::ZERO)).is_err());
        let transport = link.into_inner();
        assert!(transport.writes.len() <= 4);
    }
    Ok(())
}

#[test]
fn canceled_write_cannot_be_retried_as_a_new_fragment() -> Result<()> {
    let mut transport = Link {
        input: [Ok(registration(0x83, true))].into(),
        writes: vec![],
        block_write: true,
    };
    let mut link = run(Multilink::connect(
        &mut transport,
        NonZeroU64::new(2).unwrap(),
        Reliability::Reliable,
        Duration::from_secs(1),
        4,
    ))?;
    {
        let mut write = pin!(link.send(&[1]));
        assert!(
            write
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
    }
    assert!(run(link.send(&[2])).is_err());
    assert!(run(link.receive(Duration::ZERO)).is_err());
    let transport = link.into_inner();
    assert_eq!(transport.writes.len(), 2);
    Ok(())
}

#[test]
fn malformed_registrations_and_incoming_fragments_are_rejected() -> Result<()> {
    let valid = registration(0x83, true);
    for length in 0..14 {
        assert!(connect([Ok(valid[..length].to_vec())]).is_err());
    }
    for index in [0, 1, 2, 10, 12, 13] {
        let mut invalid = valid.clone();
        invalid[index] ^= 0x40;
        assert!(connect([Ok(invalid)]).is_err());
    }
    for bytes in [vec![], vec![0xb0], vec![0xc0, 0, 1], vec![3, 0, 1]] {
        let mut link = connect([Ok(valid.clone()), Ok(bytes)])?;
        assert!(run(link.receive(Duration::ZERO)).is_err());
        assert!(run(link.send(&[1])).is_err());
    }
    Ok(())
}

#[test]
fn reliable_inbox_packet_and_byte_limits_are_errors() -> Result<()> {
    for (count, size) in [(257u16, 1usize), (2, 40_000)] {
        let mut input = vec![Ok(registration(0x83, true))];
        for value in 0..count {
            let mut packet = header(3, 0, u8::try_from(value & 63).unwrap());
            packet.extend(vec![1; size]);
            input.push(Ok(packet));
        }
        let mut link = connect(input)?;
        assert!(run(link.send(&[1])).is_err());
        assert!(run(link.receive(Duration::ZERO)).is_err());
    }
    Ok(())
}

#[test]
fn retry_refreshes_acknowledgement_after_reverse_direction_progress() -> Result<()> {
    let mut input = vec![Ok(registration(0x83, true))];
    for sequence in 0..33u8 {
        let mut packet = header(3, 0, sequence);
        packet.push(sequence);
        input.push(Ok(packet));
    }
    input.extend([Err(Error::Timeout), Ok(header(3, 1, 0))]);
    let mut link = connect(input)?;
    run(link.send(&[99]))?;
    for value in 0..33u8 {
        assert_eq!(run(link.receive(Duration::ZERO))?, [value]);
    }
    let transport = link.into_inner();
    assert_eq!(transport.writes[1], [0xb0, 0, 99]);
    // Same sequence/payload, acknowledgement advanced from 0 to 33.
    assert_eq!(transport.writes.last(), Some(&vec![0xb8, 0x40, 99]));
    Ok(())
}

#[test]
fn close_drains_delayed_acknowledgement_of_an_abandoned_write() -> Result<()> {
    let mut closed = management(3);
    closed.extend([0x83, 0]);
    let mut link = connect([
        Ok(registration(0x83, true)),
        Err(Error::Timeout),
        Err(Error::Timeout),
        Err(Error::Timeout),
        Ok(header(3, 1, 0)),
        Ok(closed),
    ])?;
    assert!(matches!(run(link.send(&[1])), Err(Error::Timeout)));
    run(link.close())?;
    assert!(link.into_inner().input.is_empty());
    Ok(())
}
