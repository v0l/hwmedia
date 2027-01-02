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

pub const ENC_JPEG_HUFFMAN: u32 = 1 << 3;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PictureParameterJpeg {
    pub picture_width: u16,
    pub picture_height: u16,
    pub components: [[u8; 4]; 255],
    pub num_components: u8,
    pub color_space: u8,
    pub rotation: u32,
    pub crop_rectangle: [u16; 4],
    pub reserved: [u32; PADDING_MEDIUM - 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IqMatrixJpeg {
    pub load_quantiser_table: [u8; 4],
    pub quantiser_table: [[u8; 64]; 4],
    pub reserved: [u32; PADDING_LOW],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HuffmanJpeg {
    pub num_dc_codes: [u8; 16],
    pub dc_values: [u8; 12],
    pub num_ac_codes: [u8; 16],
    pub ac_values: [u8; 162],
    pub pad: [u8; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HuffmanTableJpeg {
    pub load_huffman_table: [u8; 2],
    pub huffman_table: [HuffmanJpeg; 2],
    pub reserved: [u32; PADDING_LOW],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SliceParameterJpeg {
    pub slice_data_size: u32,
    pub slice_data_offset: u32,
    pub slice_data_flag: u32,
    pub slice_horizontal_position: u32,
    pub slice_vertical_position: u32,
    pub components: [[u8; 3]; 4],
    pub num_components: u8,
    pub restart_interval: u16,
    pub num_mcus: u32,
    pub reserved: [u32; PADDING_LOW],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct EncPictureJpeg {
    pub reconstructed_picture: u32,
    pub picture_width: u16,
    pub picture_height: u16,
    pub coded_buf: u32,
    pub pic_flags: u32,
    pub sample_bit_depth: u8,
    pub num_scan: u8,
    pub num_components: u16,
    pub component_id: [u8; 4],
    pub quantiser_table_selector: [u8; 4],
    pub quality: u8,
    pub reserved: [u32; PADDING_LOW],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct EncSliceJpeg {
    pub restart_interval: u16,
    pub num_components: u16,
    pub components: [[u8; 3]; 4],
    pub reserved: [u32; PADDING_LOW],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct QMatrixJpeg {
    pub load_lum_quantiser_matrix: i32,
    pub load_chroma_quantiser_matrix: i32,
    pub lum_quantiser_matrix: [u8; 64],
    pub chroma_quantiser_matrix: [u8; 64],
    pub reserved: [u32; PADDING_LOW],
}

pub const PICTURE_HEVC_INVALID: u32 = 0x01;
pub const PICTURE_HEVC_LONG_TERM: u32 = 0x08;
pub const PICTURE_HEVC_ST_CURR_BEFORE: u32 = 0x10;
pub const PICTURE_HEVC_ST_CURR_AFTER: u32 = 0x20;
pub const PICTURE_HEVC_LT_CURR: u32 = 0x40;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PictureHevc {
    pub picture_id: u32,
    pub pic_order_cnt: i32,
    pub flags: u32,
    pub reserved: [u32; PADDING_LOW],
}

impl PictureHevc {
    pub fn invalid() -> Self {
        Self {
            picture_id: VA_INVALID_ID,
            pic_order_cnt: 0,
            flags: PICTURE_HEVC_INVALID,
            reserved: [0; PADDING_LOW],
        }
    }

    pub fn new(surface: u32, poc: i32, flags: u32) -> Self {
        Self {
            picture_id: surface,
            pic_order_cnt: poc,
            flags,
            reserved: [0; PADDING_LOW],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PictureRangeHevc {
    pub range_extension_pic_fields: u32,
    pub diff_cu_chroma_qp_offset_depth: u8,
    pub chroma_qp_offset_list_len_minus1: u8,
    pub log2_sao_offset_scale_luma: u8,
    pub log2_sao_offset_scale_chroma: u8,
    pub log2_max_transform_skip_block_size_minus2: u8,
    pub cb_qp_offset_list: [i8; 6],
    pub cr_qp_offset_list: [i8; 6],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PictureScreenHevc {
    pub screen_content_pic_fields: u32,
    pub palette_max_size: u8,
    pub delta_palette_max_predictor_size: u8,
    pub predictor_palette_size: u8,
    pub predictor_palette_entries: [[u16; 128]; 3],
    pub pps_act_qp_offsets: [i8; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PictureParameterHevcExtension {
    pub base: PictureParameterHevc,
    pub rext: PictureRangeHevc,
    pub scc: PictureScreenHevc,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SliceRangeHevc {
    pub luma_offset_l0: [i16; 15],
    pub chroma_offset_l0: [[i16; 2]; 15],
    pub luma_offset_l1: [i16; 15],
    pub chroma_offset_l1: [[i16; 2]; 15],
    pub slice_ext_flags: u32,
    pub slice_act_qp_offsets: [i8; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SliceParameterHevcExtension {
    pub base: SliceParameterHevc,
    pub rext: SliceRangeHevc,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PictureParameterHevc {
    pub curr_pic: PictureHevc,
    pub reference_frames: [PictureHevc; 15],
    pub pic_width_in_luma_samples: u16,
    pub pic_height_in_luma_samples: u16,
    pub pic_fields: u32,
    pub sps_max_dec_pic_buffering_minus1: u8,
    pub bit_depth_luma_minus8: u8,
    pub bit_depth_chroma_minus8: u8,
    pub pcm_sample_bit_depth_luma_minus1: u8,
    pub pcm_sample_bit_depth_chroma_minus1: u8,
    pub log2_min_luma_coding_block_size_minus3: u8,
    pub log2_diff_max_min_luma_coding_block_size: u8,
    pub log2_min_transform_block_size_minus2: u8,
    pub log2_diff_max_min_transform_block_size: u8,
    pub log2_min_pcm_luma_coding_block_size_minus3: u8,
    pub log2_diff_max_min_pcm_luma_coding_block_size: u8,
    pub max_transform_hierarchy_depth_intra: u8,
    pub max_transform_hierarchy_depth_inter: u8,
    pub init_qp_minus26: i8,
    pub diff_cu_qp_delta_depth: u8,
    pub pps_cb_qp_offset: i8,
    pub pps_cr_qp_offset: i8,
    pub log2_parallel_merge_level_minus2: u8,
    pub num_tile_columns_minus1: u8,
    pub num_tile_rows_minus1: u8,
    pub column_width_minus1: [u16; 19],
    pub row_height_minus1: [u16; 21],
    pub slice_parsing_fields: u32,
    pub log2_max_pic_order_cnt_lsb_minus4: u8,
    pub num_short_term_ref_pic_sets: u8,
    pub num_long_term_ref_pic_sps: u8,
    pub num_ref_idx_l0_default_active_minus1: u8,
    pub num_ref_idx_l1_default_active_minus1: u8,
    pub pps_beta_offset_div2: i8,
    pub pps_tc_offset_div2: i8,
    pub num_extra_slice_header_bits: u8,
    pub st_rps_bits: u32,
    pub reserved: [u32; PADDING_MEDIUM],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SliceParameterHevc {
    pub slice_data_size: u32,
    pub slice_data_offset: u32,
    pub slice_data_flag: u32,
    pub slice_data_byte_offset: u32,
    pub slice_segment_address: u32,
    pub ref_pic_list: [[u8; 15]; 2],
    pub long_slice_flags: u32,
    pub collocated_ref_idx: u8,
    pub num_ref_idx_l0_active_minus1: u8,
    pub num_ref_idx_l1_active_minus1: u8,
    pub slice_qp_delta: i8,
    pub slice_cb_qp_offset: i8,
    pub slice_cr_qp_offset: i8,
    pub slice_beta_offset_div2: i8,
    pub slice_tc_offset_div2: i8,
    pub luma_log2_weight_denom: u8,
    pub delta_chroma_log2_weight_denom: i8,
    pub delta_luma_weight_l0: [i8; 15],
    pub luma_offset_l0: [i8; 15],
    pub delta_chroma_weight_l0: [[i8; 2]; 15],
    pub chroma_offset_l0: [[i8; 2]; 15],
    pub delta_luma_weight_l1: [i8; 15],
    pub luma_offset_l1: [i8; 15],
    pub delta_chroma_weight_l1: [[i8; 2]; 15],
    pub chroma_offset_l1: [[i8; 2]; 15],
    pub five_minus_max_num_merge_cand: u8,
    pub num_entry_point_offsets: u16,
    pub entry_offset_to_subset_array: u16,
    pub slice_data_num_emu_prevn_bytes: u16,
    pub reserved: [u32; PADDING_LOW - 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IqMatrixHevc {
    pub scaling_list_4x4: [[u8; 16]; 6],
    pub scaling_list_8x8: [[u8; 64]; 6],
    pub scaling_list_16x16: [[u8; 64]; 6],
    pub scaling_list_32x32: [[u8; 64]; 2],
    pub scaling_list_dc_16x16: [u8; 6],
    pub scaling_list_dc_32x32: [u8; 2],
    pub reserved: [u32; PADDING_LOW],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct EncSequenceVp9 {
    pub max_frame_width: u32,
    pub max_frame_height: u32,
    pub kf_auto: u32,
    pub kf_min_dist: u32,
    pub kf_max_dist: u32,
    pub bits_per_second: u32,
    pub intra_period: u32,
    pub reserved: [u32; PADDING_LOW],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct EncPictureVp9 {
    pub frame_width_src: u32,
    pub frame_height_src: u32,
    pub frame_width_dst: u32,
    pub frame_height_dst: u32,
    pub reconstructed_frame: u32,
    pub reference_frames: [u32; 8],
    pub coded_buf: u32,
    pub ref_flags: u32,
    pub pic_flags: u32,
    pub refresh_frame_flags: u8,
    pub luma_ac_qindex: u8,
    pub luma_dc_qindex_delta: i8,
    pub chroma_ac_qindex_delta: i8,
    pub chroma_dc_qindex_delta: i8,
    pub filter_level: u8,
    pub sharpness_level: u8,
    pub ref_lf_delta: [i8; 4],
    pub mode_lf_delta: [i8; 2],
    pub bit_offsets: [u16; 7],
    pub log2_tile_rows: u8,
    pub log2_tile_columns: u8,
    pub skip_frame_flag: u8,
    pub number_skip_frames: u8,
    pub skip_frames_size: u32,
    pub reserved: [u32; 8],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct EncSequenceHevc {
    pub general_profile_idc: u8,
    pub general_level_idc: u8,
    pub general_tier_flag: u8,
    pub intra_period: u32,
    pub intra_idr_period: u32,
    pub ip_period: u32,
    pub bits_per_second: u32,
    pub pic_width_in_luma_samples: u16,
    pub pic_height_in_luma_samples: u16,
    pub seq_fields: u32,
    pub log2_min_luma_coding_block_size_minus3: u8,
    pub log2_diff_max_min_luma_coding_block_size: u8,
    pub log2_min_transform_block_size_minus2: u8,
    pub log2_diff_max_min_transform_block_size: u8,
    pub max_transform_hierarchy_depth_inter: u8,
    pub max_transform_hierarchy_depth_intra: u8,
    pub pcm_sample_bit_depth_luma_minus1: u32,
    pub pcm_sample_bit_depth_chroma_minus1: u32,
    pub log2_min_pcm_luma_coding_block_size_minus3: u32,
    pub log2_max_pcm_luma_coding_block_size_minus3: u32,
    pub vui_parameters_present_flag: u8,
    pub vui_fields: u32,
    pub aspect_ratio_idc: u8,
    pub sar_width: u32,
    pub sar_height: u32,
    pub vui_num_units_in_tick: u32,
    pub vui_time_scale: u32,
    pub min_spatial_segmentation_idc: u16,
    pub max_bytes_per_pic_denom: u8,
    pub max_bits_per_min_cu_denom: u8,
    pub scc_fields: u32,
    pub reserved: [u32; PADDING_MEDIUM - 1],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct EncPictureHevc {
    pub decoded_curr_pic: PictureHevc,
    pub reference_frames: [PictureHevc; 15],
    pub coded_buf: u32,
    pub collocated_ref_pic_index: u8,
    pub last_picture: u8,
    pub pic_init_qp: u8,
    pub diff_cu_qp_delta_depth: u8,
    pub pps_cb_qp_offset: i8,
    pub pps_cr_qp_offset: i8,
    pub num_tile_columns_minus1: u8,
    pub num_tile_rows_minus1: u8,
    pub column_width_minus1: [u8; 19],
    pub row_height_minus1: [u8; 21],
    pub log2_parallel_merge_level_minus2: u8,
    pub ctu_max_bitsize_allowed: u8,
    pub num_ref_idx_l0_default_active_minus1: u8,
    pub num_ref_idx_l1_default_active_minus1: u8,
    pub slice_pic_parameter_set_id: u8,
    pub nal_unit_type: u8,
    pub pic_fields: u32,
    pub hierarchical_level_plus1: u8,
    pub va_byte_reserved: u8,
    pub scc_fields: u16,
    pub reserved: [u32; 15],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct EncSliceHevc {
    pub slice_segment_address: u32,
    pub num_ctu_in_slice: u32,
    pub slice_type: u8,
    pub slice_pic_parameter_set_id: u8,
    pub num_ref_idx_l0_active_minus1: u8,
    pub num_ref_idx_l1_active_minus1: u8,
    pub ref_pic_list0: [PictureHevc; 15],
    pub ref_pic_list1: [PictureHevc; 15],
    pub luma_log2_weight_denom: u8,
    pub delta_chroma_log2_weight_denom: i8,
    pub delta_luma_weight_l0: [i8; 15],
    pub luma_offset_l0: [i8; 15],
    pub delta_chroma_weight_l0: [[i8; 2]; 15],
    pub chroma_offset_l0: [[i8; 2]; 15],
    pub delta_luma_weight_l1: [i8; 15],
    pub luma_offset_l1: [i8; 15],
    pub delta_chroma_weight_l1: [[i8; 2]; 15],
    pub chroma_offset_l1: [[i8; 2]; 15],
    pub max_num_merge_cand: u8,
    pub slice_qp_delta: i8,
    pub slice_cb_qp_offset: i8,
    pub slice_cr_qp_offset: i8,
    pub slice_beta_offset_div2: i8,
    pub slice_tc_offset_div2: i8,
    pub slice_fields: u32,
    pub pred_weight_table_bit_offset: u32,
    pub pred_weight_table_bit_length: u32,
    pub reserved: [u32; PADDING_MEDIUM - 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PictureParameterVp9 {
    pub frame_width: u16,
    pub frame_height: u16,
    pub reference_frames: [u32; 8],
    pub pic_fields: u32,
    pub filter_level: u8,
    pub sharpness_level: u8,
    pub log2_tile_rows: u8,
    pub log2_tile_columns: u8,
    pub frame_header_length_in_bytes: u8,
    pub first_partition_size: u16,
    pub mb_segment_tree_probs: [u8; 7],
    pub segment_pred_probs: [u8; 3],
    pub profile: u8,
    pub bit_depth: u8,
    pub reserved: [u32; PADDING_MEDIUM],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SegmentParameterVp9 {
    pub segment_flags: u16,
    pub filter_level: [[u8; 2]; 4],
    pub luma_ac_quant_scale: i16,
    pub luma_dc_quant_scale: i16,
    pub chroma_ac_quant_scale: i16,
    pub chroma_dc_quant_scale: i16,
    pub reserved: [u32; PADDING_LOW],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SliceParameterVp9 {
    pub slice_data_size: u32,
    pub slice_data_offset: u32,
    pub slice_data_flag: u32,
    pub seg_param: [SegmentParameterVp9; 8],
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

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WarpedMotionAv1 {
    pub wmtype: u32,
    pub wmmat: [i32; 8],
    pub invalid: u8,
    pub reserved: [u32; PADDING_LOW],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PictureParameterAv1 {
    pub profile: u8,
    pub order_hint_bits_minus_1: u8,
    pub bit_depth_idx: u8,
    pub matrix_coefficients: u8,
    pub seq_info_fields: u32,
    pub current_frame: u32,
    pub current_display_picture: u32,
    pub anchor_frames_num: u8,
    pub anchor_frames_list: *mut u32,
    pub frame_width_minus1: u16,
    pub frame_height_minus1: u16,
    pub output_frame_width_in_tiles_minus_1: u16,
    pub output_frame_height_in_tiles_minus_1: u16,
    pub ref_frame_map: [u32; 8],
    pub ref_frame_idx: [u8; 7],
    pub primary_ref_frame: u8,
    pub order_hint: u8,
    pub segment_info_fields: u32,
    pub feature_data: [[i16; 8]; 8],
    pub feature_mask: [u8; 8],
    pub segment_reserved: [u32; PADDING_LOW],
    pub film_grain_info: [u32; 44],
    pub tile_cols: u8,
    pub tile_rows: u8,
    pub width_in_sbs_minus_1: [u16; 63],
    pub height_in_sbs_minus_1: [u16; 63],
    pub tile_count_minus_1: u16,
    pub context_update_tile_id: u16,
    pub pic_info_fields: u32,
    pub superres_scale_denominator: u8,
    pub interp_filter: u8,
    pub filter_level: [u8; 2],
    pub filter_level_u: u8,
    pub filter_level_v: u8,
    pub loop_filter_info_fields: u8,
    pub ref_deltas: [i8; 8],
    pub mode_deltas: [i8; 2],
    pub base_qindex: u8,
    pub y_dc_delta_q: i8,
    pub u_dc_delta_q: i8,
    pub u_ac_delta_q: i8,
    pub v_dc_delta_q: i8,
    pub v_ac_delta_q: i8,
    pub qmatrix_fields: u16,
    pub mode_control_fields: u32,
    pub cdef_damping_minus_3: u8,
    pub cdef_bits: u8,
    pub cdef_y_strengths: [u8; 8],
    pub cdef_uv_strengths: [u8; 8],
    pub loop_restoration_fields: u16,
    pub wm: [WarpedMotionAv1; 7],
    pub reserved: [u32; PADDING_MEDIUM],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SliceParameterAv1 {
    pub slice_data_size: u32,
    pub slice_data_offset: u32,
    pub slice_data_flag: u32,
    pub tile_row: u16,
    pub tile_column: u16,
    pub tg_start: u16,
    pub tg_end: u16,
    pub anchor_frame_idx: u8,
    pub tile_idx_in_tile_list: u16,
    pub reserved: [u32; PADDING_LOW],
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
        assert_eq!(size_of::<EncSequenceVp9>(), 44);
        assert_eq!(size_of::<EncPictureVp9>(), 132);
        assert_eq!(size_of::<PackedHeaderParameter>(), 28);
        assert_eq!(size_of::<crate::vaapi::ffi::Image>(), 120);
        assert_eq!(size_of::<crate::vaapi::ffi::CodedSegment>(), 48);
        assert_eq!(size_of::<crate::vaapi::ffi::DrmPrimeDescriptor>(), 312);
        assert_eq!(size_of::<MiscRateControl>(), 60);
        assert_eq!(size_of::<MiscFrameRate>(), 24);
        assert_eq!(size_of::<MiscHrd>(), 24);
        assert_eq!(size_of::<PictureHevc>(), 28);
        assert_eq!(size_of::<PictureParameterJpeg>(), 1060);
        assert_eq!(size_of::<IqMatrixJpeg>(), 276);
        assert_eq!(size_of::<HuffmanTableJpeg>(), 436);
        assert_eq!(size_of::<SliceParameterJpeg>(), 56);
        assert_eq!(size_of::<EncPictureJpeg>(), 48);
        assert_eq!(size_of::<EncSliceJpeg>(), 32);
        assert_eq!(size_of::<QMatrixJpeg>(), 152);
        assert_eq!(size_of::<PictureParameterHevc>(), 604);
        assert_eq!(
            std::mem::offset_of!(PictureParameterHevc, slice_parsing_fields),
            556
        );
        assert_eq!(std::mem::offset_of!(PictureParameterHevc, st_rps_bits), 568);
        assert_eq!(size_of::<SliceParameterHevc>(), 264);
        assert_eq!(
            std::mem::offset_of!(SliceParameterHevc, long_slice_flags),
            52
        );
        assert_eq!(
            std::mem::offset_of!(SliceParameterHevc, num_entry_point_offsets),
            248
        );
        assert_eq!(size_of::<IqMatrixHevc>(), 1016);
        assert_eq!(size_of::<PictureParameterVp9>(), 92);
        assert_eq!(std::mem::offset_of!(PictureParameterVp9, pic_fields), 36);
        assert_eq!(
            std::mem::offset_of!(PictureParameterVp9, first_partition_size),
            46
        );
        assert_eq!(std::mem::offset_of!(PictureParameterVp9, profile), 58);
        assert_eq!(size_of::<SegmentParameterVp9>(), 36);
        assert_eq!(
            std::mem::offset_of!(SegmentParameterVp9, luma_ac_quant_scale),
            10
        );
        assert_eq!(size_of::<SliceParameterVp9>(), 316);
        assert_eq!(size_of::<EncSequenceHevc>(), 116);
        assert_eq!(std::mem::offset_of!(EncSequenceHevc, seq_fields), 24);
        assert_eq!(std::mem::offset_of!(EncSequenceHevc, vui_fields), 56);
        assert_eq!(std::mem::offset_of!(EncSequenceHevc, scc_fields), 84);
        assert_eq!(size_of::<EncPictureHevc>(), 576);
        assert_eq!(std::mem::offset_of!(EncPictureHevc, coded_buf), 448);
        assert_eq!(std::mem::offset_of!(EncPictureHevc, pic_fields), 508);
        assert_eq!(std::mem::offset_of!(EncPictureHevc, scc_fields), 514);
        assert_eq!(size_of::<EncSliceHevc>(), 1076);
        assert_eq!(std::mem::offset_of!(EncSliceHevc, ref_pic_list0), 12);
        assert_eq!(std::mem::offset_of!(EncSliceHevc, max_num_merge_cand), 1034);
        assert_eq!(std::mem::offset_of!(EncSliceHevc, slice_fields), 1040);
        assert_eq!(size_of::<PictureParameterAv1>(), 1160);
        assert_eq!(size_of::<WarpedMotionAv1>(), 56);
        assert_eq!(size_of::<SliceParameterAv1>(), 40);
        for (actual, header) in [
            (std::mem::offset_of!(PictureParameterAv1, current_frame), 8),
            (
                std::mem::offset_of!(PictureParameterAv1, anchor_frames_list),
                24,
            ),
            (
                std::mem::offset_of!(PictureParameterAv1, frame_width_minus1),
                32,
            ),
            (std::mem::offset_of!(PictureParameterAv1, ref_frame_map), 40),
            (
                std::mem::offset_of!(PictureParameterAv1, segment_info_fields),
                84,
            ),
            (
                std::mem::offset_of!(PictureParameterAv1, film_grain_info),
                240,
            ),
            (std::mem::offset_of!(PictureParameterAv1, tile_cols), 416),
            (
                std::mem::offset_of!(PictureParameterAv1, context_update_tile_id),
                672,
            ),
            (
                std::mem::offset_of!(PictureParameterAv1, pic_info_fields),
                676,
            ),
            (std::mem::offset_of!(PictureParameterAv1, ref_deltas), 687),
            (
                std::mem::offset_of!(PictureParameterAv1, qmatrix_fields),
                704,
            ),
            (
                std::mem::offset_of!(PictureParameterAv1, mode_control_fields),
                708,
            ),
            (
                std::mem::offset_of!(PictureParameterAv1, cdef_y_strengths),
                714,
            ),
            (
                std::mem::offset_of!(PictureParameterAv1, loop_restoration_fields),
                730,
            ),
            (std::mem::offset_of!(PictureParameterAv1, wm), 732),
            (std::mem::offset_of!(SliceParameterAv1, tile_row), 12),
        ] {
            assert_eq!(actual, header);
        }
    }
}
