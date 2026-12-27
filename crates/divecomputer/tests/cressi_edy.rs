//! Synthetic specification-derived data, not device captures.
#![cfg(feature = "cressi-edy")]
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
use divecomputer::protocol::cressi_edy::{Model, Session, extract, parse};
fn nibble(data: &mut [u8], at: usize, value: u8) {
    let b = &mut data[at / 2];
    if at % 2 == 0 {
        *b = (*b & 15) | (value << 4);
    } else {
        *b = (*b & 0xf0) | value;
    }
}
fn digits(data: &mut [u8], at: usize, value: &[u8]) {
    for (i, v) in value.iter().enumerate() {
        nibble(data, at + i, *v);
    }
}
fn log() -> Vec<u8> {
    let mut data = vec![0; 34];
    digits(&mut data, 8, &[2, 4]);
    nibble(&mut data, 10, 12);
    digits(&mut data, 11, &[1, 5]);
    digits(&mut data, 25, &[1, 2, 3]);
    digits(&mut data, 28, &[1, 0]);
    digits(&mut data, 30, &[2, 0]);
    digits(&mut data, 46, &[2, 1]);
    nibble(&mut data, 44, 15);
    data[32..34].copy_from_slice(&[0x01, 0x23]);
    data
}
#[test]
fn edy_parser_decimal_date_gas_and_depth() {
    let dive = parse(Model::Edy, &log()).unwrap();
    assert_eq!(dive.start.unwrap().month(), 12);
    assert_eq!(dive.samples[0].depth.unwrap().metres(), 12.3);
    assert_eq!(dive.samples[0].time.as_secs(), 1);
    assert_eq!(dive.gas_mixes.len(), 1);
    assert_eq!(dive.duration.unwrap().as_secs(), 83);
}
#[test]
fn malformed_records_never_panic() {
    for n in 0..32 {
        assert!(parse(Model::Edy, &vec![0; n]).is_err());
    }
    let mut data = log();
    data[33] = 0xfa;
    assert!(parse(Model::Edy, &data).is_err());
    let mut data = log();
    data[32] |= 0x80;
    assert!(parse(Model::Edy, &data).is_err());
    let mut data = log();
    data[32] |= 0x20;
    assert!(parse(Model::Edy, &data).is_err());
}
#[test]
fn full_echoed_edy_dump_and_quit() {
    let mut exchanges = vec![
        (vec![0x41], vec![0x41]),
        (vec![0x42], vec![0x42]),
        (vec![0x43], vec![0x43, 1, 2, 3]),
        (vec![0x44], vec![0x44, 8]),
        (vec![0x0c], vec![0x0c, 0x45]),
    ];
    for at in (0..0x8000).step_by(128) {
        let p = u16::try_from(at / 32).unwrap_or_default();
        let [hi, lo] = p.to_be_bytes();
        exchanges.push((vec![0x52], vec![0x52]));
        exchanges.push((vec![hi], vec![hi]));
        let mut reply = vec![lo];
        reply.extend(vec![0; 128]);
        reply.push(0x45);
        exchanges.push((vec![lo], reply));
    }
    exchanges.push((vec![0x46], vec![0x46]));
    run(async {
        let mut session = Session::open(Replay::new(exchanges), NoDelay)
            .await
            .unwrap();
        assert_eq!(session.initialization(), &[1, 2, 3]);
        assert_eq!(session.dump().await.unwrap().len(), 0x8000);
        let stream = session.close().await.unwrap();
        stream.finished_8n1();
        assert_eq!(
            stream.serial().configurations(),
            vec![(1200, true, false), (4800, true, false)]
        );
    });
}
#[test]
fn extracts_wrapped_profile_and_incremental_stop() {
    let mut memory = vec![0; 0x8000];
    let logbook = &mut memory[0x7f80..];
    logbook[0x7c] = 0;
    logbook[0x7d] = 0;
    logbook[0x7e..0x80].copy_from_slice(&1u16.to_le_bytes());
    let pointer = u16::try_from((0x7f60 - 0x3fe0) / 32).unwrap_or_default();
    logbook[..2].copy_from_slice(&pointer.to_le_bytes());
    memory[0x7f60..0x7f80].fill(7);
    memory[0x3fe0..0x4000].fill(8);
    let dives = extract(Model::Edy, &memory, None).unwrap();
    assert_eq!(dives.len(), 1);
    assert_eq!(dives[0].data().len(), 64);
    assert_eq!(&dives[0].data()[32..], &[8; 32]);
    assert_eq!(
        extract(Model::Edy, &memory, Some(dives[0].fingerprint()))
            .unwrap()
            .len(),
        0
    );
    memory[0x7ffc] = 60;
    assert!(extract(Model::Edy, &memory, None).is_err());
}

#[test]
fn archimede_and_iq700_full_page_replays() {
    for (code, model, step) in [(1, Model::Archimede, 32), (5, Model::Iq700, 128)] {
        let mut exchanges = vec![
            (vec![0x41], vec![0x41]),
            (vec![0x42], vec![0x42]),
            (vec![0x43], vec![0x43, 9, 8, 7]),
            (vec![0x44], vec![0x44, code]),
        ];
        if code != 1 {
            exchanges.push((vec![0x0c], vec![0x0c, 0x45]));
        }
        for at in (0..0x2000).step_by(step) {
            let page = u16::try_from(at / 32).unwrap_or_default();
            let cmd = if code == 1 {
                vec![0x45, 0x52, page.to_be_bytes()[1]]
            } else {
                vec![0x52, page.to_be_bytes()[0], page.to_be_bytes()[1]]
            };
            for (index, b) in cmd.iter().enumerate() {
                let mut response = vec![*b];
                if index + 1 == cmd.len() {
                    response.extend(vec![0x21; step]);
                    response.push(0x45);
                }
                exchanges.push((vec![*b], response));
            }
        }
        exchanges.push((vec![0x46], vec![0x46]));
        run(async {
            let mut session = Session::open(Replay::new(exchanges), NoDelay)
                .await
                .unwrap();
            assert_eq!(session.model(), model);
            let memory = session.dump().await.unwrap();
            assert_eq!(memory, vec![if code == 1 { 0x12 } else { 0x21 }; 0x2000]);
            let stream = session.close().await.unwrap();
            stream.finished_8n1();
            assert_eq!(
                stream.serial().configurations().len(),
                if code == 1 { 1 } else { 2 }
            );
        });
    }
}

#[test]
fn retries_bad_command_echo_before_initialization() {
    let exchanges = vec![
        (vec![0x41], vec![0]),
        (vec![0x41], vec![0x41]),
        (vec![0x42], vec![0x42]),
        (vec![0x43], vec![0x43, 1, 2, 3]),
        (vec![0x44], vec![0x44, 1]),
        (vec![0x46], vec![0x46]),
    ];
    run(async {
        Session::open(Replay::new(exchanges), NoDelay)
            .await
            .unwrap()
            .close()
            .await
            .unwrap()
            .finished_8n1();
    });
}

#[test]
fn all_model_parser_inputs_are_checked() {
    let mut arch = vec![0; 34];
    digits(&mut arch, 2, &[2, 4]);
    nibble(&mut arch, 5, 11);
    digits(&mut arch, 6, &[1, 5]);
    digits(&mut arch, 25, &[1, 0]);
    digits(&mut arch, 27, &[2, 0]);
    digits(&mut arch, 43, &[2, 1]);
    arch[32..34].copy_from_slice(&[0x01, 0x23]);
    let dive = parse(Model::Archimede, &arch).unwrap();
    assert_eq!(dive.samples[0].time.as_secs(), 30);
    let mut iq = log();
    iq[7] |= 0x40;
    assert_eq!(
        parse(Model::Iq700, &iq).unwrap().samples[0].time.as_secs(),
        15
    );
    for model in [Model::Edy, Model::Iq700, Model::Archimede] {
        for seed in 0..=255u8 {
            let input = vec![seed; 64];
            let _ = parse(model, &input);
        }
    }
}
