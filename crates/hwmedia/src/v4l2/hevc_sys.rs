pub const DPB_ENTRIES: usize = 16;

pub const SPS_FLAG_SEPARATE_COLOUR_PLANE: u64 = 1 << 0;
pub const SPS_FLAG_SCALING_LIST_ENABLED: u64 = 1 << 1;
pub const SPS_FLAG_AMP_ENABLED: u64 = 1 << 2;
pub const SPS_FLAG_SAMPLE_ADAPTIVE_OFFSET: u64 = 1 << 3;
pub const SPS_FLAG_PCM_ENABLED: u64 = 1 << 4;
pub const SPS_FLAG_PCM_LOOP_FILTER_DISABLED: u64 = 1 << 5;
pub const SPS_FLAG_LONG_TERM_REF_PICS_PRESENT: u64 = 1 << 6;
pub const SPS_FLAG_TEMPORAL_MVP_ENABLED: u64 = 1 << 7;
pub const SPS_FLAG_STRONG_INTRA_SMOOTHING: u64 = 1 << 8;

pub const PPS_FLAG_DEPENDENT_SLICE_SEGMENT: u64 = 1 << 0;
pub const PPS_FLAG_OUTPUT_FLAG_PRESENT: u64 = 1 << 1;
pub const PPS_FLAG_SIGN_DATA_HIDING: u64 = 1 << 2;
pub const PPS_FLAG_CABAC_INIT_PRESENT: u64 = 1 << 3;
pub const PPS_FLAG_CONSTRAINED_INTRA_PRED: u64 = 1 << 4;
pub const PPS_FLAG_TRANSFORM_SKIP: u64 = 1 << 5;
pub const PPS_FLAG_CU_QP_DELTA: u64 = 1 << 6;
pub const PPS_FLAG_SLICE_CHROMA_QP_OFFSETS_PRESENT: u64 = 1 << 7;
pub const PPS_FLAG_WEIGHTED_PRED: u64 = 1 << 8;
pub const PPS_FLAG_WEIGHTED_BIPRED: u64 = 1 << 9;
pub const PPS_FLAG_TRANSQUANT_BYPASS: u64 = 1 << 10;
pub const PPS_FLAG_TILES: u64 = 1 << 11;
pub const PPS_FLAG_ENTROPY_CODING_SYNC: u64 = 1 << 12;
pub const PPS_FLAG_LOOP_FILTER_ACROSS_TILES: u64 = 1 << 13;
pub const PPS_FLAG_LOOP_FILTER_ACROSS_SLICES: u64 = 1 << 14;
pub const PPS_FLAG_DEBLOCKING_OVERRIDE: u64 = 1 << 15;
pub const PPS_FLAG_DISABLE_DEBLOCKING: u64 = 1 << 16;
pub const PPS_FLAG_LISTS_MODIFICATION_PRESENT: u64 = 1 << 17;
pub const PPS_FLAG_SLICE_HEADER_EXTENSION: u64 = 1 << 18;
pub const PPS_FLAG_DEBLOCKING_CONTROL_PRESENT: u64 = 1 << 19;
pub const PPS_FLAG_UNIFORM_SPACING: u64 = 1 << 20;

pub const SLICE_FLAG_SAO_LUMA: u64 = 1 << 0;
pub const SLICE_FLAG_SAO_CHROMA: u64 = 1 << 1;
pub const SLICE_FLAG_TEMPORAL_MVP: u64 = 1 << 2;
pub const SLICE_FLAG_MVD_L1_ZERO: u64 = 1 << 3;
pub const SLICE_FLAG_CABAC_INIT: u64 = 1 << 4;
pub const SLICE_FLAG_COLLOCATED_FROM_L0: u64 = 1 << 5;
pub const SLICE_FLAG_DEBLOCKING_DISABLED: u64 = 1 << 7;
pub const SLICE_FLAG_LOOP_FILTER_ACROSS_SLICES: u64 = 1 << 8;
pub const SLICE_FLAG_DEPENDENT: u64 = 1 << 9;

pub const DECODE_FLAG_IRAP: u64 = 1;
pub const DECODE_FLAG_IDR: u64 = 2;
pub const DECODE_FLAG_NO_OUTPUT_OF_PRIOR: u64 = 4;

pub const DPB_LONG_TERM: u8 = 1;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct HevcSps {
    pub video_parameter_set_id: u8,
    pub seq_parameter_set_id: u8,
    pub pic_width_in_luma_samples: u16,
    pub pic_height_in_luma_samples: u16,
    pub bit_depth_luma_minus8: u8,
    pub bit_depth_chroma_minus8: u8,
    pub log2_max_pic_order_cnt_lsb_minus4: u8,
    pub sps_max_dec_pic_buffering_minus1: u8,
    pub sps_max_num_reorder_pics: u8,
    pub sps_max_latency_increase_plus1: u8,
    pub log2_min_luma_coding_block_size_minus3: u8,
    pub log2_diff_max_min_luma_coding_block_size: u8,
    pub log2_min_luma_transform_block_size_minus2: u8,
    pub log2_diff_max_min_luma_transform_block_size: u8,
    pub max_transform_hierarchy_depth_inter: u8,
    pub max_transform_hierarchy_depth_intra: u8,
    pub pcm_sample_bit_depth_luma_minus1: u8,
    pub pcm_sample_bit_depth_chroma_minus1: u8,
    pub log2_min_pcm_luma_coding_block_size_minus3: u8,
    pub log2_diff_max_min_pcm_luma_coding_block_size: u8,
    pub num_short_term_ref_pic_sets: u8,
    pub num_long_term_ref_pics_sps: u8,
    pub chroma_format_idc: u8,
    pub sps_max_sub_layers_minus1: u8,
    pub reserved: [u8; 6],
    pub flags: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct HevcPps {
    pub pic_parameter_set_id: u8,
    pub num_extra_slice_header_bits: u8,
    pub num_ref_idx_l0_default_active_minus1: u8,
    pub num_ref_idx_l1_default_active_minus1: u8,
    pub init_qp_minus26: i8,
    pub diff_cu_qp_delta_depth: u8,
    pub pps_cb_qp_offset: i8,
    pub pps_cr_qp_offset: i8,
    pub num_tile_columns_minus1: u8,
    pub num_tile_rows_minus1: u8,
    pub column_width_minus1: [u8; 20],
    pub row_height_minus1: [u8; 22],
    pub pps_beta_offset_div2: i8,
    pub pps_tc_offset_div2: i8,
    pub log2_parallel_merge_level_minus2: u8,
    pub reserved: u8,
    pub flags: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct HevcDpbEntry {
    pub timestamp: u64,
    pub flags: u8,
    pub field_pic: u8,
    pub reserved: u16,
    pub pic_order_cnt_val: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HevcPredWeightTable {
    pub luma_log2_weight_denom: u8,
    pub delta_chroma_log2_weight_denom: i8,
    pub delta_luma_weight_l0: [i8; DPB_ENTRIES],
    pub luma_offset_l0: [i8; DPB_ENTRIES],
    pub delta_chroma_weight_l0: [[i8; 2]; DPB_ENTRIES],
    pub chroma_offset_l0: [[i8; 2]; DPB_ENTRIES],
    pub delta_luma_weight_l1: [i8; DPB_ENTRIES],
    pub luma_offset_l1: [i8; DPB_ENTRIES],
    pub delta_chroma_weight_l1: [[i8; 2]; DPB_ENTRIES],
    pub chroma_offset_l1: [[i8; 2]; DPB_ENTRIES],
}

impl Default for HevcPredWeightTable {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HevcSliceParams {
    pub bit_size: u32,
    pub data_byte_offset: u32,
    pub num_entry_point_offsets: u32,
    pub nal_unit_type: u8,
    pub nuh_temporal_id_plus1: u8,
    pub slice_type: u8,
    pub colour_plane_id: u8,
    pub slice_pic_order_cnt: i32,
    pub num_ref_idx_l0_active_minus1: u8,
    pub num_ref_idx_l1_active_minus1: u8,
    pub collocated_ref_idx: u8,
    pub five_minus_max_num_merge_cand: u8,
    pub slice_qp_delta: i8,
    pub slice_cb_qp_offset: i8,
    pub slice_cr_qp_offset: i8,
    pub slice_act_y_qp_offset: i8,
    pub slice_act_cb_qp_offset: i8,
    pub slice_act_cr_qp_offset: i8,
    pub slice_beta_offset_div2: i8,
    pub slice_tc_offset_div2: i8,
    pub pic_struct: u8,
    pub reserved0: [u8; 3],
    pub slice_segment_addr: u32,
    pub ref_idx_l0: [u8; DPB_ENTRIES],
    pub ref_idx_l1: [u8; DPB_ENTRIES],
    pub short_term_ref_pic_set_size: u16,
    pub long_term_ref_pic_set_size: u16,
    pub pred_weight_table: HevcPredWeightTable,
    pub reserved1: [u8; 2],
    pub flags: u64,
}

impl Default for HevcSliceParams {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HevcDecodeParams {
    pub pic_order_cnt_val: i32,
    pub short_term_ref_pic_set_size: u16,
    pub long_term_ref_pic_set_size: u16,
    pub num_active_dpb_entries: u8,
    pub num_poc_st_curr_before: u8,
    pub num_poc_st_curr_after: u8,
    pub num_poc_lt_curr: u8,
    pub poc_st_curr_before: [u8; DPB_ENTRIES],
    pub poc_st_curr_after: [u8; DPB_ENTRIES],
    pub poc_lt_curr: [u8; DPB_ENTRIES],
    pub num_delta_pocs_of_ref_rps_idx: u8,
    pub reserved: [u8; 3],
    pub dpb: [HevcDpbEntry; DPB_ENTRIES],
    pub flags: u64,
}

impl Default for HevcDecodeParams {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HevcScalingMatrix {
    pub scaling_list_4x4: [[u8; 16]; 6],
    pub scaling_list_8x8: [[u8; 64]; 6],
    pub scaling_list_16x16: [[u8; 64]; 6],
    pub scaling_list_32x32: [[u8; 64]; 2],
    pub scaling_list_dc_coef_16x16: [u8; 6],
    pub scaling_list_dc_coef_32x32: [u8; 2],
}

#[cfg(all(test, target_pointer_width = "64"))]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    fn control_payload_sizes_match_the_kernel_header() {
        assert_eq!(size_of::<HevcSps>(), 40);
        assert_eq!(size_of::<HevcPps>(), 64);
        assert_eq!(size_of::<HevcSliceParams>(), 280);
        assert_eq!(size_of::<HevcDecodeParams>(), 328);
        assert_eq!(size_of::<HevcScalingMatrix>(), 1000);
        assert_eq!(size_of::<HevcDpbEntry>(), 16);
        assert_eq!(size_of::<HevcPredWeightTable>(), 194);
    }

    #[test]
    fn control_payload_offsets_match_the_kernel_header() {
        assert_eq!(offset_of!(HevcSps, flags), 32);
        assert_eq!(offset_of!(HevcPps, flags), 56);
        assert_eq!(offset_of!(HevcSliceParams, slice_pic_order_cnt), 16);
        assert_eq!(offset_of!(HevcSliceParams, slice_segment_addr), 36);
        assert_eq!(offset_of!(HevcSliceParams, ref_idx_l0), 40);
        assert_eq!(offset_of!(HevcSliceParams, short_term_ref_pic_set_size), 72);
        assert_eq!(offset_of!(HevcSliceParams, pred_weight_table), 76);
        assert_eq!(offset_of!(HevcSliceParams, flags), 272);
        assert_eq!(offset_of!(HevcDecodeParams, dpb), 64);
        assert_eq!(offset_of!(HevcDecodeParams, flags), 320);
    }
}
