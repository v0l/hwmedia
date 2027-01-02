use kodecs_nvenc::sys::nvEncodeAPI::{
    GUID, NV_ENC_BUFFER_FORMAT, NV_ENC_CAPS, NV_ENC_CONFIG_AV1, NV_ENC_CONFIG_H264,
    NV_ENC_CONFIG_HEVC, NV_ENC_H264_PROFILE_HIGH_444_GUID,
    NV_ENC_H264_PROFILE_BASELINE_GUID, NV_ENC_H264_PROFILE_HIGH_GUID,
    NV_ENC_H264_PROFILE_MAIN_GUID,
};

pub const API_VERSION: u32 = 13;
pub const STRUCT_MARK: u32 = 0x7 << 28;
pub const STRUCT_EXTENDED: u32 = 1 << 31;

pub fn version(sdk12: u32, sdk13_struct: u32) -> u32 {
    API_VERSION | (sdk13_struct << 16) | STRUCT_MARK | (sdk12 & STRUCT_EXTENDED)
}

pub const fn buffer_format(value: NV_ENC_BUFFER_FORMAT) -> u32 {
    value.0
}

pub const fn caps_id(value: NV_ENC_CAPS) -> u32 {
    value.0
}

pub const CAPS_SUPPORT_YUV422_ENCODE: u32 = 59;

pub const NV16_FORMAT: u32 = 0x4000_0001;
pub const P210_FORMAT: u32 = 0x4000_0002;

pub const H264_PROFILE_HIGH_10_GUID: GUID = GUID {
    Data1: 0x8f0c337e,
    Data2: 0x186c,
    Data3: 0x48e9,
    Data4: [0xa6, 0x9d, 0x7a, 0x83, 0x34, 0x08, 0x97, 0x58],
};

pub const H264_PROFILE_HIGH_422_GUID: GUID = GUID {
    Data1: 0xff3242e9,
    Data2: 0x613c,
    Data3: 0x4295,
    Data4: [0xa1, 0xe8, 0x2a, 0x7f, 0xe9, 0x4d, 0x81, 0x33],
};

pub fn h264_profiles() -> [(GUID, u32); 6] {
    [
        (NV_ENC_H264_PROFILE_BASELINE_GUID, 66),
        (NV_ENC_H264_PROFILE_MAIN_GUID, 77),
        (NV_ENC_H264_PROFILE_HIGH_GUID, 100),
        (H264_PROFILE_HIGH_10_GUID, 110),
        (H264_PROFILE_HIGH_422_GUID, 122),
        (NV_ENC_H264_PROFILE_HIGH_444_GUID, 244),
    ]
}

const H264_BIT_DEPTHS: usize = 0;
const HEVC_BIT_DEPTHS: usize = 2;
const AV1_BIT_DEPTHS: usize = 0;

pub fn set_bit_depths(c: &mut NV_ENC_CONFIG_H264, depth: u32) {
    c.reserved1[H264_BIT_DEPTHS..H264_BIT_DEPTHS + 2].fill(depth);
}

pub fn set_hevc_bit_depths(c: &mut NV_ENC_CONFIG_HEVC, depth: u32) {
    c.reserved1[HEVC_BIT_DEPTHS..HEVC_BIT_DEPTHS + 2].fill(depth);
}

pub fn set_av1_bit_depths(c: &mut NV_ENC_CONFIG_AV1, depth: u32) {
    c.reserved1[AV1_BIT_DEPTHS..AV1_BIT_DEPTHS + 2].fill(depth);
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_matches_the_sdk13_encoding() {
        assert_eq!(version(0, 1), API_VERSION | (1 << 16) | STRUCT_MARK);
        assert_eq!(version(1 << 31, 9), API_VERSION | (9 << 16) | STRUCT_MARK | (1 << 31));
    }

    #[test]
    fn bit_depth_slots_are_inside_the_reserved_arrays() {
        assert!(H264_BIT_DEPTHS + 2 <= std::mem::size_of::<NV_ENC_CONFIG_H264>() / 4);
        assert!(HEVC_BIT_DEPTHS + 2 <= std::mem::size_of::<NV_ENC_CONFIG_HEVC>() / 4);
        assert!(AV1_BIT_DEPTHS + 2 <= std::mem::size_of::<NV_ENC_CONFIG_AV1>() / 4);
    }

    #[test]
    fn format_and_caps_helpers_use_binding_values() {
        assert_eq!(
            buffer_format(NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_NV12),
            NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_NV12.0
        );
        assert_eq!(
            caps_id(NV_ENC_CAPS::NV_ENC_CAPS_SUPPORT_10BIT_ENCODE),
            NV_ENC_CAPS::NV_ENC_CAPS_SUPPORT_10BIT_ENCODE.0
        );
        assert_eq!(CAPS_SUPPORT_YUV422_ENCODE, 59);
    }

    #[test]
    fn profile_guids_match_the_sdk13_header() {
        assert_eq!(H264_PROFILE_HIGH_10_GUID.Data1, 0x8f0c337e);
        assert_eq!(H264_PROFILE_HIGH_422_GUID.Data1, 0xff3242e9);
    }
}
