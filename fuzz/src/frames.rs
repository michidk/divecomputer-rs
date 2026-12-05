//! Framing decoder fuzz entry points. Three bytes select expected host fields.
use divecomputer_core as core;
use divecomputer_protocol as protocol;
#[path = "multilink.rs"]
mod multilink;
/// Independently named framing codecs exposed by the core and protocol crates.
pub const FRAMES: &[&str] = &[
    "core-fat-bpb",
    "core-mtp-object-info",
    "core-irda-sir",
    "core-irda-discovery",
    "core-irda-ua",
    "core-cobs",
    "core-slip",
    "core-xmodem32",
    "atomics-response",
    "atomics-version",
    "cressi-goa",
    "cressi-leonardo",
    "deepblu-cosmiq",
    "deepsix-excursion",
    "divesystem-frame",
    "divesystem-reply",
    "garmin-gfdi",
    "garmin-multilink",
    "halcyon-symbios",
    "liquivision-lynx",
    "mares-response",
    "mares-push",
    "mclean-extreme",
    "pelagic-i330r",
    "pelagic-blocks",
    "seac-screen",
    "sporasub-sp2",
    "solar-link",
    "uwatec-aladin",
    "zeagle-n2ition3",
];
/// Applies every framing codec to an input, including codec round-trip assertions.
pub fn exercise_all_frames(input: &[u8]) {
    for name in FRAMES {
        exercise_frame(name, input);
    }
}
/// Feeds arbitrary data and bounded host expectations to a framing decoder.
/// Three bytes select command, count and direction; at most 64 KiB follow.
pub fn exercise_frame(name: &str, input: &[u8]) {
    let Some((&a, input)) = input.split_first() else {
        return;
    };
    let Some((&b, input)) = input.split_first() else {
        return;
    };
    let Some((&c, data)) = input.split_first() else {
        return;
    };
    if data.len() > 65536 {
        return;
    }
    let maximum = usize::from(u16::from_le_bytes([b, c]));
    match name {
        "core-fat-bpb" => {
            let size = 512usize.checked_shl(u32::from(a % 4)).unwrap_or(512);
            let _ = core::transport::storage::fat::Layout::decode(data, size, u64::MAX);
        }

        "core-mtp-object-info" => {
            let _ = core::transport::storage::mtp::ObjectInfo::decode(data);
        }

        "core-irda-discovery" => {
            let _ = core::irda::link::decode_discovery(data, [a, b, c, 1]);
        }
        "core-irda-ua" => {
            let _ = core::irda::link::validate_ua(data, [a, b, c, 1], [c, b, a, 2], a);
        }
        "core-irda-sir" => {
            let mut decoder = core::irda::SirDecoder::new(maximum.clamp(2, 65535)).unwrap();
            for byte in data {
                let _ = decoder.push(*byte);
            }
            if data.len() >= 2 && data.len() <= 65535 {
                let encoded = core::irda::encode(data, a).unwrap();
                let mut decoder = core::irda::SirDecoder::new(data.len()).unwrap();
                let frames: Vec<_> = encoded
                    .into_iter()
                    .filter_map(|byte| decoder.push(byte).transpose())
                    .collect();
                assert_eq!(frames, vec![Ok(data.to_vec())]);
            }
        }
        "core-cobs" => {
            let _ = core::cobs::decode(data, maximum);
            let encoded = core::cobs::encode(data);
            assert_eq!(core::cobs::decode(&encoded, data.len()).unwrap(), data);
        }
        "core-slip" => {
            let mut decoder = core::slip::SlipDecoder::new(maximum);
            for byte in data {
                let _ = decoder.push(*byte);
            }
            let mut encoded = Vec::new();
            core::slip::encode(data, &mut encoded);
            let mut decoder = core::slip::SlipDecoder::new(data.len());
            let frames: Vec<_> = encoded
                .into_iter()
                .filter_map(|byte| decoder.push(byte).transpose())
                .collect();
            assert_eq!(frames, vec![Ok(data.to_vec())]);
        }
        "core-xmodem32" => {
            let _ = core::frame::decode_xmodem32(data, a, maximum);
            let encoded = core::frame::encode_xmodem32(a, data, data.len()).unwrap();
            assert_eq!(
                core::frame::decode_xmodem32(&encoded, a, data.len()).unwrap(),
                data
            );
        }
        "atomics-response" => {
            let _ = protocol::atomics_cobalt::decode_response(data);
        }
        "atomics-version" => {
            let _ = protocol::atomics_cobalt::decode_version(data);
        }
        "cressi-goa" => {
            let _ = protocol::cressi_goa::decode(data);
        }
        "cressi-leonardo" => {
            let _ = protocol::cressi_leonardo::decode_read(data, maximum);
        }
        "deepblu-cosmiq" => {
            let _ = protocol::deepblu_cosmiq::packet::decode(data, a);
        }
        "deepsix-excursion" => {
            let _ = protocol::deepsix_excursion::decode_frame(data, a, b, c);
        }
        "divesystem-frame" => {
            let _ = protocol::divesystem_idive::packet::decode(data);
        }
        "divesystem-reply" => {
            let _ = protocol::divesystem_idive::packet::reply(data, a, maximum);
        }
        "garmin-multilink" => multilink::exercise(data, a, c),
        "garmin-gfdi" => {
            let _ = protocol::garmin_descent::decode_message(data, maximum);
        }
        "halcyon-symbios" => {
            let _ = protocol::halcyon_symbios::decode_response(data, a);
        }
        "liquivision-lynx" => {
            let _ = protocol::liquivision_lynx::decode_reply(data, maximum);
        }
        "mares-response" => {
            let _ = protocol::mares_nemo_puck_darwin::decode_response(data, maximum);
        }
        "mares-push" => {
            let _ = protocol::mares_nemo_puck_darwin::decode_push(data);
        }
        "mclean-extreme" => {
            let _ = protocol::mclean_extreme::decode(data, a);
        }
        "pelagic-i330r" => {
            let _ = protocol::pelagic_i330r::decode_packet(data, a);
        }
        "pelagic-blocks" => {
            let _ = protocol::pelagic_veo250::decode_blocks(
                data,
                maximum,
                usize::from(b),
                c & 1 != 0,
                if c & 2 != 0 { Some(a) } else { None },
            );
        }
        "seac-screen" => {
            let _ =
                protocol::seac_screen::decode_response(data, u16::from_be_bytes([a, b]), maximum);
        }
        "sporasub-sp2" => {
            let _ = protocol::sporasub_sp2::packet::decode(data, a, maximum);
        }
        "solar-link" => {
            let _ = protocol::tusa_dc_solar_link::decode(data, maximum);
        }
        "uwatec-aladin" => {
            let _ = protocol::uwatec_aladin_memomouse::decode_image(data);
        }
        "zeagle-n2ition3" => {
            let _ = protocol::zeagle_n2ition3::decode(data);
        }
        _ => panic!("unknown framing target"),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_frame_accepts_bounded_arbitrary_inputs() {
        for input in [
            vec![0; 3],
            vec![0; 1024],
            vec![255; 1024],
            (0..=255).collect(),
        ] {
            exercise_all_frames(&input);
        }
    }
}
