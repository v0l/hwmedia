use super::ffi::{PICTURE_H264_INVALID, VA_INVALID_ID};

pub const PADDING_LOW: usize = 4;
pub const PADDING_MEDIUM: usize = 8;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PictureH264 {
    pub picture_id: u32,
    pub frame_idx: u32,
    pub flags: u32,
    pub top_field_order_cnt: i32,
    pub bottom_field_order_cnt: i32,
    pub reserved: [u32; PADDING_LOW],
}

impl PictureH264 {
    pub fn invalid() -> Self {
        Self {
            picture_id: VA_INVALID_ID,
            frame_idx: 0,
            flags: PICTURE_H264_INVALID,
            top_field_order_cnt: 0,
            bottom_field_order_cnt: 0,
            reserved: [0; PADDING_LOW],
        }
    }

    pub fn new(surface: u32, frame_idx: u32, flags: u32, poc: i32) -> Self {
        Self {
            picture_id: surface,
            frame_idx,
            flags,
            top_field_order_cnt: poc,
            bottom_field_order_cnt: poc,
            reserved: [0; PADDING_LOW],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PictureParameterH264 {
    pub curr_pic: PictureH264,
    pub reference_frames: [PictureH264; 16],
    pub picture_width_in_mbs_minus1: u16,
    pub picture_height_in_mbs_minus1: u16,
    pub bit_depth_luma_minus8: u8,
    pub bit_depth_chroma_minus8: u8,
    pub num_ref_frames: u8,
    pub seq_fields: u32,
    pub num_slice_groups_minus1: u8,
    pub slice_group_map_type: u8,
    pub slice_group_change_rate_minus1: u16,
    pub pic_init_qp_minus26: i8,
    pub pic_init_qs_minus26: i8,
    pub chroma_qp_index_offset: i8,
    pub second_chroma_qp_index_offset: i8,
    pub pic_fields: u32,
    pub frame_num: u16,
    pub reserved: [u32; PADDING_MEDIUM],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IqMatrixH264 {
    pub scaling_list_4x4: [[u8; 16]; 6],
    pub scaling_list_8x8: [[u8; 64]; 2],
    pub reserved: [u32; PADDING_LOW],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SliceParameterH264 {
    pub slice_data_size: u32,
    pub slice_data_offset: u32,
    pub slice_data_flag: u32,
    pub slice_data_bit_offset: u16,
    pub first_mb_in_slice: u16,
    pub slice_type: u8,
    pub direct_spatial_mv_pred_flag: u8,
    pub num_ref_idx_l0_active_minus1: u8,
    pub num_ref_idx_l1_active_minus1: u8,
    pub cabac_init_idc: u8,
    pub slice_qp_delta: i8,
    pub disable_deblocking_filter_idc: u8,
    pub slice_alpha_c0_offset_div2: i8,
    pub slice_beta_offset_div2: i8,
    pub ref_pic_list0: [PictureH264; 32],
    pub ref_pic_list1: [PictureH264; 32],
    pub luma_log2_weight_denom: u8,
    pub chroma_log2_weight_denom: u8,
    pub luma_weight_l0_flag: u8,
    pub luma_weight_l0: [i16; 32],
    pub luma_offset_l0: [i16; 32],
    pub chroma_weight_l0_flag: u8,
    pub chroma_weight_l0: [[i16; 2]; 32],
    pub chroma_offset_l0: [[i16; 2]; 32],
    pub luma_weight_l1_flag: u8,
    pub luma_weight_l1: [i16; 32],
    pub luma_offset_l1: [i16; 32],
    pub chroma_weight_l1_flag: u8,
    pub chroma_weight_l1: [[i16; 2]; 32],
    pub chroma_offset_l1: [[i16; 2]; 32],
    pub reserved: [u32; PADDING_LOW],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct EncSequenceH264 {
    pub seq_parameter_set_id: u8,
    pub level_idc: u8,
    pub intra_period: u32,
    pub intra_idr_period: u32,
    pub ip_period: u32,
    pub bits_per_second: u32,
    pub max_num_ref_frames: u32,
    pub picture_width_in_mbs: u16,
    pub picture_height_in_mbs: u16,
    pub seq_fields: u32,
    pub bit_depth_luma_minus8: u8,
    pub bit_depth_chroma_minus8: u8,
    pub num_ref_frames_in_pic_order_cnt_cycle: u8,
    pub offset_for_non_ref_pic: i32,
    pub offset_for_top_to_bottom_field: i32,
    pub offset_for_ref_frame: [i32; 256],
    pub frame_cropping_flag: u8,
    pub frame_crop_left_offset: u32,
    pub frame_crop_right_offset: u32,
    pub frame_crop_top_offset: u32,
    pub frame_crop_bottom_offset: u32,
    pub vui_parameters_present_flag: u8,
    pub vui_fields: u32,
    pub aspect_ratio_idc: u8,
    pub sar_width: u32,
    pub sar_height: u32,
    pub num_units_in_tick: u32,
    pub time_scale: u32,
    pub reserved: [u32; PADDING_LOW],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct EncPictureH264 {
    pub curr_pic: PictureH264,
    pub reference_frames: [PictureH264; 16],
    pub coded_buf: u32,
    pub pic_parameter_set_id: u8,
    pub seq_parameter_set_id: u8,
    pub last_picture: u8,
    pub frame_num: u16,
    pub pic_init_qp: u8,
    pub num_ref_idx_l0_active_minus1: u8,
    pub num_ref_idx_l1_active_minus1: u8,
    pub chroma_qp_index_offset: i8,
    pub second_chroma_qp_index_offset: i8,
    pub pic_fields: u32,
    pub reserved: [u32; PADDING_LOW],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct EncSliceH264 {
    pub macroblock_address: u32,
    pub num_macroblocks: u32,
    pub macroblock_info: u32,
    pub slice_type: u8,
    pub pic_parameter_set_id: u8,
    pub idr_pic_id: u16,
    pub pic_order_cnt_lsb: u16,
    pub delta_pic_order_cnt_bottom: i32,
    pub delta_pic_order_cnt: [i32; 2],
    pub direct_spatial_mv_pred_flag: u8,
    pub num_ref_idx_active_override_flag: u8,
    pub num_ref_idx_l0_active_minus1: u8,
    pub num_ref_idx_l1_active_minus1: u8,
    pub ref_pic_list0: [PictureH264; 32],
    pub ref_pic_list1: [PictureH264; 32],
    pub luma_log2_weight_denom: u8,
    pub chroma_log2_weight_denom: u8,
    pub luma_weight_l0_flag: u8,
    pub luma_weight_l0: [i16; 32],
    pub luma_offset_l0: [i16; 32],
    pub chroma_weight_l0_flag: u8,
    pub chroma_weight_l0: [[i16; 2]; 32],
    pub chroma_offset_l0: [[i16; 2]; 32],
    pub luma_weight_l1_flag: u8,
    pub luma_weight_l1: [i16; 32],
    pub luma_offset_l1: [i16; 32],
    pub chroma_weight_l1_flag: u8,
    pub chroma_weight_l1: [[i16; 2]; 32],
    pub chroma_offset_l1: [[i16; 2]; 32],
    pub cabac_init_idc: u8,
    pub slice_qp_delta: i8,
    pub disable_deblocking_filter_idc: u8,
    pub slice_alpha_c0_offset_div2: i8,
    pub slice_beta_offset_div2: i8,
    pub reserved: [u32; PADDING_LOW],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MiscRateControl {
    pub bits_per_second: u32,
    pub target_percentage: u32,
    pub window_size: u32,
    pub initial_qp: u32,
    pub min_qp: u32,
    pub basic_unit_size: u32,
    pub rc_flags: u32,
    pub icq_quality_factor: u32,
    pub max_qp: u32,
    pub quality_factor: u32,
    pub target_frame_size: u32,
    pub reserved: [u32; PADDING_LOW],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MiscFrameRate {
    pub framerate: u32,
    pub flags: u32,
    pub reserved: [u32; PADDING_LOW],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MiscHrd {
    pub initial_buffer_fullness: u32,
    pub buffer_size: u32,
    pub reserved: [u32; PADDING_LOW],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PackedHeaderParameter {
    pub kind: u32,
    pub bit_length: u32,
    pub has_emulation_bytes: u8,
    pub reserved: [u32; PADDING_LOW],
}

pub fn misc_buffer<T: Copy>(kind: u32, payload: &T) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + std::mem::size_of::<T>());
    out.extend_from_slice(&kind.to_ne_bytes());
    let bytes = unsafe {
        std::slice::from_raw_parts(payload as *const T as *const u8, std::mem::size_of::<T>())
    };
    out.extend_from_slice(bytes);
    out
}

pub fn zeroed<T: Copy>() -> T {
    unsafe { std::mem::zeroed() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    #[test]
    fn layouts_match_libva_headers() {
        assert_eq!(size_of::<PictureH264>(), 36);
        assert_eq!(size_of::<PictureParameterH264>(), 672);
        assert_eq!(size_of::<IqMatrixH264>(), 240);
        assert_eq!(size_of::<SliceParameterH264>(), 3128);
        assert_eq!(size_of::<EncSequenceH264>(), 1132);
        assert_eq!(size_of::<EncPictureH264>(), 648);
        assert_eq!(size_of::<EncSliceH264>(), 3140);
        assert_eq!(size_of::<PackedHeaderParameter>(), 28);
        assert_eq!(size_of::<crate::vaapi::ffi::Image>(), 120);
        assert_eq!(size_of::<crate::vaapi::ffi::CodedSegment>(), 48);
        assert_eq!(size_of::<crate::vaapi::ffi::DrmPrimeDescriptor>(), 312);
        assert_eq!(size_of::<MiscRateControl>(), 60);
        assert_eq!(size_of::<MiscFrameRate>(), 24);
        assert_eq!(size_of::<MiscHrd>(), 24);
    }
}
