use crate::parse::bits::split_annex_b;
use crate::parse::{h264, hevc, vp9};
use crate::{Codec, Error, Layer};

const H264_SPS: u8 = 7;
const HEVC_SPS: u8 = 33;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamFormat {
    pub is_420: bool,
    pub luma_depth: u32,
    pub chroma_depth: u32,
}

pub fn stream_format(codec: &Codec, data: &[u8]) -> Option<StreamFormat> {
    match codec {
        Codec::H264 => split_annex_b(data)
            .into_iter()
            .filter(|nal| nal.first().is_some_and(|h| h & 0x1f == H264_SPS))
            .find_map(h264::parse_sps)
            .map(|sps| StreamFormat {
                is_420: sps.chroma_format_idc == 1,
                luma_depth: sps.bit_depth_luma,
                chroma_depth: sps.bit_depth_chroma,
            }),
        Codec::Hevc => split_annex_b(data)
            .into_iter()
            .filter(|nal| nal.len() > 2 && hevc::nal_type(nal) == HEVC_SPS)
            .find_map(hevc::parse_sps)
            .map(|sps| StreamFormat {
                is_420: sps.chroma_format_idc == 1,
                luma_depth: sps.bit_depth_luma,
                chroma_depth: sps.bit_depth_chroma,
            }),
        Codec::Vp9 => vp9::parse_frame_header(data, &mut vp9::Persistent::default())
            .filter(|h| h.show_existing.is_none() && h.frame_type == vp9::KEY_FRAME)
            .map(|h| StreamFormat {
                is_420: h.subsampling == (1, 1),
                luma_depth: h.bit_depth,
                chroma_depth: h.bit_depth,
            }),
        _ => None,
    }
}

pub fn check_stream(codec: &Codec, opened_depth: u32, data: &[u8]) -> Option<Result<(), Error>> {
    stream_format(codec, data).map(|format| check_format(codec, opened_depth, format))
}

fn check_format(codec: &Codec, opened_depth: u32, format: StreamFormat) -> Result<(), Error> {
    let refuse = |message: String| Err(Error::unsupported(Layer::Backend, message));
    if !format.is_420 {
        return refuse(format!(
            "the {codec} stream is not 4:2:0, the only chroma format decoded"
        ));
    }
    if (format.luma_depth, format.chroma_depth) != (opened_depth, opened_depth) {
        return refuse(format!(
            "the {codec} stream has {} bit luma and {} bit chroma, the decoder was opened for {opened_depth} bit",
            format.luma_depth, format.chroma_depth
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorKind;

    const HEVC_8: &[u8] = include_bytes!("../../tests/fixtures/hevc_b.h265");
    const HEVC_10: &[u8] = include_bytes!("../../tests/fixtures/hevc_10.h265");
    const HEVC_444: &[u8] = include_bytes!("../../tests/fixtures/hevc_444.h265");
    const H264_8: &[u8] = include_bytes!("../../tests/fixtures/nvidia/h264.h264");
    const H264_422: &[u8] = include_bytes!("../../tests/fixtures/h264_422.h264");
    const VP9_8: &[u8] = include_bytes!("../../tests/fixtures/vp9_alt.ivf");
    const VP9_10: &[u8] = include_bytes!("../../tests/fixtures/vp9_10.ivf");
    const VP9_444: &[u8] = include_bytes!("../../tests/fixtures/vp9_444.ivf");
    const IVF_HEADERS: usize = 32 + 12;

    fn cases() -> [(Codec, &'static [u8], bool, u32); 8] {
        [
            (Codec::H264, H264_8, true, 8),
            (Codec::H264, H264_422, false, 8),
            (Codec::Hevc, HEVC_8, true, 8),
            (Codec::Hevc, HEVC_10, true, 10),
            (Codec::Hevc, HEVC_444, false, 8),
            (Codec::Vp9, &VP9_8[IVF_HEADERS..], true, 8),
            (Codec::Vp9, &VP9_10[IVF_HEADERS..], true, 10),
            (Codec::Vp9, &VP9_444[IVF_HEADERS..], false, 8),
        ]
    }

    #[test]
    fn only_streams_of_the_opened_depth_and_420_are_accepted() {
        for (codec, data, is_420, depth) in cases() {
            for opened in [8, 10] {
                let checked = check_stream(&codec, opened, data).expect("a sequence header");
                if is_420 && opened == depth {
                    assert!(checked.is_ok(), "{codec} {depth} bit: {checked:?}");
                } else {
                    let e = checked.expect_err("a stream the decoder cannot take");
                    assert_eq!(e.kind, ErrorKind::Unsupported, "{codec} {depth} bit");
                }
            }
        }
    }

    #[test]
    fn chunks_without_a_sequence_header_give_no_verdict() {
        for codec in [Codec::H264, Codec::Hevc, Codec::Vp9, Codec::Av1] {
            assert!(check_stream(&codec, 8, &[]).is_none());
            assert!(check_stream(&codec, 8, &[0, 0, 1, 0x02, 0x01, 0xff]).is_none());
        }
    }
}
