use crate::parse::bits::split_annex_b;
use crate::parse::{h264, hevc};
use crate::Codec;

pub const H264_SPS: u8 = 7;
pub const HEVC_SPS: u8 = 33;

pub fn picture_size_of_set(codec: &Codec, nal: &[u8]) -> Option<(u32, u32)> {
    let size = match codec {
        Codec::H264 if nal.first()? & 0x1f == H264_SPS => h264::parse_sps(nal)?.display_size(),
        Codec::Hevc if hevc::nal_type(nal) == HEVC_SPS => hevc::parse_sps(nal)?.display_size(),
        _ => return None,
    };
    (size.0 > 0 && size.1 > 0).then_some(size)
}

pub fn picture_size(codec: &Codec, annex_b: &[u8]) -> Option<(u32, u32)> {
    split_annex_b(annex_b)
        .into_iter()
        .find_map(|nal| picture_size_of_set(codec, nal))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIVE_1080P_SPS: [u8; 31] = [
        0x67, 0x64, 0x00, 0x29, 0xac, 0xd9, 0x40, 0x78, 0x02, 0x27, 0xe5, 0xff, 0xc2, 0x68, 0xc2,
        0x68, 0x84, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03, 0x00, 0x78, 0x3c, 0x60, 0xc6,
        0x58,
    ];

    fn stream(sets: &[&[u8]]) -> Vec<u8> {
        let mut out = Vec::new();
        for (n, set) in sets.iter().enumerate() {
            out.extend_from_slice(if n % 2 == 0 {
                &[0, 0, 0, 1][..]
            } else {
                &[0, 0, 1][..]
            });
            out.extend_from_slice(set);
        }
        out
    }

    #[test]
    fn the_size_of_a_recorded_live_stream_is_read_from_its_parameter_set() {
        assert_eq!(
            picture_size_of_set(&Codec::H264, &LIVE_1080P_SPS),
            Some((1920, 1080))
        );
        let access_unit = stream(&[&[0x09, 0xf0], &LIVE_1080P_SPS, &[0x68, 0xeb, 0xe3, 0xcb]]);
        assert_eq!(picture_size(&Codec::H264, &access_unit), Some((1920, 1080)));
    }

    #[test]
    fn data_with_no_parameter_set_or_a_cut_one_gives_no_size() {
        let no_set = stream(&[&[0x09, 0xf0], &[0x41, 0x9a, 0x21]]);
        assert_eq!(picture_size(&Codec::H264, &no_set), None);
        for cut in 1..12 {
            assert_eq!(
                picture_size_of_set(&Codec::H264, &LIVE_1080P_SPS[..cut]),
                None,
                "{cut} bytes"
            );
        }
        assert_eq!(picture_size(&Codec::H264, &[]), None);
        assert_eq!(picture_size_of_set(&Codec::Vp9, &LIVE_1080P_SPS), None);
        assert_eq!(picture_size_of_set(&Codec::Hevc, &LIVE_1080P_SPS), None);
    }

    #[test]
    fn a_set_is_found_after_either_start_code_length() {
        for lead in [&[0, 0, 1][..], &[0, 0, 0, 1][..]] {
            let mut data = vec![0, 0, 1, 0x09, 0xf0];
            data.extend_from_slice(lead);
            data.extend_from_slice(&LIVE_1080P_SPS);
            assert_eq!(picture_size(&Codec::H264, &data), Some((1920, 1080)));
        }
    }
}
