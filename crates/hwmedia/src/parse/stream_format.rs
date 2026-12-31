use crate::parse::bits::split_annex_b;
use crate::parse::{av1, h264, hevc, vp9};
use crate::{ChromaFormat, Codec, Error, Layer};

const H264_SPS: u8 = 7;
const HEVC_SPS: u8 = 33;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamFormat {
    pub chroma: ChromaFormat,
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
                chroma: chroma_of_idc(sps.chroma_format_idc),
                luma_depth: sps.bit_depth_luma,
                chroma_depth: sps.bit_depth_chroma,
            }),
        Codec::Hevc => split_annex_b(data)
            .into_iter()
            .filter(|nal| nal.len() > 2 && hevc::nal_type(nal) == HEVC_SPS)
            .find_map(hevc::parse_sps)
            .map(|sps| StreamFormat {
                chroma: chroma_of_idc(sps.chroma_format_idc),
                luma_depth: sps.bit_depth_luma,
                chroma_depth: sps.bit_depth_chroma,
            }),
        Codec::Vp9 => vp9::parse_frame_header(data, &mut vp9::Persistent::default())
            .filter(|h| h.show_existing.is_none() && h.frame_type == vp9::KEY_FRAME)
            .map(|h| StreamFormat {
                chroma: chroma_of_subsampling(h.subsampling),
                luma_depth: h.bit_depth,
                chroma_depth: h.bit_depth,
            }),
        Codec::Av1 => av1::split_obus(data)?
            .into_iter()
            .filter(|obu| obu.kind == av1::OBU_SEQUENCE_HEADER)
            .find_map(|obu| av1::parse_sequence_header(obu.payload))
            .map(|s| StreamFormat {
                chroma: if s.mono_chrome {
                    ChromaFormat::Mono
                } else {
                    chroma_of_subsampling((s.subsampling_x, s.subsampling_y))
                },
                luma_depth: u32::from(s.bit_depth),
                chroma_depth: u32::from(s.bit_depth),
            }),
        Codec::ProRes => prores_chroma(data).map(|chroma| StreamFormat {
            chroma,
            luma_depth: 10,
            chroma_depth: 10,
        }),
        _ => None,
    }
}

fn chroma_of_idc(idc: u32) -> ChromaFormat {
    match idc {
        0 => ChromaFormat::Mono,
        1 => ChromaFormat::Yuv420,
        2 => ChromaFormat::Yuv422,
        _ => ChromaFormat::Yuv444,
    }
}

fn chroma_of_subsampling<T: Into<u32>>((x, y): (T, T)) -> ChromaFormat {
    match (x.into(), y.into()) {
        (1, 1) => ChromaFormat::Yuv420,
        (1, _) => ChromaFormat::Yuv422,
        _ => ChromaFormat::Yuv444,
    }
}

fn prores_chroma(data: &[u8]) -> Option<ChromaFormat> {
    if data.get(4..8)? != b"icpf" {
        return None;
    }
    match data.get(20)? >> 6 {
        2 => Some(ChromaFormat::Yuv422),
        3 => Some(ChromaFormat::Yuv444),
        _ => None,
    }
}

pub fn decoded_chroma(codec: &Codec) -> ChromaFormat {
    match codec {
        Codec::ProRes => ChromaFormat::Yuv422,
        _ => ChromaFormat::Yuv420,
    }
}

pub fn check_stream(codec: &Codec, opened_depth: u32, data: &[u8]) -> Option<Result<(), Error>> {
    stream_format(codec, data).map(|format| check_format(codec, opened_depth, format))
}

pub fn check_chroma(codec: &Codec, data: &[u8]) -> Result<(), Error> {
    match stream_format(codec, data) {
        Some(format) if format.chroma != ChromaFormat::Mono => chroma_fit(codec, format),
        _ => Ok(()),
    }
}

fn chroma_fit(codec: &Codec, format: StreamFormat) -> Result<(), Error> {
    let decoded = decoded_chroma(codec);
    if format.chroma == decoded {
        return Ok(());
    }
    Err(Error::unsupported(
        Layer::Backend,
        format!(
            "the {codec} stream is {:?}, only {decoded:?} is decoded",
            format.chroma
        ),
    ))
}

fn check_format(codec: &Codec, opened_depth: u32, format: StreamFormat) -> Result<(), Error> {
    let refuse = |message: String| Err(Error::unsupported(Layer::Backend, message));
    chroma_fit(codec, format)?;
    if *codec != Codec::ProRes
        && (format.luma_depth, format.chroma_depth) != (opened_depth, opened_depth)
    {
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
    const HEVC_422: &[u8] = include_bytes!("../../tests/fixtures/hevc_422.h265");
    const AV1_8: &[u8] = include_bytes!("../../tests/fixtures/av1_8.ivf");
    const AV1_10: &[u8] = include_bytes!("../../tests/fixtures/av1_10.ivf");
    const AV1_444: &[u8] = include_bytes!("../../tests/fixtures/av1_444.ivf");
    const PRORES_422: &[u8] = include_bytes!("../../tests/fixtures/f1.prores");
    const PRORES_444: &[u8] = include_bytes!("../../tests/fixtures/prores_4444.prores");
    const IVF_HEADERS: usize = 32 + 12;

    fn cases() -> [(Codec, &'static [u8], bool, u32); 14] {
        [
            (Codec::Hevc, HEVC_422, false, 8),
            (Codec::Av1, &AV1_8[IVF_HEADERS..], true, 8),
            (Codec::Av1, &AV1_10[IVF_HEADERS..], true, 10),
            (Codec::Av1, &AV1_444[IVF_HEADERS..], false, 8),
            (Codec::ProRes, PRORES_422, true, 10),
            (Codec::ProRes, PRORES_444, false, 10),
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
    fn only_streams_of_the_opened_depth_and_decoded_chroma_are_accepted() {
        for (codec, data, decodable, depth) in cases() {
            for opened in [8, 10] {
                let checked = check_stream(&codec, opened, data).expect("a sequence header");
                if decodable && (opened == depth || codec == Codec::ProRes) {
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
