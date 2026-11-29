//! Synthetic headers shared by OSTC family integration tests.
#![allow(dead_code)]
pub(crate) fn u24(data: &mut [u8], at: usize, n: usize) {
    data[at..at + 3].copy_from_slice(&(n as u32).to_le_bytes()[..3]);
}
pub(crate) fn modern(version: u8, ostc4: bool) -> Vec<u8> {
    let mut data = vec![0; 256];
    data[..2].copy_from_slice(&[0xfa, 0xfa]);
    data[8] = version;
    data[12..17].copy_from_slice(&[26, 11, 29, 12, 34]);
    data[17..19].copy_from_slice(&3000u16.to_le_bytes());
    data[19..22].copy_from_slice(&[2, 0, 3]);
    data[22..24].copy_from_slice(&(-50i16).to_le_bytes());
    data[24..26].copy_from_slice(&1013u16.to_le_bytes());
    data[28..32].copy_from_slice(&[21, 0, 0, 1]);
    data[48..50].copy_from_slice(if ostc4 { &[0x10, 0x09] } else { &[3, 94] });
    data[52] = 10;
    data[73..75].copy_from_slice(&1500u16.to_le_bytes());
    data[75..77].copy_from_slice(&125u16.to_le_bytes());
    data[77] = 30;
    data[78] = 80;
    data[79] = 1;
    data[80] = 42;
    data[243] = 3;
    data[254..].copy_from_slice(&[0xfb, 0xfb]);
    let mut profile = vec![0, 0, 0, 10, 1, 1, 2, 1, 100, 0, 2, 0, 160, 0xfd, 0xfd];
    let length = profile.len() + 3;
    u24(&mut data, 9, length);
    let own = if ostc4 { profile.len() } else { length };
    u24(&mut profile, 0, own);
    data.extend(profile);
    data
}
pub(crate) fn compact(full: &[u8]) -> Vec<u8> {
    let mut c = vec![0; 16];
    c[..3].copy_from_slice(&full[9..12]);
    c[3..13].copy_from_slice(&full[12..22]);
    c[13..15].copy_from_slice(&full[80..82]);
    c[15] = full[8];
    c
}
pub(crate) fn legacy(version: u8) -> Vec<u8> {
    let size = if version == 0x20 {
        47
    } else if version == 0x21 {
        57
    } else {
        256
    };
    let mut data = vec![0; size];
    data[..2].copy_from_slice(&[0xfa, 0xfa]);
    data[if version == 0x22 { 8 } else { 2 }] = version;
    let at = if version == 0x22 { 9 } else { 3 };
    data[at..at + 5].copy_from_slice(&[11, 29, 26, 12, 34]);
    let base = if version == 0x22 { 14 } else { 8 };
    data[base..base + 2].copy_from_slice(&3000u16.to_le_bytes());
    data[base + 2..base + 5].copy_from_slice(&[2, 0, 3]);
    data[base + 5..base + 7].copy_from_slice(&(-50i16).to_le_bytes());
    data[base + 7..base + 9].copy_from_slice(&1013u16.to_le_bytes());
    if version == 0x22 {
        for at in [25, 27, 29] {
            data[at] = 21;
        }
        data[51] = 1;
        data[52] = 42;
        data[254..].copy_from_slice(&[0xfb, 0xfb]);
    } else {
        for slot in 0..5 {
            data[19 + 2 * slot] = 21;
        }
        if version == 0x21 {
            data[51] = 4;
            data[53] = 31;
            data[55..57].copy_from_slice(&[0xfb, 0xfb]);
        }
    }
    data[31] = 1;
    data[32] = 2;
    data[33] = 94;
    data[36] = 10;
    data[38] = 0x21;
    data[43] = 100;
    if version != 0x20 {
        data[45..47].copy_from_slice(&1500u16.to_le_bytes());
        data[47..49].copy_from_slice(&125u16.to_le_bytes());
        data[49] = 30;
        data[50] = 80;
    }
    data.extend([100, 0, 2, 0, 160, 0xfd, 0xfd]);
    data
}
