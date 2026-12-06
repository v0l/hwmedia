use hwmedia_core::{
    Codec, ColorSpace, Implementation, Matrix, Primaries, Range, SampleFormat, Samples, Transfer,
};

use crate::ffi::Format;

pub const COLOR_PLANAR: i32 = 19;
pub const COLOR_SEMI_PLANAR: i32 = 21;
pub const PCM_16: i32 = 2;

pub fn mime(codec: &Codec) -> Option<&'static str> {
    Some(match codec {
        Codec::H264 => "video/avc",
        Codec::Hevc => "video/hevc",
        Codec::Vp8 => "video/x-vnd.on2.vp8",
        Codec::Vp9 => "video/x-vnd.on2.vp9",
        Codec::Av1 => "video/av01",
        Codec::Aac => "audio/mp4a-latm",
        Codec::Opus => "audio/opus",
        _ => return None,
    })
}

pub fn is_software_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("omx.google.")
        || lower.starts_with("c2.android.")
        || lower.starts_with("c2.google.")
        || lower.contains("goldfish")
        || lower.contains(".sw.")
        || lower.ends_with(".sw")
}

pub fn implementation_of(name: &str) -> Implementation {
    if is_software_name(name) {
        Implementation::NotHardware
    } else {
        Implementation::Hardware
    }
}

const AAC_RATES: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

pub fn aac_asc(sample_rate: u32, channels: u16) -> Vec<u8> {
    let index = AAC_RATES
        .iter()
        .position(|r| *r == sample_rate)
        .unwrap_or(4) as u16;
    let word = (2u16 << 11) | (index << 7) | ((channels.min(7)) << 3);
    word.to_be_bytes().to_vec()
}

pub fn opus_head(sample_rate: u32, channels: u16) -> Vec<u8> {
    let mut out = b"OpusHead".to_vec();
    out.push(1);
    out.push(channels as u8);
    out.extend_from_slice(&312u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&0i16.to_le_bytes());
    out.push(0);
    out
}

pub fn opus_pre_skip_ns(head: &[u8]) -> u64 {
    let skip = head
        .get(10..12)
        .map_or(312, |b| u64::from(u16::from_le_bytes([b[0], b[1]])));
    skip * 1_000_000_000 / 48_000
}

pub const OPUS_PREROLL_NS: u64 = 80_000_000;

pub fn color_of(format: &Format) -> ColorSpace {
    let matrix = match format.i32("color-standard") {
        Some(1) => Matrix::Bt709,
        Some(2) | Some(4) => Matrix::Bt601,
        Some(6) => Matrix::Bt2020,
        _ => Matrix::Unspecified,
    };
    let range = match format.i32("color-range") {
        Some(1) => Range::Full,
        Some(2) => Range::Limited,
        _ => Range::Unspecified,
    };
    let transfer = match format.i32("color-transfer") {
        Some(3) => Transfer::Bt709,
        Some(6) => Transfer::Pq,
        Some(7) => Transfer::Hlg,
        _ => Transfer::Unspecified,
    };
    let primaries = match matrix {
        Matrix::Bt709 => Primaries::Bt709,
        Matrix::Bt2020 => Primaries::Bt2020,
        _ => Primaries::Unspecified,
    };
    ColorSpace {
        primaries,
        transfer,
        matrix,
        range,
    }
}

pub fn pcm_to_i16(samples: &Samples) -> Vec<i16> {
    match samples {
        Samples::I16(v) => v.clone(),
        Samples::F32(v) => v
            .iter()
            .map(|s| (s.clamp(-1.0, 1.0) * 32767.0).round() as i16)
            .collect(),
    }
}

pub fn interleave<T: Copy>(planar: &[T], channels: usize) -> Vec<T> {
    let frames = planar.len() / channels.max(1);
    let mut out = Vec::with_capacity(planar.len());
    for n in 0..frames {
        for c in 0..channels {
            out.push(planar[c * frames + n]);
        }
    }
    out
}

pub fn deinterleave<T: Copy>(data: &[T], channels: usize) -> Vec<T> {
    let frames = data.len() / channels.max(1);
    let mut out = Vec::with_capacity(data.len());
    for c in 0..channels {
        for n in 0..frames {
            out.push(data[n * channels + c]);
        }
    }
    out
}

pub fn pcm_from_i16(data: &[u8], channels: usize, format: SampleFormat) -> Samples {
    let pcm: Vec<i16> = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b))
        .collect();
    match format {
        SampleFormat::I16Interleaved => Samples::I16(pcm),
        SampleFormat::I16Planar => Samples::I16(deinterleave(&pcm, channels)),
        SampleFormat::F32Interleaved => {
            Samples::F32(pcm.iter().map(|s| f32::from(*s) / 32768.0).collect())
        }
        SampleFormat::F32Planar => Samples::F32(deinterleave(
            &pcm.iter()
                .map(|s| f32::from(*s) / 32768.0)
                .collect::<Vec<_>>(),
            channels,
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asc_for_44100_stereo() {
        assert_eq!(aac_asc(44100, 2), vec![0x12, 0x10]);
    }

    #[test]
    fn google_codecs_are_software() {
        assert!(is_software_name("c2.android.avc.decoder"));
        assert!(is_software_name("OMX.google.aac.decoder"));
        assert!(is_software_name("c2.goldfish.h264.decoder"));
        assert!(!is_software_name("c2.qti.avc.decoder"));
        assert!(!is_software_name("OMX.qcom.video.decoder.avc"));
    }

    #[test]
    fn planar_round_trip() {
        let data = [1i16, 10, 2, 20, 3, 30];
        let planar = deinterleave(&data, 2);
        assert_eq!(planar, vec![1, 2, 3, 10, 20, 30]);
        assert_eq!(interleave(&planar, 2), data.to_vec());
    }

    #[test]
    fn opus_head_carries_pre_skip() {
        assert_eq!(opus_pre_skip_ns(&opus_head(48000, 2)), 6_500_000_000 / 1000);
    }
}
