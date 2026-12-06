use hwmedia_core::{
    AudioDecoderConfig, AudioEncoderConfig, Codec, Error, Layer, Packaging, Result, SideData,
    VideoDecoderConfig, VideoEncoderConfig,
};

pub fn mime_type(codec: &Codec) -> Option<&'static str> {
    Some(match codec {
        Codec::Jpeg => "image/jpeg",
        Codec::Png => "image/png",
        Codec::Webp => "image/webp",
        Codec::Avif => "image/avif",
        Codec::Heic => "image/heic",
        _ => return None,
    })
}

fn strip_start_code(nal: &[u8]) -> &[u8] {
    if nal.starts_with(&[0, 0, 0, 1]) {
        &nal[4..]
    } else if nal.starts_with(&[0, 0, 1]) {
        &nal[3..]
    } else {
        nal
    }
}

fn h264_sets(side_data: &[SideData]) -> (Vec<&[u8]>, Vec<&[u8]>) {
    let mut sps = Vec::new();
    let mut pps = Vec::new();
    for item in side_data {
        if let SideData::ParameterSets(sets) = item {
            for set in sets {
                let nal = strip_start_code(set);
                match nal.first().map(|b| b & 0x1f) {
                    Some(7) => sps.push(nal),
                    Some(8) => pps.push(nal),
                    _ => {}
                }
            }
        }
    }
    (sps, pps)
}

pub fn avcc_from_parameter_sets(side_data: &[SideData]) -> Option<Vec<u8>> {
    let (sps, pps) = h264_sets(side_data);
    let first = sps.first()?;
    if first.len() < 4 || pps.is_empty() {
        return None;
    }
    let mut out = vec![
        1,
        first[1],
        first[2],
        first[3],
        0xff,
        0xe0 | sps.len() as u8,
    ];
    for set in &sps {
        out.extend_from_slice(&(set.len() as u16).to_be_bytes());
        out.extend_from_slice(set);
    }
    out.push(pps.len() as u8);
    for set in &pps {
        out.extend_from_slice(&(set.len() as u16).to_be_bytes());
        out.extend_from_slice(set);
    }
    Some(out)
}

fn raw_description(side_data: &[SideData]) -> Option<Vec<u8>> {
    side_data.iter().find_map(|s| match s {
        SideData::Raw(bytes)
        | SideData::SequenceHeader(bytes)
        | SideData::AudioSpecificConfig(bytes) => Some(bytes.clone()),
        _ => None,
    })
}

pub fn video_description(
    codec: &Codec,
    packaging: Packaging,
    side_data: &[SideData],
) -> Option<Vec<u8>> {
    if let Some(raw) = side_data.iter().find_map(|s| match s {
        SideData::Raw(bytes) => Some(bytes.clone()),
        _ => None,
    }) {
        return Some(raw);
    }
    match codec {
        Codec::H264 if packaging == Packaging::LengthPrefixed => {
            avcc_from_parameter_sets(side_data)
        }
        Codec::Av1 => raw_description(side_data),
        _ => None,
    }
}

pub fn audio_description(side_data: &[SideData]) -> Option<Vec<u8>> {
    raw_description(side_data)
}

fn h264_level_for(width: u32, height: u32) -> u32 {
    let macroblocks = width.div_ceil(16) * height.div_ceil(16);
    match macroblocks {
        0..=1620 => 31,
        1621..=8192 => 40,
        8193..=36864 => 51,
        _ => 62,
    }
}

fn h264_string(
    profile: Option<u32>,
    level: Option<u32>,
    width: u32,
    height: u32,
    side_data: &[SideData],
) -> String {
    let (sps, _) = h264_sets(side_data);
    if let Some(first) = sps.first() {
        if first.len() >= 4 {
            return format!("avc1.{:02x}{:02x}{:02x}", first[1], first[2], first[3]);
        }
    }
    let profile = profile.unwrap_or(100);
    let level = level.unwrap_or_else(|| h264_level_for(width, height));
    let constraints = if profile == 66 { 0xc0 } else { 0x00 };
    format!("avc1.{profile:02x}{constraints:02x}{level:02x}")
}

fn hevc_string(profile: Option<u32>, level: Option<u32>, bit_depth: u8) -> String {
    let profile = profile.unwrap_or(if bit_depth > 8 { 2 } else { 1 });
    let level = level.unwrap_or(120);
    format!("hvc1.{profile}.6.L{level}.B0")
}

fn av1_string(profile: Option<u32>, level: Option<u32>, bit_depth: u8) -> String {
    let profile = profile.unwrap_or(0);
    let level = level.unwrap_or(8);
    let depth = if bit_depth == 0 { 8 } else { bit_depth };
    format!("av01.{profile}.{level:02}M.{depth:02}")
}

fn vp9_string(profile: Option<u32>, level: Option<u32>, bit_depth: u8) -> String {
    let profile = profile.unwrap_or(if bit_depth > 8 { 2 } else { 0 });
    let level = level.unwrap_or(10);
    let depth = if bit_depth == 0 { 8 } else { bit_depth };
    format!("vp09.{profile:02}.{level:02}.{depth:02}")
}

#[allow(clippy::too_many_arguments)]
pub fn video_codec_string(
    codec: &Codec,
    profile: Option<u32>,
    level: Option<u32>,
    bit_depth: u8,
    width: u32,
    height: u32,
    side_data: &[SideData],
) -> Result<String> {
    Ok(match codec {
        Codec::H264 => h264_string(profile, level, width, height, side_data),
        Codec::Hevc => hevc_string(profile, level, bit_depth),
        Codec::Av1 => av1_string(profile, level, bit_depth),
        Codec::Vp9 => vp9_string(profile, level, bit_depth),
        Codec::Vp8 => "vp8".to_string(),
        Codec::Other(name) if !name.is_empty() => name.clone(),
        other => {
            return Err(Error::unsupported(
                Layer::Backend,
                format!("{other} has no WebCodecs video codec string"),
            ))
        }
    })
}

pub fn audio_codec_string(codec: &Codec) -> Result<String> {
    Ok(match codec {
        Codec::Aac => "mp4a.40.2".to_string(),
        Codec::Opus => "opus".to_string(),
        Codec::Flac => "flac".to_string(),
        Codec::Mp3 => "mp3".to_string(),
        Codec::Alac => "alac".to_string(),
        Codec::Other(name) if !name.is_empty() => name.clone(),
        other => {
            return Err(Error::unsupported(
                Layer::Backend,
                format!("{other} has no WebCodecs audio codec string"),
            ))
        }
    })
}

pub fn video_decoder_string(config: &VideoDecoderConfig) -> Result<String> {
    video_codec_string(
        &config.codec,
        config.profile,
        config.level,
        config.bit_depth,
        config.width,
        config.height,
        &config.side_data,
    )
}

pub fn video_encoder_string(config: &VideoEncoderConfig) -> Result<String> {
    video_codec_string(
        &config.codec,
        config.profile,
        config.level,
        config.bit_depth,
        config.width,
        config.height,
        &[],
    )
}

pub fn audio_decoder_string(config: &AudioDecoderConfig) -> Result<String> {
    audio_codec_string(&config.codec)
}

pub fn audio_encoder_string(config: &AudioEncoderConfig) -> Result<String> {
    audio_codec_string(&config.codec)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPS: [u8; 8] = [0x67, 0x64, 0x00, 0x1f, 0xac, 0xd9, 0x40, 0x50];
    const PPS: [u8; 4] = [0x68, 0xee, 0x3c, 0x80];

    fn sets(with_start_codes: bool) -> Vec<SideData> {
        let wrap = |nal: &[u8]| {
            if with_start_codes {
                let mut v = vec![0, 0, 0, 1];
                v.extend_from_slice(nal);
                v
            } else {
                nal.to_vec()
            }
        };
        vec![SideData::ParameterSets(vec![wrap(&SPS), wrap(&PPS)])]
    }

    #[test]
    fn avcc_has_profile_and_both_sets() {
        for start_codes in [false, true] {
            let avcc = avcc_from_parameter_sets(&sets(start_codes)).unwrap();
            assert_eq!(&avcc[..6], &[1, 0x64, 0x00, 0x1f, 0xff, 0xe1]);
            assert_eq!(&avcc[6..8], &[0, 8]);
            assert_eq!(&avcc[8..16], &SPS);
            assert_eq!(avcc[16], 1);
            assert_eq!(&avcc[17..19], &[0, 4]);
            assert_eq!(&avcc[19..], &PPS);
        }
    }

    #[test]
    fn avcc_needs_both_sets() {
        let only_sps = vec![SideData::ParameterSets(vec![SPS.to_vec()])];
        assert!(avcc_from_parameter_sets(&only_sps).is_none());
        assert!(avcc_from_parameter_sets(&[]).is_none());
    }

    #[test]
    fn h264_string_comes_from_the_sps_first() {
        let s = video_codec_string(&Codec::H264, Some(66), None, 8, 640, 360, &sets(false));
        assert_eq!(s.unwrap(), "avc1.64001f");
    }

    #[test]
    fn h264_string_defaults_follow_size() {
        let s = |w, h| video_codec_string(&Codec::H264, None, None, 8, w, h, &[]).unwrap();
        assert_eq!(s(640, 360), "avc1.64001f");
        assert_eq!(s(1920, 1080), "avc1.640028");
        assert_eq!(s(3840, 2160), "avc1.640033");
        let baseline = video_codec_string(&Codec::H264, Some(66), Some(30), 8, 1, 1, &[]);
        assert_eq!(baseline.unwrap(), "avc1.42c01e");
    }

    #[test]
    fn other_video_strings() {
        let s = |c: Codec, d| video_codec_string(&c, None, None, d, 1280, 720, &[]).unwrap();
        assert_eq!(s(Codec::Vp8, 8), "vp8");
        assert_eq!(s(Codec::Vp9, 8), "vp09.00.10.08");
        assert_eq!(s(Codec::Vp9, 10), "vp09.02.10.10");
        assert_eq!(s(Codec::Av1, 8), "av01.0.08M.08");
        assert_eq!(s(Codec::Hevc, 8), "hvc1.1.6.L120.B0");
        assert_eq!(s(Codec::Hevc, 10), "hvc1.2.6.L120.B0");
    }

    #[test]
    fn unknown_codecs_are_refused() {
        assert!(video_codec_string(&Codec::ProRes, None, None, 8, 1, 1, &[]).is_err());
        assert!(audio_codec_string(&Codec::Jpeg).is_err());
        assert_eq!(audio_codec_string(&Codec::Aac).unwrap(), "mp4a.40.2");
        assert_eq!(audio_codec_string(&Codec::Opus).unwrap(), "opus");
    }

    #[test]
    fn description_rules() {
        let annexb = video_description(&Codec::H264, Packaging::AnnexB, &sets(false));
        assert!(annexb.is_none());
        let avcc = video_description(&Codec::H264, Packaging::LengthPrefixed, &sets(false));
        assert!(avcc.is_some());
        let raw = vec![SideData::Raw(vec![9, 9])];
        let desc = video_description(&Codec::Hevc, Packaging::LengthPrefixed, &raw);
        assert_eq!(desc, Some(vec![9, 9]));
        let asc = audio_description(&[SideData::AudioSpecificConfig(vec![0x12, 0x10])]);
        assert_eq!(asc, Some(vec![0x12, 0x10]));
    }

    #[test]
    fn mime_types() {
        assert_eq!(mime_type(&Codec::Png), Some("image/png"));
        assert_eq!(mime_type(&Codec::H264), None);
    }
}
