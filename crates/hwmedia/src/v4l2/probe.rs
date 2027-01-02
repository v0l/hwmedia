use std::collections::HashMap;
use std::path::Path;

use crate::v4l2::sys::*;
use crate::{
    ChromaFormat, Codec, CodecCaps, Direction, Implementation, Media, NativeKind, ProfileCaps,
    RateControl,
};

pub const HEVC_PROFILE_MAIN: u32 = 1;
pub const HEVC_PROFILE_MAIN10: u32 = 2;
pub const HEVC_PROFILE_MAIN_STILL: u32 = 3;

pub const DECODE_MODE_FRAME_BASED: u32 = 1;
pub const START_CODE_NONE: u32 = 0;

const DRIVERS_TESTED_ON_HARDWARE: [&str; 1] = ["bcm2835-codec"];

pub const STATELESS_CAPTURE_FORMATS: [u32; 2] = [PIX_NV12_COL128_MP, PIX_NV12_10_COL128_MP];

const REQUIRED_HEVC_CONTROLS: [(u32, &str); 4] = [
    (CID_HEVC_SPS, "sequence parameter set"),
    (CID_HEVC_PPS, "picture parameter set"),
    (CID_HEVC_SLICE_PARAMS, "slice parameters"),
    (CID_HEVC_DECODE_PARAMS, "decode parameters"),
];

#[derive(Clone, Debug, Default)]
pub struct NodeProbe {
    pub driver: String,
    pub output_formats: Vec<u32>,
    pub capture_formats: Vec<u32>,
    pub min_sizes: HashMap<u32, (u32, u32)>,
    pub max_sizes: HashMap<u32, (u32, u32)>,
    pub controls: Vec<u32>,
    pub h264_profile_menu: Vec<u32>,
    pub h264_level_menu: Vec<u32>,
    pub bitrate_modes: Vec<u32>,
    pub max_b_frames: Option<i64>,
    pub hevc_profile_menu: Vec<u32>,
    pub hevc_level_menu: Vec<u32>,
    pub decode_modes: Vec<u32>,
    pub start_codes: Vec<u32>,
    pub media: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatelessNode {
    pub media: String,
    pub capture_formats: Vec<u32>,
    pub start_code: u32,
}

impl NodeProbe {
    fn min_size(&self, format: u32) -> (u32, u32) {
        self.min_sizes.get(&format).copied().unwrap_or((0, 0))
    }

    fn max_size(&self, format: u32) -> (u32, u32) {
        self.max_sizes.get(&format).copied().unwrap_or((0, 0))
    }

    fn has(&self, control: u32) -> bool {
        self.controls.contains(&control)
    }
}

pub fn stateless_codec_of(pixel_format: u32) -> Option<Codec> {
    match pixel_format {
        PIX_H264_SLICE => Some(Codec::H264),
        PIX_HEVC_SLICE => Some(Codec::Hevc),
        PIX_VP8_FRAME => Some(Codec::Vp8),
        PIX_VP9_FRAME => Some(Codec::Vp9),
        PIX_AV1_FRAME => Some(Codec::Av1),
        _ => None,
    }
}

pub fn capture_bit_depth(pixel_format: u32) -> Option<u8> {
    match pixel_format {
        PIX_NV12 | PIX_NM12 | PIX_NV12_COL128 | PIX_NV12_COL128_MP => Some(8),
        PIX_P010 | PIX_P010M | PIX_NV15 | PIX_NV12_10_COL128 | PIX_NV12_10_COL128_MP => Some(10),
        _ => None,
    }
}

pub fn bit_depths_of(capture_formats: &[u32], usable: impl Fn(u32) -> bool) -> Vec<u8> {
    let mut depths: Vec<u8> = capture_formats
        .iter()
        .copied()
        .filter(|f| usable(*f))
        .filter_map(capture_bit_depth)
        .collect();
    depths.sort_unstable();
    depths.dedup();
    depths
}

pub fn hevc_profile_of_menu(index: u32) -> Option<u32> {
    match index {
        0 => Some(HEVC_PROFILE_MAIN),
        1 => Some(HEVC_PROFILE_MAIN_STILL),
        2 => Some(HEVC_PROFILE_MAIN10),
        _ => None,
    }
}

pub fn hevc_level_idc_of_menu(index: u32) -> Option<u32> {
    const LEVEL_IDC: [u32; 13] = [30, 60, 63, 90, 93, 120, 123, 150, 153, 156, 180, 183, 186];
    LEVEL_IDC.get(index as usize).copied()
}

pub fn h264_profile_of_menu(index: u32) -> Option<u32> {
    match index {
        0 | 1 => Some(66),
        2 => Some(77),
        3 => Some(88),
        4 => Some(100),
        _ => None,
    }
}

pub fn h264_level_idc_of_menu(index: u32) -> Option<u32> {
    const LEVEL_IDC: [u32; 20] = [
        10, 9, 11, 12, 13, 20, 21, 22, 30, 31, 32, 40, 41, 42, 50, 51, 52, 60, 61, 62,
    ];
    LEVEL_IDC.get(index as usize).copied()
}

fn profiles_of(
    menu: &[u32],
    levels: &[u32],
    profile_of: fn(u32) -> Option<u32>,
    level_of: fn(u32) -> Option<u32>,
    usable: impl Fn(u32) -> bool,
) -> Vec<ProfileCaps> {
    let max_level = levels
        .iter()
        .filter_map(|m| level_of(*m))
        .max()
        .unwrap_or(u32::MAX);
    let mut profiles: Vec<u32> = menu
        .iter()
        .filter_map(|m| profile_of(*m))
        .filter(|p| usable(*p))
        .collect();
    profiles.dedup();
    profiles
        .into_iter()
        .map(|profile| ProfileCaps { profile, max_level })
        .collect()
}

fn profile_depth(profile: u32) -> u8 {
    if profile == HEVC_PROFILE_MAIN10 {
        10
    } else {
        8
    }
}

fn hevc_depths(probe: &NodeProbe) -> Vec<u8> {
    let offered = bit_depths_of(&probe.capture_formats, |f| {
        STATELESS_CAPTURE_FORMATS.contains(&f)
    });
    let profiles: Vec<u32> = probe
        .hevc_profile_menu
        .iter()
        .filter_map(|m| hevc_profile_of_menu(*m))
        .collect();
    if profiles.is_empty() {
        return offered;
    }
    offered
        .into_iter()
        .filter(|d| profiles.iter().any(|p| profile_depth(*p) == *d))
        .collect()
}

fn stateless_hevc_entry(probe: &NodeProbe) -> Result<(CodecCaps, StatelessNode), String> {
    let missing: Vec<&str> = REQUIRED_HEVC_CONTROLS
        .iter()
        .filter(|(id, _)| !probe.has(*id))
        .map(|(_, name)| *name)
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "stateless HEVC decoder lacks the {} control",
            missing.join(", ")
        ));
    }
    if !probe.decode_modes.contains(&DECODE_MODE_FRAME_BASED) {
        return Err(format!(
            "stateless HEVC decoder offers decode modes {:?}, frame based is needed",
            probe.decode_modes
        ));
    }
    let Some(start_code) =
        probe
            .start_codes
            .first()
            .copied()
            .or(if probe.has(CID_HEVC_START_CODE) {
                None
            } else {
                Some(START_CODE_NONE)
            })
    else {
        return Err("stateless HEVC decoder offers no start code mode".into());
    };
    let Some(media) = probe.media.clone() else {
        return Err("stateless HEVC decoder has no media device for requests".into());
    };
    let depths = hevc_depths(probe);
    if depths.is_empty() {
        return Err(format!(
            "stateless HEVC decoder gives no usable bit depth (capture formats {:?}, profile menu {:?})",
            probe
                .capture_formats
                .iter()
                .map(|f| f.to_le_bytes().map(|b| b as char).iter().collect::<String>())
                .collect::<Vec<_>>(),
            probe.hevc_profile_menu
        ));
    }
    let mut entry = CodecCaps::new(
        Media::Video,
        Direction::Decode,
        Codec::Hevc,
        Implementation::Hardware,
    );
    entry.provider = "v4l2-stateless".into();
    entry.native = vec![NativeKind::DmaBuf];
    (entry.min_width, entry.min_height) = probe.min_size(PIX_HEVC_SLICE);
    let (w, h) = probe.max_size(PIX_HEVC_SLICE);
    entry.max_width = w;
    entry.max_height = h;
    entry.max_instances = 1;
    entry.bit_depths = depths.clone();
    entry.chroma_formats = vec![ChromaFormat::Yuv420];
    entry.profiles = profiles_of(
        &probe.hevc_profile_menu,
        &probe.hevc_level_menu,
        hevc_profile_of_menu,
        hevc_level_idc_of_menu,
        |p| depths.contains(&profile_depth(p)),
    );
    Ok((
        entry,
        StatelessNode {
            media,
            capture_formats: probe.capture_formats.clone(),
            start_code,
        },
    ))
}

fn stateful_entry(probe: &NodeProbe, format: u32, codec: Codec) -> Option<CodecCaps> {
    let bit_depths = bit_depths_of(&probe.capture_formats, |f| f == PIX_NV12 || f == PIX_NM12);
    if bit_depths.is_empty() {
        return None;
    }
    let (w, h) = probe.max_size(format);
    let mut entry = CodecCaps::new(
        Media::Video,
        Direction::Decode,
        codec,
        implementation_of(&probe.driver),
    );
    entry.provider = "v4l2".into();
    (entry.min_width, entry.min_height) = probe.min_size(format);
    entry.max_width = w;
    entry.max_height = h;
    entry.max_instances = 1;
    entry.bit_depths = bit_depths;
    entry.chroma_formats = vec![ChromaFormat::Yuv420];
    entry.native = vec![NativeKind::DmaBuf];
    entry.profiles = match format {
        PIX_H264 => profiles_of(
            &probe.h264_profile_menu,
            &probe.h264_level_menu,
            h264_profile_of_menu,
            h264_level_idc_of_menu,
            |_| true,
        ),
        PIX_HEVC => profiles_of(
            &probe.hevc_profile_menu,
            &probe.hevc_level_menu,
            hevc_profile_of_menu,
            hevc_level_idc_of_menu,
            |p| entry.bit_depths.contains(&profile_depth(p)),
        ),
        _ => Vec::new(),
    };
    Some(entry)
}

pub fn entries_of(
    probe: &NodeProbe,
    stateful_codec: impl Fn(u32) -> Option<Codec>,
) -> Result<(Vec<CodecCaps>, Option<StatelessNode>), String> {
    let mut entries = Vec::new();
    let mut node = None;
    let mut refusals = Vec::new();
    for &format in &probe.output_formats {
        if let Some(codec) = stateful_codec(format) {
            if let Some(entry) = stateful_entry(probe, format, codec) {
                entries.push(entry);
            }
            continue;
        }
        if format == PIX_HEVC_SLICE {
            match stateless_hevc_entry(probe) {
                Ok((entry, n)) => {
                    entries.push(entry);
                    node = Some(n);
                }
                Err(reason) => refusals.push(reason),
            }
        } else if let Some(codec) = stateless_codec_of(format) {
            refusals.push(format!("stateless {codec} decoding is not implemented"));
        }
    }
    if entries.is_empty() {
        if refusals.is_empty() {
            return Err("decodes none of H.264, HEVC, VP8, VP9 or AV1 as NV12".into());
        }
        return Err(refusals.join("; "));
    }
    Ok((entries, node))
}

const RAW_INPUT: u32 = PIX_NV12;

pub fn encoder_entries(probe: &NodeProbe) -> Option<Vec<CodecCaps>> {
    if !probe.output_formats.contains(&RAW_INPUT) || !probe.capture_formats.contains(&PIX_H264) {
        return None;
    }
    let mut entry = CodecCaps::new(
        Media::Video,
        Direction::Encode,
        Codec::H264,
        implementation_of(&probe.driver),
    );
    entry.provider = "v4l2".into();
    (entry.min_width, entry.min_height) = probe.min_size(RAW_INPUT);
    (entry.max_width, entry.max_height) = probe.max_size(RAW_INPUT);
    entry.bit_depths = vec![8];
    entry.chroma_formats = vec![ChromaFormat::Yuv420];
    entry.profiles = profiles_of(
        &probe.h264_profile_menu,
        &probe.h264_level_menu,
        h264_profile_of_menu,
        h264_level_idc_of_menu,
        |_| true,
    );
    entry.rate_control = probe
        .bitrate_modes
        .iter()
        .filter_map(|m| rate_control_of_menu(*m))
        .collect();
    entry.low_latency = probe.max_b_frames == Some(0);
    Some(vec![entry])
}

pub fn rate_control_of_menu(index: u32) -> Option<RateControl> {
    match index {
        0 => Some(RateControl::Vbr),
        1 => Some(RateControl::Cbr),
        _ => None,
    }
}

fn implementation_of(driver: &str) -> Implementation {
    if DRIVERS_TESTED_ON_HARDWARE.contains(&driver) {
        Implementation::Hardware
    } else {
        Implementation::Unverified
    }
}

pub fn media_node_of(video_sysfs: &Path) -> Option<String> {
    let mut found: Vec<String> = std::fs::read_dir(video_sysfs.join("device"))
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let n = name.strip_prefix("media")?;
            n.parse::<u32>().ok()?;
            Some(format!("/dev/{name}"))
        })
        .collect();
    found.sort();
    found.into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stateful(capture: &[u32]) -> NodeProbe {
        NodeProbe {
            output_formats: vec![PIX_HEVC],
            capture_formats: capture.to_vec(),
            min_sizes: HashMap::new(),
            max_sizes: HashMap::from([(PIX_HEVC, (3840, 2160))]),
            ..NodeProbe::default()
        }
    }

    fn hevc_only(f: u32) -> Option<Codec> {
        (f == PIX_HEVC).then_some(Codec::Hevc)
    }

    fn pi_node() -> NodeProbe {
        NodeProbe {
            driver: "rpi-hevc-dec".into(),
            output_formats: vec![PIX_HEVC_SLICE],
            capture_formats: vec![
                PIX_NV12_COL128_MP,
                PIX_NV12_10_COL128_MP,
                PIX_NV12_COL128,
                PIX_NV12_10_COL128,
            ],
            min_sizes: HashMap::from([(PIX_HEVC_SLICE, (16, 16))]),
            max_sizes: HashMap::from([(PIX_HEVC_SLICE, (4096, 4096))]),
            controls: vec![
                CID_HEVC_SPS,
                CID_HEVC_PPS,
                CID_HEVC_SLICE_PARAMS,
                CID_HEVC_SCALING_MATRIX,
                CID_HEVC_DECODE_PARAMS,
                CID_HEVC_DECODE_MODE,
                CID_HEVC_START_CODE,
            ],
            h264_profile_menu: Vec::new(),
            h264_level_menu: Vec::new(),
            bitrate_modes: Vec::new(),
            max_b_frames: None,
            hevc_profile_menu: vec![0, 1, 2],
            hevc_level_menu: (0..=8).collect(),
            decode_modes: vec![DECODE_MODE_FRAME_BASED],
            start_codes: vec![0, 1],
            media: Some("/dev/media0".into()),
        }
    }

    #[test]
    fn the_pi_node_lists_hevc_with_depths_sizes_profiles_and_level_from_the_device() {
        let (entries, node) = entries_of(&pi_node(), hevc_only).unwrap();
        assert_eq!(entries.len(), 1);
        let e = &entries[0];
        assert_eq!(e.bit_depths, vec![8, 10]);
        assert_eq!((e.min_width, e.min_height), (16, 16));
        assert_eq!((e.max_width, e.max_height), (4096, 4096));
        assert_eq!(
            e.profiles.iter().map(|p| p.profile).collect::<Vec<_>>(),
            vec![1, 3, 2]
        );
        assert!(e.profiles.iter().all(|p| p.max_level == 153));
        assert_eq!(e.implementation, Implementation::Hardware);
        assert_eq!(e.native, vec![NativeKind::DmaBuf]);
        assert_eq!(node.unwrap().media, "/dev/media0");
    }

    #[test]
    fn the_pi_encoder_node_lists_h264_encode_from_what_the_device_says() {
        let probe = NodeProbe {
            driver: "bcm2835-codec".into(),
            output_formats: vec![PIX_NV12],
            capture_formats: vec![PIX_H264],
            min_sizes: HashMap::from([(PIX_NV12, (32, 32))]),
            max_sizes: HashMap::from([(PIX_NV12, (1920, 1920))]),
            h264_profile_menu: vec![0, 1, 2, 4],
            h264_level_menu: (0..=15).collect(),
            bitrate_modes: vec![0, 1],
            max_b_frames: Some(0),
            ..NodeProbe::default()
        };
        let entries = encoder_entries(&probe).unwrap();
        let e = &entries[0];
        assert_eq!(
            (e.codec.clone(), e.direction),
            (Codec::H264, Direction::Encode)
        );
        assert_eq!((e.min_width, e.min_height), (32, 32));
        assert_eq!((e.max_width, e.max_height), (1920, 1920));
        assert_eq!(
            e.profiles.iter().map(|p| p.profile).collect::<Vec<_>>(),
            vec![66, 77, 100]
        );
        assert!(e.profiles.iter().all(|p| p.max_level == 51));
        assert_eq!(e.rate_control, vec![RateControl::Vbr, RateControl::Cbr]);
        assert!(e.low_latency);
        assert_eq!(e.implementation, Implementation::Hardware);
        assert!(encoder_entries(&stateful(&[PIX_NV12])).is_none());
    }

    #[test]
    fn only_a_driver_tested_on_hardware_is_listed_as_hardware() {
        for (driver, expected) in [
            ("bcm2835-codec", Implementation::Hardware),
            ("vicodec", Implementation::Unverified),
            ("", Implementation::Unverified),
        ] {
            let mut p = stateful(&[PIX_NV12]);
            p.driver = driver.into();
            let (entries, _) = entries_of(&p, hevc_only).unwrap();
            assert_eq!(entries[0].implementation, expected, "{driver}");
        }
    }

    #[test]
    fn depths_come_only_from_capture_formats_the_decoder_configures() {
        let mut p = pi_node();
        p.capture_formats = vec![PIX_NV12_COL128_MP, PIX_NV12_10_COL128, PIX_P010];
        let (entries, _) = entries_of(&p, hevc_only).unwrap();
        assert_eq!(entries[0].bit_depths, vec![8]);
        p.capture_formats = vec![PIX_NV12_COL128, PIX_P010];
        assert!(entries_of(&p, hevc_only)
            .unwrap_err()
            .contains("no usable bit depth"));
    }

    #[test]
    fn a_missing_required_control_refuses_the_node_naming_it() {
        for (missing, name) in REQUIRED_HEVC_CONTROLS {
            let mut p = pi_node();
            p.controls.retain(|c| *c != missing);
            let e = entries_of(&p, hevc_only).unwrap_err();
            assert!(e.contains(name), "{e}");
        }
    }

    #[test]
    fn the_scaling_matrix_and_mode_controls_are_not_required_to_list_the_node() {
        let mut p = pi_node();
        p.controls
            .retain(|c| *c != CID_HEVC_SCALING_MATRIX && *c != CID_HEVC_START_CODE);
        p.start_codes.clear();
        assert!(entries_of(&p, hevc_only).is_ok());
    }

    #[test]
    fn slice_based_only_decoding_is_refused() {
        let mut p = pi_node();
        p.decode_modes = vec![0];
        assert!(entries_of(&p, hevc_only)
            .unwrap_err()
            .contains("frame based"));
    }

    #[test]
    fn no_media_device_refuses_the_node() {
        let mut p = pi_node();
        p.media = None;
        assert!(entries_of(&p, hevc_only)
            .unwrap_err()
            .contains("media device"));
    }

    #[test]
    fn depths_follow_capture_formats_and_profiles_over_a_matrix() {
        let eight = [PIX_NV12_COL128_MP];
        let ten = [PIX_NV12_10_COL128_MP];
        let both = [PIX_NV12_COL128_MP, PIX_NV12_10_COL128_MP];
        type Case<'a> = (&'a [u32], Vec<u32>, Option<Vec<u8>>);
        let cases: [Case; 9] = [
            (&eight, vec![0], Some(vec![8])),
            (&eight, vec![0, 2], Some(vec![8])),
            (&ten, vec![2], Some(vec![10])),
            (&ten, vec![0], None),
            (&both, vec![0], Some(vec![8])),
            (&both, vec![2], Some(vec![10])),
            (&both, vec![0, 1, 2], Some(vec![8, 10])),
            (&both, vec![], Some(vec![8, 10])),
            (&[], vec![0, 2], None),
        ];
        for (capture, profiles, want) in cases {
            let mut p = pi_node();
            p.capture_formats = capture.to_vec();
            p.hevc_profile_menu = profiles.clone();
            let got = entries_of(&p, hevc_only)
                .ok()
                .map(|(e, _)| e[0].bit_depths.clone());
            assert_eq!(got, want, "capture {capture:?} profiles {profiles:?}");
        }
    }

    #[test]
    fn sizes_and_levels_come_from_the_device() {
        for (size, levels, top) in [
            ((1920, 1088), vec![0, 3, 5], 120),
            ((4096, 2304), (0..=12).collect(), 186),
            ((0, 0), vec![], u32::MAX),
        ] {
            let mut p = pi_node();
            p.max_sizes.insert(PIX_HEVC_SLICE, size);
            p.hevc_level_menu = levels;
            let (entries, _) = entries_of(&p, hevc_only).unwrap();
            assert_eq!((entries[0].max_width, entries[0].max_height), size);
            assert!(entries[0].profiles.iter().all(|x| x.max_level == top));
        }
    }

    #[test]
    fn other_stateless_codecs_are_refused_with_a_reason() {
        let mut p = pi_node();
        p.output_formats = vec![PIX_H264_SLICE];
        assert!(entries_of(&p, hevc_only)
            .unwrap_err()
            .contains("not implemented"));
    }

    #[test]
    fn stateful_depths_come_from_the_nv12_formats_only() {
        let (e, node) = entries_of(&stateful(&[PIX_NM12, PIX_NV12, PIX_P010]), hevc_only).unwrap();
        assert_eq!(e[0].bit_depths, vec![8]);
        assert!(node.is_none());
        assert!(entries_of(&stateful(&[PIX_P010]), hevc_only).is_err());
    }

    #[test]
    fn a_media_node_is_found_from_the_video_node_sysfs_entry() {
        let dir = std::env::temp_dir().join(format!("hwmedia-sysfs-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("device/media7")).unwrap();
        std::fs::create_dir_all(dir.join("device/media_extra")).unwrap();
        assert_eq!(media_node_of(&dir).as_deref(), Some("/dev/media7"));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(media_node_of(&dir), None);
    }

    #[test]
    fn a_stateful_h264_node_lists_its_profiles_and_level_and_exports_dmabuf() {
        let mut p = stateful(&[PIX_NM12]);
        p.output_formats = vec![PIX_H264];
        p.h264_profile_menu = vec![0, 1, 2, 4];
        p.h264_level_menu = (0..=15).collect();
        let (entries, _) = entries_of(&p, |_| Some(Codec::H264)).unwrap();
        let found: Vec<(u32, u32)> = entries[0]
            .profiles
            .iter()
            .map(|p| (p.profile, p.max_level))
            .collect();
        assert_eq!(found, [(66, 51), (77, 51), (100, 51)]);
        assert_eq!(entries[0].native, vec![NativeKind::DmaBuf]);
    }

    #[test]
    fn menu_indices_map_to_hevc_profile_numbers_and_level_idc() {
        assert_eq!(hevc_profile_of_menu(0), Some(1));
        assert_eq!(hevc_profile_of_menu(2), Some(2));
        assert_eq!(hevc_profile_of_menu(9), None);
        assert_eq!(hevc_level_idc_of_menu(6), Some(123));
        assert_eq!(hevc_level_idc_of_menu(8), Some(153));
        assert_eq!(hevc_level_idc_of_menu(13), None);
    }
}
