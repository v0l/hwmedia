use crate::Codec;
use objc2_core_foundation::CFString;
use objc2_core_media::CMVideoCodecType;
use objc2_video_toolbox::*;

pub struct ProfileLadder {
    pub profile: u32,
    pub levels: Vec<(u32, &'static CFString)>,
}

pub fn profile_ladders(codec: &Codec) -> Vec<ProfileLadder> {
    unsafe {
        match codec {
            Codec::H264 => vec![
                ProfileLadder {
                    profile: 66,
                    levels: vec![
                        (13, kVTProfileLevel_H264_Baseline_1_3),
                        (30, kVTProfileLevel_H264_Baseline_3_0),
                        (31, kVTProfileLevel_H264_Baseline_3_1),
                        (32, kVTProfileLevel_H264_Baseline_3_2),
                        (40, kVTProfileLevel_H264_Baseline_4_0),
                        (41, kVTProfileLevel_H264_Baseline_4_1),
                        (42, kVTProfileLevel_H264_Baseline_4_2),
                        (50, kVTProfileLevel_H264_Baseline_5_0),
                        (51, kVTProfileLevel_H264_Baseline_5_1),
                        (52, kVTProfileLevel_H264_Baseline_5_2),
                    ],
                },
                ProfileLadder {
                    profile: 77,
                    levels: vec![
                        (30, kVTProfileLevel_H264_Main_3_0),
                        (31, kVTProfileLevel_H264_Main_3_1),
                        (32, kVTProfileLevel_H264_Main_3_2),
                        (40, kVTProfileLevel_H264_Main_4_0),
                        (41, kVTProfileLevel_H264_Main_4_1),
                        (42, kVTProfileLevel_H264_Main_4_2),
                        (50, kVTProfileLevel_H264_Main_5_0),
                        (51, kVTProfileLevel_H264_Main_5_1),
                        (52, kVTProfileLevel_H264_Main_5_2),
                    ],
                },
                ProfileLadder {
                    profile: 100,
                    levels: vec![
                        (30, kVTProfileLevel_H264_High_3_0),
                        (31, kVTProfileLevel_H264_High_3_1),
                        (32, kVTProfileLevel_H264_High_3_2),
                        (40, kVTProfileLevel_H264_High_4_0),
                        (41, kVTProfileLevel_H264_High_4_1),
                        (42, kVTProfileLevel_H264_High_4_2),
                        (50, kVTProfileLevel_H264_High_5_0),
                        (51, kVTProfileLevel_H264_High_5_1),
                        (52, kVTProfileLevel_H264_High_5_2),
                    ],
                },
            ],
            Codec::Hevc => vec![
                ProfileLadder {
                    profile: 1,
                    levels: vec![(u32::MAX, kVTProfileLevel_HEVC_Main_AutoLevel)],
                },
                ProfileLadder {
                    profile: 2,
                    levels: vec![(u32::MAX, kVTProfileLevel_HEVC_Main10_AutoLevel)],
                },
            ],
            _ => Vec::new(),
        }
    }
}

pub struct DecoderTrials {
    pub size: Option<crate::apple::probe::SizeLimit>,
    pub bit_depths: Vec<u8>,
    pub profiles: Vec<crate::ProfileCaps>,
    pub chroma_formats: Vec<crate::ChromaFormat>,
}

pub fn decoder_trials(codec: &Codec) -> DecoderTrials {
    let Some(_codec_type) = crate::apple::probe::video_codec_type(codec) else {
        return DecoderTrials::none();
    };
    let mut out = DecoderTrials::none();
    out.size = crate::apple::probe::largest_size(|w, h| {
        crate::apple::decoder::probe_decode_size(codec, w, h)
    });
    out.bit_depths = match codec {
        Codec::Hevc | Codec::Av1 | Codec::ProRes => vec![8, 10],
        _ => vec![8],
    };
    out.chroma_formats = vec![crate::parse::stream_format::decoded_chroma(codec)];
    out.profiles = decoder_profiles(codec);
    if codec == &Codec::H264 {
        add_h264_high_10(&mut out);
    }
    if codec == &Codec::Vp9 && opens_vp9_10_bit() {
        out.bit_depths.push(10);
    }
    out
}

fn opens_vp9_10_bit() -> bool {
    crate::apple::decoder::trial_description(&Codec::Vp9, 640, 360, None, None, 10)
        .and_then(|d| crate::apple::decoder::open_trial_session(&d))
        .is_some()
}

fn add_h264_high_10(out: &mut DecoderTrials) {
    let high = out.profiles.iter().find(|p| p.profile == H264_HIGH);
    let Some(max_level) = high.map(|p| p.max_level) else {
        return;
    };
    let opened = crate::apple::decoder::trial_description(
        &Codec::H264,
        640,
        368,
        Some(H264_HIGH_10),
        None,
        10,
    )
    .and_then(|d| crate::apple::decoder::open_trial_session(&d))
    .is_some();
    if opened {
        out.bit_depths.push(10);
        out.profiles.push(crate::ProfileCaps {
            profile: H264_HIGH_10,
            max_level,
        });
    }
}

const H264_HIGH: u32 = 100;
const H264_HIGH_10: u32 = 110;

impl DecoderTrials {
    fn none() -> Self {
        Self {
            size: None,
            bit_depths: Vec::new(),
            profiles: Vec::new(),
            chroma_formats: Vec::new(),
        }
    }
}

pub fn profile_level_name(
    codec: &Codec,
    profile: Option<u32>,
    level: Option<u32>,
    bit_depth: u8,
) -> Option<&'static CFString> {
    let profile = match (profile, codec, bit_depth) {
        (Some(p), _, _) => p,
        (None, Codec::Hevc, d) if d > 8 => 2,
        _ => return None,
    };
    let ladders = profile_ladders(codec);
    let ladder = ladders.iter().find(|l| l.profile == profile)?;
    match level {
        Some(level) => ladder
            .levels
            .iter()
            .find(|(l, _)| *l == level)
            .map(|(_, n)| *n),
        None => ladder.levels.last().map(|(_, n)| *n),
    }
}

pub fn decoder_profiles(codec: &Codec) -> Vec<crate::ProfileCaps> {
    let mut found = Vec::new();
    for ladder in profile_ladders(codec) {
        let depth = if codec == &Codec::Hevc && ladder.profile == 2 {
            10
        } else {
            8
        };
        for (level, _) in ladder.levels.iter().rev() {
            let level_arg = (*level != u32::MAX).then_some(*level);
            let opened = crate::apple::decoder::trial_description(
                codec,
                640,
                360,
                Some(ladder.profile),
                level_arg,
                depth,
            )
            .and_then(|d| crate::apple::decoder::open_trial_session(&d))
            .is_some();
            if opened {
                found.push(crate::ProfileCaps {
                    profile: ladder.profile,
                    max_level: *level,
                });
                break;
            }
        }
    }
    found
}

pub fn encoder_bit_depths(codec: &Codec, _codec_type: CMVideoCodecType) -> Vec<u8> {
    match codec {
        Codec::Hevc => vec![8, 10],
        _ => vec![8],
    }
}
