use hwmedia_core::Codec;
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
    pub max_width: u32,
    pub max_height: u32,
    pub bit_depths: Vec<u8>,
    pub profiles: Vec<hwmedia_core::ProfileCaps>,
    pub chroma_formats: Vec<hwmedia_core::ChromaFormat>,
}

pub fn decoder_trials(codec: &Codec) -> DecoderTrials {
    let Some(codec_type) = crate::probe::video_codec_type(codec) else {
        return DecoderTrials::none();
    };
    let mut out = DecoderTrials::none();
    for (w, h) in crate::probe::SIZE_LADDER {
        if crate::probe::trial_decoder_at(codec_type, w, h) {
            out.max_width = w;
            out.max_height = h;
            break;
        }
    }
    out.bit_depths = match codec {
        Codec::Hevc | Codec::Av1 | Codec::ProRes => vec![8, 10],
        _ => vec![8],
    };
    out.chroma_formats = vec![hwmedia_core::ChromaFormat::Yuv420];
    out
}

impl DecoderTrials {
    fn none() -> Self {
        Self {
            max_width: 0,
            max_height: 0,
            bit_depths: Vec::new(),
            profiles: Vec::new(),
            chroma_formats: Vec::new(),
        }
    }
}

pub fn encoder_bit_depths(codec: &Codec, _codec_type: CMVideoCodecType) -> Vec<u8> {
    match codec {
        Codec::Hevc => vec![8, 10],
        _ => vec![8],
    }
}
