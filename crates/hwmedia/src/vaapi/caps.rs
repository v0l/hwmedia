use crate::{
    ChromaFormat, Codec, CodecCaps, Direction, Implementation, Media, NativeKind, ProfileCaps,
    RateControl,
};

pub const PROFILE_H264_BASELINE: i32 = 5;
pub const PROFILE_JPEG_BASELINE: i32 = 12;
pub const PROFILE_H264_MAIN: i32 = 6;
pub const PROFILE_H264_HIGH: i32 = 7;
pub const PROFILE_H264_CONSTRAINED_BASELINE: i32 = 13;
pub const PROFILE_HEVC_MAIN: i32 = 17;
pub const PROFILE_HEVC_MAIN10: i32 = 18;
pub const PROFILE_VP9_0: i32 = 19;
pub const PROFILE_VP9_1: i32 = 20;
pub const PROFILE_VP9_2: i32 = 21;
pub const PROFILE_VP9_3: i32 = 22;
pub const PROFILE_HEVC_MAIN12: i32 = 23;
pub const PROFILE_HEVC_MAIN422_10: i32 = 24;
pub const PROFILE_HEVC_MAIN422_12: i32 = 25;
pub const PROFILE_HEVC_MAIN444: i32 = 26;
pub const PROFILE_HEVC_MAIN444_10: i32 = 27;
pub const PROFILE_HEVC_MAIN444_12: i32 = 28;
pub const PROFILE_HEVC_SCC_MAIN: i32 = 29;
pub const PROFILE_HEVC_SCC_MAIN10: i32 = 30;
pub const PROFILE_HEVC_SCC_MAIN444: i32 = 31;
pub const PROFILE_HEVC_SCC_MAIN444_10: i32 = 34;
pub const PROFILE_AV1_0: i32 = 32;
pub const PROFILE_AV1_1: i32 = 33;

pub const ENTRYPOINT_VLD: i32 = 1;
pub const ENTRYPOINT_ENC_SLICE: i32 = 6;
pub const ENTRYPOINT_ENC_PICTURE: i32 = 7;
pub const ENTRYPOINT_ENC_SLICE_LP: i32 = 8;

pub const RT_YUV420: u32 = 0x1;
pub const RT_YUV422: u32 = 0x2;
pub const RT_YUV444: u32 = 0x4;
pub const RT_YUV411: u32 = 0x8;
pub const RT_YUV400: u32 = 0x10;
pub const RT_YUV420_10: u32 = 0x100;
pub const RT_YUV422_10: u32 = 0x200;
pub const RT_YUV444_10: u32 = 0x400;
pub const RT_YUV420_12: u32 = 0x1000;
pub const RT_YUV422_12: u32 = 0x2000;
pub const RT_YUV444_12: u32 = 0x4000;

pub const RC_CBR: u32 = 0x2;
pub const RC_VBR: u32 = 0x4;
pub const RC_CQP: u32 = 0x10;

pub const LEVEL_UNREPORTED: u32 = u32::MAX;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbedConfig {
    pub va_profile: i32,
    pub entrypoint: i32,
    pub rt_formats: u32,
    pub rate_control: u32,
    pub min_width: u32,
    pub min_height: u32,
    pub max_width: u32,
    pub max_height: u32,
    pub dmabuf_formats: u32,
}

pub fn codec_of(va_profile: i32) -> Option<Codec> {
    match va_profile {
        PROFILE_H264_BASELINE
        | PROFILE_H264_MAIN
        | PROFILE_H264_HIGH
        | PROFILE_H264_CONSTRAINED_BASELINE => Some(Codec::H264),
        PROFILE_HEVC_MAIN
        | PROFILE_HEVC_MAIN10
        | PROFILE_HEVC_MAIN12
        | PROFILE_HEVC_MAIN422_10
        | PROFILE_HEVC_MAIN422_12
        | PROFILE_HEVC_MAIN444
        | PROFILE_HEVC_MAIN444_10
        | PROFILE_HEVC_MAIN444_12
        | PROFILE_HEVC_SCC_MAIN
        | PROFILE_HEVC_SCC_MAIN10
        | PROFILE_HEVC_SCC_MAIN444
        | PROFILE_HEVC_SCC_MAIN444_10 => Some(Codec::Hevc),
        PROFILE_VP9_0 | PROFILE_VP9_1 | PROFILE_VP9_2 | PROFILE_VP9_3 => Some(Codec::Vp9),
        PROFILE_AV1_0 | PROFILE_AV1_1 => Some(Codec::Av1),
        PROFILE_JPEG_BASELINE => Some(Codec::Jpeg),
        _ => None,
    }
}

pub fn native_profile(va_profile: i32) -> Option<u32> {
    match va_profile {
        PROFILE_H264_BASELINE | PROFILE_H264_CONSTRAINED_BASELINE => Some(66),
        PROFILE_H264_MAIN => Some(77),
        PROFILE_H264_HIGH => Some(100),
        PROFILE_HEVC_MAIN => Some(1),
        PROFILE_HEVC_MAIN10 => Some(2),
        PROFILE_HEVC_MAIN12
        | PROFILE_HEVC_MAIN422_10
        | PROFILE_HEVC_MAIN422_12
        | PROFILE_HEVC_MAIN444
        | PROFILE_HEVC_MAIN444_10
        | PROFILE_HEVC_MAIN444_12 => Some(4),
        PROFILE_VP9_0 => Some(0),
        PROFILE_VP9_1 => Some(1),
        PROFILE_VP9_2 => Some(2),
        PROFILE_VP9_3 => Some(3),
        PROFILE_AV1_0 => Some(0),
        PROFILE_AV1_1 => Some(1),
        _ => None,
    }
}

pub fn direction_of(entrypoint: i32) -> Option<Direction> {
    match entrypoint {
        ENTRYPOINT_VLD => Some(Direction::Decode),
        ENTRYPOINT_ENC_SLICE | ENTRYPOINT_ENC_SLICE_LP | ENTRYPOINT_ENC_PICTURE => {
            Some(Direction::Encode)
        }
        _ => None,
    }
}

pub fn bit_depths(rt: u32) -> Vec<u8> {
    let mut out = Vec::new();
    if rt & (RT_YUV420 | RT_YUV422 | RT_YUV444 | RT_YUV411 | RT_YUV400) != 0 {
        out.push(8);
    }
    if rt & (RT_YUV420_10 | RT_YUV422_10 | RT_YUV444_10) != 0 {
        out.push(10);
    }
    if rt & (RT_YUV420_12 | RT_YUV422_12 | RT_YUV444_12) != 0 {
        out.push(12);
    }
    out
}

pub fn chroma_formats(rt: u32) -> Vec<ChromaFormat> {
    let mut out = Vec::new();
    if rt & (RT_YUV420 | RT_YUV420_10 | RT_YUV420_12) != 0 {
        out.push(ChromaFormat::Yuv420);
    }
    if rt & (RT_YUV422 | RT_YUV422_10 | RT_YUV422_12) != 0 {
        out.push(ChromaFormat::Yuv422);
    }
    if rt & (RT_YUV444 | RT_YUV444_10 | RT_YUV444_12) != 0 {
        out.push(ChromaFormat::Yuv444);
    }
    if rt & RT_YUV400 != 0 {
        out.push(ChromaFormat::Mono);
    }
    out
}

pub fn rate_controls(rc: u32) -> Vec<RateControl> {
    let mut out = Vec::new();
    if rc & RC_VBR != 0 {
        out.push(RateControl::Vbr);
    }
    if rc & RC_CBR != 0 {
        out.push(RateControl::Cbr);
    }
    if rc & RC_CQP != 0 {
        out.push(RateControl::ConstantQuality);
    }
    out
}

fn push_unique<T: PartialEq>(list: &mut Vec<T>, value: T) {
    if !list.contains(&value) {
        list.push(value);
    }
}

fn by_delivery(config: &ProbedConfig, direction: Direction) -> [(u32, Vec<NativeKind>); 2] {
    let exported = match direction {
        Direction::Decode => config.rt_formats & config.dmabuf_formats,
        _ => 0,
    };
    [
        (exported, vec![NativeKind::DmaBuf]),
        (config.rt_formats & !exported, Vec::new()),
    ]
}

pub fn build_entries(configs: &[ProbedConfig]) -> Vec<CodecCaps> {
    let mut entries: Vec<CodecCaps> = Vec::new();
    let split = configs.iter().filter_map(|config| {
        let codec = codec_of(config.va_profile)?;
        let direction = direction_of(config.entrypoint)?;
        Some(
            by_delivery(config, direction)
                .into_iter()
                .filter(|(rt, _)| *rt != 0)
                .map(move |(rt, native)| (config, codec.clone(), direction, rt, native)),
        )
    });
    for (config, codec, direction, rt_formats, native) in split.flatten() {
        let position = entries
            .iter()
            .position(|e| e.codec == codec && e.direction == direction && e.native == native);
        let first = position.is_none();
        let entry = match position {
            Some(i) => &mut entries[i],
            None => {
                let media = codec.media().unwrap_or(Media::Video);
                let mut entry = CodecCaps::new(media, direction, codec, Implementation::Hardware);
                entry.native = native;
                entries.push(entry);
                entries.last_mut().expect("just pushed")
            }
        };
        entry.include_minimum(first, (config.min_width, config.min_height));
        entry.max_width = entry.max_width.max(config.max_width);
        entry.max_height = entry.max_height.max(config.max_height);
        if let Some(profile) = native_profile(config.va_profile) {
            if !entry.profiles.iter().any(|p| p.profile == profile) {
                entry.profiles.push(ProfileCaps {
                    profile,
                    max_level: LEVEL_UNREPORTED,
                });
            }
        }
        for depth in bit_depths(rt_formats) {
            push_unique(&mut entry.bit_depths, depth);
        }
        for chroma in chroma_formats(rt_formats) {
            push_unique(&mut entry.chroma_formats, chroma);
        }
        if direction == Direction::Encode {
            for rc in rate_controls(config.rate_control) {
                push_unique(&mut entry.rate_control, rc);
            }
            entry.low_latency = true;
        }
    }
    for entry in &mut entries {
        entry.bit_depths.sort_unstable();
        entry.profiles.sort_by_key(|p| p.profile);
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn va_profile_table_matches_va_h() {
        let hevc = [
            (PROFILE_HEVC_MAIN, 17, Some(1)),
            (PROFILE_HEVC_MAIN10, 18, Some(2)),
            (PROFILE_HEVC_MAIN12, 23, Some(4)),
            (PROFILE_HEVC_MAIN422_10, 24, Some(4)),
            (PROFILE_HEVC_MAIN422_12, 25, Some(4)),
            (PROFILE_HEVC_MAIN444, 26, Some(4)),
            (PROFILE_HEVC_MAIN444_10, 27, Some(4)),
            (PROFILE_HEVC_MAIN444_12, 28, Some(4)),
            (PROFILE_HEVC_SCC_MAIN, 29, None),
            (PROFILE_HEVC_SCC_MAIN10, 30, None),
            (PROFILE_HEVC_SCC_MAIN444, 31, None),
            (PROFILE_HEVC_SCC_MAIN444_10, 34, None),
        ];
        for (constant, value, profile) in hevc {
            assert_eq!(constant, value);
            assert_eq!(codec_of(value), Some(Codec::Hevc));
            assert_eq!(native_profile(value), profile);
        }
        assert_eq!(codec_of(32), Some(Codec::Av1));
        assert_eq!(codec_of(33), Some(Codec::Av1));
        assert_eq!(native_profile(32), Some(0));
        assert_eq!(native_profile(33), Some(1));
    }

    #[test]
    fn every_profile_constant_maps_to_a_codec() {
        let all = [
            PROFILE_H264_BASELINE,
            PROFILE_JPEG_BASELINE,
            PROFILE_H264_MAIN,
            PROFILE_H264_HIGH,
            PROFILE_H264_CONSTRAINED_BASELINE,
            PROFILE_HEVC_MAIN,
            PROFILE_HEVC_MAIN10,
            PROFILE_VP9_0,
            PROFILE_VP9_1,
            PROFILE_VP9_2,
            PROFILE_VP9_3,
            PROFILE_HEVC_MAIN12,
            PROFILE_HEVC_MAIN422_10,
            PROFILE_HEVC_MAIN422_12,
            PROFILE_HEVC_MAIN444,
            PROFILE_HEVC_MAIN444_10,
            PROFILE_HEVC_MAIN444_12,
            PROFILE_HEVC_SCC_MAIN,
            PROFILE_HEVC_SCC_MAIN10,
            PROFILE_HEVC_SCC_MAIN444,
            PROFILE_HEVC_SCC_MAIN444_10,
            PROFILE_AV1_0,
            PROFILE_AV1_1,
        ];
        for profile in all {
            assert!(codec_of(profile).is_some(), "unmapped profile {profile}");
            if !matches!(
                profile,
                PROFILE_JPEG_BASELINE
                    | PROFILE_HEVC_SCC_MAIN
                    | PROFILE_HEVC_SCC_MAIN10
                    | PROFILE_HEVC_SCC_MAIN444
                    | PROFILE_HEVC_SCC_MAIN444_10
            ) {
                assert!(
                    native_profile(profile).is_some(),
                    "no native profile for {profile}"
                );
            }
        }
        assert_eq!(
            all.len(),
            all.iter().collect::<std::collections::HashSet<_>>().len()
        );
    }
}
