//! Synthetic specification-derived data, not device captures.
#![cfg(feature = "cressi-leonardo")]
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::float_cmp,
    clippy::unused_async_trait_impl,
    clippy::chunks_exact_to_as_chunks,
    clippy::manual_is_multiple_of
)]
mod common;
use common::{NoDelay, Replay, run};
use divecomputer::checksum::CRC_16_IBM_3740;
use divecomputer::protocol::cressi_leonardo::{
    Identity, Session, decode_read, extract, parse, read_command,
};
#[test]
fn ascii_vectors_and_malformed() {
    assert_eq!(read_command(0x1000, 0x13).unwrap(), b"{100000139306}");
    assert_eq!(read_command(0, 32).unwrap(), b"{00000020B1E5}");
    assert_eq!(decode_read(b"{01024938}", 2).unwrap(), [1, 2]);
    assert!(decode_read(b"{01024939}", 2).is_err());
    assert!(decode_read(b"{0G024938}", 2).is_err());
    assert!(read_command(65535, 2).is_err());
    for n in 0..10 {
        assert!(decode_read(&b"{01024938}"[..n], 2).is_err());
    }
}
fn memory() -> Vec<u8> {
    let mut m = vec![0xff; 32000];
    m[..4].copy_from_slice(&[1, 0x12, 0x34, 0x56]);
    m[0x64..0x66].copy_from_slice(&0x100u16.to_le_bytes());
    m[0x66..0x68].copy_from_slice(&0x143eu16.to_le_bytes());
    let h = &mut m[0x100..0x152];
    h.fill(0);
    h[2..4].copy_from_slice(&0x1438u16.to_le_bytes());
    h[4..6].copy_from_slice(&0x143cu16.to_le_bytes());
    h[6..8].copy_from_slice(&1u16.to_le_bytes());
    h[8..13].copy_from_slice(&[24, 3, 15, 10, 20]);
    h[0x19] = 21;
    m[0x1438..0x143a].copy_from_slice(&0x143cu16.to_le_bytes());
    m[0x143a..0x143c].copy_from_slice(&123u16.to_le_bytes());
    m[0x143c..0x143e].copy_from_slice(&0x1438u16.to_le_bytes());
    m
}
#[test]
fn synthetic_dump_download_and_ring_parse() {
    let m = memory();
    let mut reply = b"{!D5B3}".to_vec();
    reply.extend(&m);
    reply.extend(format!("{:04X}", CRC_16_IBM_3740.checksum(&m)).bytes());
    run(async {
        let mut session = Session::open(Replay::new(vec![(b"{123DBA}".to_vec(), reply)]), NoDelay)
            .await
            .unwrap();
        let mut dives = Vec::new();
        session
            .download(None, || false, common::collect(&mut dives))
            .await
            .unwrap();
        let identity = Identity::parse(&m[..4]).unwrap();
        assert_eq!(identity.serial, 0x0056_3412);
        assert_eq!(dives.len(), 1);
        let dive = parse(&identity, dives[0].data()).unwrap();
        assert_eq!(dive.samples[0].depth.unwrap().metres(), 12.3);
        assert_eq!(dive.samples[0].time.as_secs(), 20);
        session.into_inner().finished_8n1();
    });
}
#[test]
fn cross_pointer_and_latest_validation() {
    let mut m = memory();
    let logs = extract(&m, None).unwrap();
    assert_eq!(extract(&m, Some(logs[0].fingerprint())).unwrap().len(), 0);
    m[0x1438] = 0;
    assert!(extract(&m, None).is_err());
    m[0x64] = 1;
    assert!(extract(&m, None).is_err());
}
#[test]
fn surface_marker_and_drake_raw_words() {
    let mut data = memory()[0x100..0x152].to_vec();
    data.extend_from_slice(&[5, 1, 0, 0xff, 123, 0]);
    let identity = Identity::parse(&[1, 0, 0, 0]).unwrap();
    let d = parse(&identity, &data).unwrap();
    assert_eq!(d.samples[0].time.as_secs(), 65);
    assert_eq!(d.samples[1].time.as_secs(), 85);
    data[0x17] = 2;
    let drake = Identity::parse(&[6, 0, 0, 0]).unwrap();
    let d = parse(&drake, &data).unwrap();
    assert_eq!(d.samples.len(), 1);
    assert_eq!(d.events.len(), 1);
    assert_eq!(d.gas_mixes.len(), 0);
}

#[test]
fn wrapped_profile_and_crc_retry() {
    let mut m = memory();
    let h = &mut m[0x100..0x152];
    h[2..4].copy_from_slice(&0x7cfcu16.to_le_bytes());
    h[4..6].copy_from_slice(&0x143au16.to_le_bytes());
    m[0x66..0x68].copy_from_slice(&0x143cu16.to_le_bytes());
    m[0x7cfc..0x7cfe].copy_from_slice(&0x143au16.to_le_bytes());
    m[0x7cfe..0x7d00].copy_from_slice(&123u16.to_le_bytes());
    m[0x1438..0x143a].copy_from_slice(&234u16.to_le_bytes());
    m[0x143a..0x143c].copy_from_slice(&0x7cfcu16.to_le_bytes());
    let records = extract(&m, None).unwrap();
    let identity = Identity::parse(&m[..4]).unwrap();
    let dive = parse(&identity, records[0].data()).unwrap();
    assert_eq!(dive.samples.len(), 2);
    assert_eq!(dive.samples[1].depth.unwrap().metres(), 23.4);
    run(async {
        let exchanges = vec![
            (b"{0000000205E5}".to_vec(), b"{01024939}".to_vec()),
            (b"{0000000205E5}".to_vec(), b"{01024938}".to_vec()),
        ];
        // The command is checked against the public encoder's documented algorithm;
        // the reply CRC is the independent fixed specification vector.
        let cmd = read_command(0, 2).unwrap();
        let replay = Replay::new(exchanges.into_iter().map(|(_, reply)| (cmd.clone(), reply)));
        let mut session = Session::configured(replay, NoDelay);
        assert_eq!(session.read(0, 2).await.unwrap(), [1, 2]);
        session.into_inner().finished_8n1();
    });
}
