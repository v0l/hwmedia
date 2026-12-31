#![allow(dead_code)]

use hwmedia::{Chunk, Codec};

pub const WIDTH: u32 = 320;
pub const HEIGHT: u32 = 240;
pub const FRAME_US: i64 = 33_333;

const H264: &[u8] = include_bytes!("../fixtures/nvidia/h264.h264");
const HEVC: &[u8] = include_bytes!("../fixtures/nvidia/hevc.h265");
const AV1: &[u8] = include_bytes!("../fixtures/nvidia/av1.ivf");
const VP9: &[u8] = include_bytes!("../fixtures/vp9_alt.ivf");
const H264_CRC: &str = include_str!("../fixtures/nvidia/h264.crc");
const HEVC_CRC: &str = include_str!("../fixtures/nvidia/hevc.crc");
const AV1_CRC: &str = include_str!("../fixtures/nvidia/av1.crc");

pub fn chunks(codec: &Codec) -> Vec<Chunk> {
    match codec {
        Codec::H264 => annex_b_units(H264, |header| header & 0x1f == 9, 1),
        Codec::Hevc => annex_b_units(HEVC, |header| (header >> 1) & 0x3f == 35, 2),
        Codec::Av1 => ivf_units(AV1),
        Codec::Vp9 => ivf_units(VP9),
        other => panic!("no fixture for {other}"),
    }
}

pub fn reference_adler32(codec: &Codec) -> Vec<u32> {
    let text = match codec {
        Codec::H264 => H264_CRC,
        Codec::Hevc => HEVC_CRC,
        Codec::Av1 => AV1_CRC,
        other => panic!("no fixture for {other}"),
    };
    parse_framecrc(text)
}

pub fn parse_framecrc(text: &str) -> Vec<u32> {
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| {
            let last = l.rsplit(',').next().unwrap().trim();
            u32::from_str_radix(last.trim_start_matches("0x"), 16).unwrap()
        })
        .collect()
}

pub fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (0u32, 0u32);
    for byte in data {
        a = (a + u32::from(*byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    (b << 16) | a
}

pub fn annex_b_units(
    stream: &[u8],
    is_delimiter: impl Fn(u8) -> bool,
    header_len: usize,
) -> Vec<Chunk> {
    let mut starts = Vec::new();
    let mut at = 0;
    while at + 3 + header_len <= stream.len() {
        if stream[at..at + 3] == [0, 0, 1] {
            let begin = if at > 0 && stream[at - 1] == 0 {
                at - 1
            } else {
                at
            };
            if is_delimiter(stream[at + 3]) {
                starts.push(begin);
            }
            at += 3;
        } else {
            at += 1;
        }
    }
    let mut out = Vec::new();
    for (n, start) in starts.iter().enumerate() {
        let end = starts.get(n + 1).copied().unwrap_or(stream.len());
        out.push(Chunk::new(
            stream[*start..end].to_vec(),
            n as i64 * FRAME_US,
            n % 5 == 0,
        ));
    }
    out
}

pub fn hevc_units(stream: &[u8], step_us: i64) -> Vec<Chunk> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= stream.len() {
        if stream[i..i + 3] == [0, 0, 1] {
            starts.push(i);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut units: Vec<(Vec<u8>, bool)> = Vec::new();
    let mut current: Vec<u8> = Vec::new();
    let mut key = false;
    let mut has_slice = false;
    for (n, &s) in starts.iter().enumerate() {
        let end = starts.get(n + 1).copied().unwrap_or(stream.len());
        let nal = &stream[s + 3..end];
        let kind = (nal[0] >> 1) & 0x3f;
        let is_slice = kind <= 21;
        let first_slice = is_slice && nal[2] & 0x80 != 0;
        if has_slice && (first_slice || (32..=40).contains(&kind)) {
            units.push((std::mem::take(&mut current), key));
            has_slice = false;
            key = false;
        }
        if is_slice {
            has_slice = true;
            key |= (16..=21).contains(&kind);
        }
        current.extend_from_slice(&[0, 0, 0, 1]);
        current.extend_from_slice(nal);
    }
    if has_slice {
        units.push((current, key));
    }
    units
        .into_iter()
        .enumerate()
        .map(|(n, (data, key))| Chunk::new(data, n as i64 * step_us, key))
        .collect()
}

pub fn ivf_units(ivf: &[u8]) -> Vec<Chunk> {
    let mut at = 32;
    let mut out = Vec::new();
    while at + 12 <= ivf.len() {
        let size = u32::from_le_bytes(ivf[at..at + 4].try_into().unwrap()) as usize;
        let n = out.len();
        out.push(Chunk::new(
            ivf[at + 12..at + 12 + size].to_vec(),
            n as i64 * FRAME_US,
            n % 5 == 0,
        ));
        at += 12 + size;
    }
    out
}
