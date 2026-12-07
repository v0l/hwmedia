use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::Arc;

use ash::vk;

use crate::parse::bits::{split_annex_b, split_length_prefixed};
use crate::parse::hevc::*;
use crate::{
    Chunk, ColorSpace, Error, Event, FlushId, FrameData, Instance, Layer, Matrix, NativeFrame,
    NativeKind, OutputFormat, Packaging, Range, Result, SideData, SubmitError, VideoDecoderConfig,
    VideoFrame,
};

use super::context::Context;
use super::engine::{query_limits, Decode, Engine, Limits, Reference};
use super::images::{Pool, Pooled, Profile};

const OUTPUT_CAP: usize = 8;
const LEVEL_5_1: u32 = 8;

struct DpbFrame {
    slot: Option<usize>,
    output: Arc<Pooled>,
    poc: i32,
    reference: bool,
    long: bool,
    waiting: bool,
    latency: u32,
    pts: i64,
    duration: Option<i64>,
    size: (u32, u32),
    color: ColorSpace,
}

#[derive(Default)]
struct RefSets {
    st_before: Vec<usize>,
    st_after: Vec<usize>,
    lt_curr: Vec<usize>,
}

struct Active {
    engine: Engine,
    pool: Arc<Pool>,
    key: (u32, u32, u32),
}

pub(crate) struct HevcDecoder {
    ctx: Arc<Context>,
    cfg: VideoDecoderConfig,
    active: Option<Active>,
    sps: HashMap<u32, Sps>,
    pps: HashMap<u32, Pps>,
    params_dirty: bool,
    dpb: Vec<DpbFrame>,
    events: VecDeque<Event<VideoFrame>>,
    queued_outputs: usize,
    next_flush: u64,
    need_key: bool,
    need_more: bool,
    failed: Option<Error>,
    closed: bool,
    first_picture: bool,
    skip_rasl: bool,
    prev_tid0_poc: i32,
    reorder: usize,
    max_latency: Option<u32>,
    dpb_size: usize,
    display: (u32, u32),
    color: ColorSpace,
}

pub(crate) fn limits_for(ctx: &Context, profile_idc: u32) -> Result<(Arc<Profile>, Limits)> {
    let profile = Profile::h265(profile_idc);
    let mut decode = vk::VideoDecodeCapabilitiesKHR::default();
    let mut h265 = vk::VideoDecodeH265CapabilitiesKHR::default();
    let mut caps = vk::VideoCapabilitiesKHR::default()
        .push_next(&mut decode)
        .push_next(&mut h265);
    let limits = query_limits(ctx, &profile, &mut caps)?;
    Ok((profile, limits))
}

fn scaling_of(lists: &ScalingList) -> vk::native::StdVideoH265ScalingLists {
    vk::native::StdVideoH265ScalingLists {
        ScalingList4x4: lists.l4,
        ScalingList8x8: lists.l8,
        ScalingList16x16: lists.l16,
        ScalingList32x32: lists.l32,
        ScalingListDCCoef16x16: lists.dc16,
        ScalingListDCCoef32x32: lists.dc32,
    }
}

fn rps_of(set: &ShortTermRps) -> vk::native::StdVideoH265ShortTermRefPicSet {
    let mut out: vk::native::StdVideoH265ShortTermRefPicSet = unsafe { std::mem::zeroed() };
    out.num_negative_pics = set.negative.len() as u8;
    out.num_positive_pics = set.positive.len() as u8;
    let mut previous = 0i32;
    for (i, (delta, used)) in set.negative.iter().enumerate() {
        let magnitude = -*delta;
        out.delta_poc_s0_minus1[i] = (magnitude - previous - 1) as u16;
        previous = magnitude;
        if *used {
            out.used_by_curr_pic_s0_flag |= 1 << i;
        }
    }
    previous = 0;
    for (i, (delta, used)) in set.positive.iter().enumerate() {
        out.delta_poc_s1_minus1[i] = (*delta - previous - 1) as u16;
        previous = *delta;
        if *used {
            out.used_by_curr_pic_s1_flag |= 1 << i;
        }
    }
    out
}

impl HevcDecoder {
    pub fn open(ctx: &Arc<Context>, cfg: VideoDecoderConfig) -> Result<Self> {
        let mut decoder = HevcDecoder {
            ctx: ctx.clone(),
            cfg,
            active: None,
            sps: HashMap::new(),
            pps: HashMap::new(),
            params_dirty: false,
            dpb: Vec::new(),
            events: VecDeque::new(),
            queued_outputs: 0,
            next_flush: 1,
            need_key: true,
            need_more: false,
            failed: None,
            closed: false,
            first_picture: true,
            skip_rasl: false,
            prev_tid0_poc: 0,
            reorder: 0,
            max_latency: None,
            dpb_size: 1,
            display: (0, 0),
            color: ColorSpace::default(),
        };
        let sets: Vec<Vec<u8>> = decoder
            .cfg
            .side_data
            .iter()
            .flat_map(|s| match s {
                SideData::ParameterSets(sets) => sets.clone(),
                _ => Vec::new(),
            })
            .collect();
        for set in sets {
            decoder.ingest_parameter_set(&set);
        }
        Ok(decoder)
    }

    fn ingest_parameter_set(&mut self, nal: &[u8]) {
        if nal.len() < 3 {
            return;
        }
        match nal_type(nal) {
            NAL_SPS => {
                if let Some(sps) = parse_sps(nal) {
                    self.sps.insert(sps.id, sps);
                    self.params_dirty = true;
                }
            }
            NAL_PPS => {
                if let Some(pps) = parse_pps(nal) {
                    self.pps.insert(pps.id, pps);
                    self.params_dirty = true;
                }
            }
            _ => {}
        }
    }

    fn split<'a>(&self, data: &'a [u8]) -> Vec<&'a [u8]> {
        match self.cfg.packaging {
            Packaging::AnnexB => split_annex_b(data),
            Packaging::LengthPrefixed => split_length_prefixed(data, 4),
        }
    }

    fn decode_access_unit(&mut self, chunk: &Chunk) -> Result<()> {
        for side in &chunk.side_data {
            if let SideData::ParameterSets(sets) = side {
                for set in sets {
                    self.ingest_parameter_set(set);
                }
            }
        }
        let nals = self.split(&chunk.data);
        let mut group: Vec<(SliceHeader, &[u8])> = Vec::new();
        let mut group_sets: Option<(Sps, Pps)> = None;
        for nal in nals {
            if nal.len() < 3 {
                continue;
            }
            let kind = nal_type(nal);
            match kind {
                NAL_VPS => {}
                NAL_SPS | NAL_PPS => self.ingest_parameter_set(nal),
                36 | 37 => {
                    if let Some((s, p)) = group_sets.take() {
                        self.decode_picture(&group, &s, &p, chunk)?;
                        group.clear();
                    }
                    self.first_picture = true;
                }
                0..=9 | 16..=21 => {
                    let sps_map = &self.sps;
                    let pps_map = &self.pps;
                    let (header, sps, pps) = parse_slice_header(
                        nal,
                        |id| sps_map.get(&id).cloned(),
                        |id| pps_map.get(&id).cloned(),
                        group.last().map(|(h, _)| h),
                    )
                    .map_err(Error::invalid_state)?;
                    if header.first_slice {
                        if let Some((s, p)) = group_sets.take() {
                            self.decode_picture(&group, &s, &p, chunk)?;
                            group.clear();
                        }
                    }
                    if group.is_empty() {
                        if !header.first_slice {
                            continue;
                        }
                        group_sets = Some((sps, pps));
                    }
                    group.push((header, nal));
                }
                _ => {}
            }
        }
        if let Some((s, p)) = group_sets {
            self.decode_picture(&group, &s, &p, chunk)?;
        }
        Ok(())
    }

    fn color_of(&self, sps: &Sps) -> ColorSpace {
        let mut color = self.cfg.color;
        if let Some(full) = sps.full_range {
            color.range = if full { Range::Full } else { Range::Limited };
        }
        if let Some(m) = sps.matrix_coefficients {
            color.matrix = match m {
                1 => Matrix::Bt709,
                5 | 6 => Matrix::Bt601,
                9 => Matrix::Bt2020,
                _ => color.matrix,
            };
        }
        color
    }

    fn ensure_engine(&mut self, sps: &Sps) -> Result<()> {
        let key = (sps.width, sps.height, sps.max_dec_pic_buffering);
        if self.active.as_ref().is_some_and(|a| a.key == key) {
            return Ok(());
        }
        if sps.chroma_format_idc != 1
            || sps.bit_depth_luma != 8
            || sps.bit_depth_chroma != 8
            || sps.profile_idc > 3
        {
            return Err(Error::unsupported(
                Layer::Capability,
                "only 8 bit 4:2:0 HEVC is decoded",
            ));
        }
        self.bump_all();
        self.dpb.clear();
        self.active = None;
        let (profile, limits) = limits_for(&self.ctx, 1)?;
        let extent = vk::Extent2D {
            width: sps.width,
            height: sps.height,
        };
        if extent.width < limits.min_extent.width
            || extent.height < limits.min_extent.height
            || extent.width > limits.max_extent.width
            || extent.height > limits.max_extent.height
        {
            return Err(Error::unsupported(
                Layer::Capability,
                format!(
                    "{}x{} is outside the decode limits of this device",
                    extent.width, extent.height
                ),
            ));
        }
        let refs = sps.max_dec_pic_buffering.max(1);
        let slots = (refs + 1).min(limits.max_dpb_slots);
        let engine = Engine::new(
            &self.ctx,
            &profile,
            limits,
            extent,
            slots,
            refs.min(limits.max_active_references),
        )?;
        let pool = Pool::new(&self.ctx, &profile, extent);
        self.active = Some(Active { engine, pool, key });
        self.params_dirty = true;
        self.dpb_size = sps.max_dec_pic_buffering as usize;
        self.display = sps.display_size();
        self.color = self.color_of(sps);
        self.events
            .push_back(Event::FormatChanged(OutputFormat::Video {
                width: self.display.0,
                height: self.display.1,
                color: self.color,
            }));
        Ok(())
    }

    fn upload_parameters(&mut self) -> Result<()> {
        if !self.params_dirty {
            return Ok(());
        }
        let ids: Vec<u32> = self.sps.keys().copied().collect();
        let sps_lists: HashMap<u32, vk::native::StdVideoH265ScalingLists> = self
            .sps
            .iter()
            .filter_map(|(id, s)| s.scaling.as_ref().map(|l| (*id, scaling_of(l))))
            .collect();
        let pps_lists: HashMap<u32, vk::native::StdVideoH265ScalingLists> = self
            .pps
            .iter()
            .filter_map(|(id, p)| p.scaling.as_ref().map(|l| (*id, scaling_of(l))))
            .collect();
        let rps: HashMap<u32, Vec<vk::native::StdVideoH265ShortTermRefPicSet>> = self
            .sps
            .iter()
            .map(|(id, s)| (*id, s.st_rps.iter().map(rps_of).collect()))
            .collect();
        let long_term: HashMap<u32, vk::native::StdVideoH265LongTermRefPicsSps> = self
            .sps
            .iter()
            .map(|(id, s)| {
                let mut lt: vk::native::StdVideoH265LongTermRefPicsSps =
                    unsafe { std::mem::zeroed() };
                for (i, (lsb, used)) in s.lt_ref_pics.iter().enumerate() {
                    lt.lt_ref_pic_poc_lsb_sps[i] = *lsb;
                    if *used {
                        lt.used_by_curr_pic_lt_sps_flag |= 1 << i;
                    }
                }
                (*id, lt)
            })
            .collect();
        let buffer_managers: HashMap<u32, vk::native::StdVideoH265DecPicBufMgr> = self
            .sps
            .iter()
            .map(|(id, s)| {
                let mut m: vk::native::StdVideoH265DecPicBufMgr = unsafe { std::mem::zeroed() };
                for i in 0..7 {
                    m.max_latency_increase_plus1[i] = s.max_latency_increase_plus1;
                    m.max_dec_pic_buffering_minus1[i] =
                        s.max_dec_pic_buffering.saturating_sub(1) as u8;
                    m.max_num_reorder_pics[i] = s.max_num_reorder as u8;
                }
                (*id, m)
            })
            .collect();
        let mut level: vk::native::StdVideoH265ProfileTierLevel = unsafe { std::mem::zeroed() };
        level.general_profile_idc = 1;
        level.general_level_idc = LEVEL_5_1;

        let mut std_sps = Vec::new();
        let mut std_vps = Vec::new();
        for id in &ids {
            let s = &self.sps[id];
            let mut flags: vk::native::StdVideoH265SpsFlags = unsafe { std::mem::zeroed() };
            flags.set_sps_temporal_id_nesting_flag(1);
            flags.set_conformance_window_flag(u32::from(s.conf_win.iter().any(|c| *c != 0)));
            flags.set_sps_sub_layer_ordering_info_present_flag(1);
            flags.set_scaling_list_enabled_flag(u32::from(s.scaling_list_enabled));
            flags.set_sps_scaling_list_data_present_flag(u32::from(s.scaling.is_some()));
            flags.set_amp_enabled_flag(u32::from(s.amp));
            flags.set_sample_adaptive_offset_enabled_flag(u32::from(s.sao));
            flags.set_pcm_enabled_flag(u32::from(s.pcm));
            flags.set_pcm_loop_filter_disabled_flag(u32::from(s.pcm_loop_filter_disabled));
            flags.set_long_term_ref_pics_present_flag(u32::from(s.long_term_present));
            flags.set_sps_temporal_mvp_enabled_flag(u32::from(s.temporal_mvp));
            flags.set_strong_intra_smoothing_enabled_flag(u32::from(s.strong_intra_smoothing));
            let mut std: vk::native::StdVideoH265SequenceParameterSet =
                unsafe { std::mem::zeroed() };
            std.flags = flags;
            std.chroma_format_idc = s.chroma_format_idc;
            std.pic_width_in_luma_samples = s.width;
            std.pic_height_in_luma_samples = s.height;
            std.sps_video_parameter_set_id = s.vps_id as u8;
            std.sps_seq_parameter_set_id = *id as u8;
            std.bit_depth_luma_minus8 = (s.bit_depth_luma - 8) as u8;
            std.bit_depth_chroma_minus8 = (s.bit_depth_chroma - 8) as u8;
            std.log2_max_pic_order_cnt_lsb_minus4 = (s.log2_max_poc_lsb - 4) as u8;
            std.log2_min_luma_coding_block_size_minus3 = (s.log2_min_cb - 3) as u8;
            std.log2_diff_max_min_luma_coding_block_size = s.log2_diff_max_min_cb as u8;
            std.log2_min_luma_transform_block_size_minus2 = (s.log2_min_tb - 2) as u8;
            std.log2_diff_max_min_luma_transform_block_size = s.log2_diff_max_min_tb as u8;
            std.max_transform_hierarchy_depth_inter = s.max_th_depth_inter as u8;
            std.max_transform_hierarchy_depth_intra = s.max_th_depth_intra as u8;
            std.num_short_term_ref_pic_sets = s.st_rps.len() as u8;
            std.num_long_term_ref_pics_sps = s.lt_ref_pics.len() as u8;
            std.pcm_sample_bit_depth_luma_minus1 = s.pcm_bit_depth_luma.saturating_sub(1) as u8;
            std.pcm_sample_bit_depth_chroma_minus1 =
                s.pcm_bit_depth_chroma.saturating_sub(1) as u8;
            std.log2_min_pcm_luma_coding_block_size_minus3 =
                s.log2_min_pcm_cb.saturating_sub(3) as u8;
            std.log2_diff_max_min_pcm_luma_coding_block_size = s.log2_diff_max_min_pcm_cb as u8;
            std.conf_win_left_offset = s.conf_win[0];
            std.conf_win_right_offset = s.conf_win[1];
            std.conf_win_top_offset = s.conf_win[2];
            std.conf_win_bottom_offset = s.conf_win[3];
            std.pProfileTierLevel = &level;
            std.pDecPicBufMgr = &buffer_managers[id];
            if let Some(lists) = sps_lists.get(id) {
                std.pScalingLists = lists;
            }
            if !rps[id].is_empty() {
                std.pShortTermRefPicSet = rps[id].as_ptr();
            }
            if s.long_term_present {
                std.pLongTermRefPicsSps = &long_term[id];
            }
            std_sps.push(std);

            if !std_vps.iter().any(
                |v: &vk::native::StdVideoH265VideoParameterSet| u32::from(v.vps_video_parameter_set_id) == s.vps_id,
            ) {
                let mut vps: vk::native::StdVideoH265VideoParameterSet =
                    unsafe { std::mem::zeroed() };
                vps.vps_video_parameter_set_id = s.vps_id as u8;
                vps.pDecPicBufMgr = &buffer_managers[id];
                vps.pProfileTierLevel = &level;
                std_vps.push(vps);
            }
        }

        let mut std_pps = Vec::new();
        for (id, p) in &self.pps {
            let sps = self.sps.get(&p.sps_id);
            let mut flags: vk::native::StdVideoH265PpsFlags = unsafe { std::mem::zeroed() };
            flags.set_dependent_slice_segments_enabled_flag(u32::from(p.dependent_slice_segments));
            flags.set_output_flag_present_flag(u32::from(p.output_flag_present));
            flags.set_sign_data_hiding_enabled_flag(u32::from(p.sign_data_hiding));
            flags.set_cabac_init_present_flag(u32::from(p.cabac_init_present));
            flags.set_constrained_intra_pred_flag(u32::from(p.constrained_intra_pred));
            flags.set_transform_skip_enabled_flag(u32::from(p.transform_skip));
            flags.set_cu_qp_delta_enabled_flag(u32::from(p.cu_qp_delta));
            flags.set_pps_slice_chroma_qp_offsets_present_flag(u32::from(
                p.slice_chroma_qp_offsets_present,
            ));
            flags.set_weighted_pred_flag(u32::from(p.weighted_pred));
            flags.set_weighted_bipred_flag(u32::from(p.weighted_bipred));
            flags.set_transquant_bypass_enabled_flag(u32::from(p.transquant_bypass));
            flags.set_tiles_enabled_flag(u32::from(p.tiles));
            flags.set_entropy_coding_sync_enabled_flag(u32::from(p.entropy_coding_sync));
            flags.set_uniform_spacing_flag(u32::from(p.uniform_spacing));
            flags.set_loop_filter_across_tiles_enabled_flag(u32::from(p.loop_filter_across_tiles));
            flags.set_pps_loop_filter_across_slices_enabled_flag(u32::from(
                p.loop_filter_across_slices,
            ));
            flags.set_deblocking_filter_control_present_flag(1);
            flags.set_deblocking_filter_override_enabled_flag(u32::from(
                p.deblocking_override_enabled,
            ));
            flags.set_pps_deblocking_filter_disabled_flag(u32::from(p.deblocking_disabled));
            flags.set_pps_scaling_list_data_present_flag(u32::from(p.scaling.is_some()));
            flags.set_lists_modification_present_flag(u32::from(p.lists_modification_present));
            flags.set_slice_segment_header_extension_present_flag(u32::from(
                p.slice_header_extension_present,
            ));
            let mut std: vk::native::StdVideoH265PictureParameterSet =
                unsafe { std::mem::zeroed() };
            std.flags = flags;
            std.pps_pic_parameter_set_id = *id as u8;
            std.pps_seq_parameter_set_id = p.sps_id as u8;
            std.sps_video_parameter_set_id = sps.map(|s| s.vps_id as u8).unwrap_or(0);
            std.num_extra_slice_header_bits = p.num_extra_slice_header_bits as u8;
            std.num_ref_idx_l0_default_active_minus1 = (p.num_ref_idx_default[0] - 1) as u8;
            std.num_ref_idx_l1_default_active_minus1 = (p.num_ref_idx_default[1] - 1) as u8;
            std.init_qp_minus26 = (p.init_qp - 26) as i8;
            std.diff_cu_qp_delta_depth = p.diff_cu_qp_delta_depth as u8;
            std.pps_cb_qp_offset = p.cb_qp_offset as i8;
            std.pps_cr_qp_offset = p.cr_qp_offset as i8;
            std.pps_beta_offset_div2 = p.beta_offset_div2 as i8;
            std.pps_tc_offset_div2 = p.tc_offset_div2 as i8;
            std.log2_parallel_merge_level_minus2 = (p.log2_parallel_merge_level - 2) as u8;
            if p.tiles {
                std.num_tile_columns_minus1 = (p.tile_columns - 1) as u8;
                std.num_tile_rows_minus1 = (p.tile_rows - 1) as u8;
                if let Some(s) = sps {
                    let (cols, rows) = p.tile_sizes(s);
                    for (i, c) in cols.iter().take(19).enumerate() {
                        std.column_width_minus1[i] = c.saturating_sub(1) as u16;
                    }
                    for (i, r) in rows.iter().take(21).enumerate() {
                        std.row_height_minus1[i] = r.saturating_sub(1) as u16;
                    }
                }
            }
            if let Some(lists) = pps_lists.get(id) {
                std.pScalingLists = lists;
            }
            std_pps.push(std);
        }

        let add = vk::VideoDecodeH265SessionParametersAddInfoKHR::default()
            .std_vp_ss(&std_vps)
            .std_sp_ss(&std_sps)
            .std_pp_ss(&std_pps);
        let mut create = vk::VideoDecodeH265SessionParametersCreateInfoKHR::default()
            .max_std_vps_count(std_vps.len() as u32)
            .max_std_sps_count(std_sps.len() as u32)
            .max_std_pps_count(std_pps.len() as u32)
            .parameters_add_info(&add);
        let active = self.active.as_mut().expect("engine exists");
        active
            .engine
            .replace_params(&mut create as *mut _ as *const c_void)?;
        self.params_dirty = false;
        Ok(())
    }

    fn picture_order(&mut self, sps: &Sps, sh: &SliceHeader, no_rasl_output: bool) -> i32 {
        let max_lsb = 1i32 << sps.log2_max_poc_lsb;
        let lsb = sh.poc_lsb as i32;
        let msb = if is_irap(sh.nal_type) && no_rasl_output {
            0
        } else {
            let prev_lsb = self.prev_tid0_poc & (max_lsb - 1);
            let prev_msb = self.prev_tid0_poc - prev_lsb;
            if lsb < prev_lsb && prev_lsb - lsb >= max_lsb / 2 {
                prev_msb + max_lsb
            } else if lsb > prev_lsb && lsb - prev_lsb > max_lsb / 2 {
                prev_msb - max_lsb
            } else {
                prev_msb
            }
        };
        let poc = msb + lsb;
        if sh.temporal_id == 0
            && !is_rasl(sh.nal_type)
            && !is_sub_layer_non_ref(sh.nal_type)
            && !matches!(sh.nal_type, 6 | 7)
        {
            self.prev_tid0_poc = poc;
        }
        poc
    }

    fn apply_rps(&mut self, sps: &Sps, sh: &SliceHeader, poc: i32, irap_reset: bool) -> RefSets {
        if irap_reset {
            for f in &mut self.dpb {
                f.reference = false;
            }
            return RefSets::default();
        }
        let max_lsb = 1i32 << sps.log2_max_poc_lsb;
        let mut keep = vec![false; self.dpb.len()];
        let mut sets = RefSets::default();
        for e in &sh.long_term {
            let found = self.dpb.iter().position(|f| {
                f.reference
                    && if e.msb_present {
                        f.poc == poc + e.poc
                    } else {
                        f.poc & (max_lsb - 1) == e.poc
                    }
            });
            if let Some(i) = found {
                keep[i] = true;
                self.dpb[i].long = true;
                if e.used {
                    sets.lt_curr.push(i);
                }
            }
        }
        let find_st = |dpb: &[DpbFrame], target: i32| {
            dpb.iter()
                .position(|f| f.reference && !f.long && f.poc == target)
        };
        for &(delta, used) in &sh.st_rps.negative {
            if let Some(i) = find_st(&self.dpb, poc + delta) {
                keep[i] = true;
                if used {
                    sets.st_before.push(i);
                }
            }
        }
        for &(delta, used) in &sh.st_rps.positive {
            if let Some(i) = find_st(&self.dpb, poc + delta) {
                keep[i] = true;
                if used {
                    sets.st_after.push(i);
                }
            }
        }
        for (f, k) in self.dpb.iter_mut().zip(keep) {
            if !k {
                f.reference = false;
                f.long = false;
            }
        }
        sets
    }

    fn free_slot(&self) -> Option<usize> {
        let count = self.active.as_ref()?.engine.slot_count();
        (0..count).find(|s| {
            !self
                .dpb
                .iter()
                .any(|f| f.slot == Some(*s) && f.reference)
        })
    }

    fn decode_picture(
        &mut self,
        slices: &[(SliceHeader, &[u8])],
        sps: &Sps,
        pps: &Pps,
        chunk: &Chunk,
    ) -> Result<()> {
        let first = &slices[0].0;
        let kind = first.nal_type;
        let no_rasl_output = is_irap(kind) && (is_idr(kind) || kind <= 18 || self.first_picture);
        if is_irap(kind) {
            self.skip_rasl = no_rasl_output;
        } else if self.first_picture {
            return Err(Error::invalid_state(
                "the stream has no decodable start: no IRAP picture before a delta picture",
            ));
        }
        if is_rasl(kind) && self.skip_rasl {
            return Ok(());
        }
        self.ensure_engine(sps)?;
        let poc = self.picture_order(sps, first, no_rasl_output);
        let irap_reset = is_irap(kind) && no_rasl_output;
        let sets = self.apply_rps(sps, first, poc, irap_reset);
        self.reorder = sps.max_num_reorder as usize;
        self.max_latency = (sps.max_latency_increase_plus1 != 0)
            .then(|| sps.max_num_reorder + sps.max_latency_increase_plus1 - 1);
        let sets = if irap_reset && !self.first_picture {
            if first.no_output_of_prior_pics {
                self.dpb.clear();
            } else {
                self.bump_all();
                self.dpb.clear();
            }
            RefSets::default()
        } else {
            sets
        };
        let before_slots: Vec<Option<usize>> =
            sets.st_before.iter().map(|i| self.dpb[*i].slot).collect();
        let after_slots: Vec<Option<usize>> =
            sets.st_after.iter().map(|i| self.dpb[*i].slot).collect();
        let long_slots: Vec<Option<usize>> =
            sets.lt_curr.iter().map(|i| self.dpb[*i].slot).collect();
        let used_infos: Vec<(usize, i32, bool)> = sets
            .st_before
            .iter()
            .chain(sets.st_after.iter())
            .chain(sets.lt_curr.iter())
            .filter_map(|i| {
                let f = &self.dpb[*i];
                f.slot.map(|s| (s, f.poc, f.long))
            })
            .collect();
        if !(irap_reset && !self.first_picture) {
            self.dpb.retain(|f| f.reference || f.waiting);
            while self.waiting() > self.reorder
                || self.latency_exceeded()
                || (self.dpb.len() >= self.dpb_size && self.waiting() > 0)
            {
                self.output_next();
            }
        }
        self.first_picture = false;
        self.upload_parameters()?;

        let sub_layer_non_ref = is_sub_layer_non_ref(kind);
        let slot = if sub_layer_non_ref {
            None
        } else {
            Some(self.free_slot().ok_or_else(|| {
                Error::resource_limit("no free reference slot in the decoded picture buffer")
            })?)
        };
        let output = self.active.as_ref().expect("engine exists").pool.take()?;

        let mut bitstream = Vec::new();
        let mut offsets = Vec::new();
        for (_, nal) in slices {
            offsets.push(bitstream.len() as u32);
            bitstream.extend_from_slice(&[0, 0, 1]);
            bitstream.extend_from_slice(nal);
        }

        let ref_infos: Vec<vk::native::StdVideoDecodeH265ReferenceInfo> = used_infos
            .iter()
            .map(|(_, ref_poc, long)| {
                let mut flags: vk::native::StdVideoDecodeH265ReferenceInfoFlags =
                    unsafe { std::mem::zeroed() };
                flags.set_used_for_long_term_reference(u32::from(*long));
                vk::native::StdVideoDecodeH265ReferenceInfo {
                    flags,
                    PicOrderCntVal: *ref_poc,
                }
            })
            .collect();
        let ref_dpb: Vec<vk::VideoDecodeH265DpbSlotInfoKHR<'_>> = ref_infos
            .iter()
            .map(|i| vk::VideoDecodeH265DpbSlotInfoKHR::default().std_reference_info(i))
            .collect();
        let references: Vec<Reference> = used_infos
            .iter()
            .zip(&ref_dpb)
            .map(|((slot, _, _), info)| Reference {
                slot: *slot,
                next: info as *const _ as *const c_void,
            })
            .collect();

        let setup_info = vk::native::StdVideoDecodeH265ReferenceInfo {
            flags: unsafe { std::mem::zeroed() },
            PicOrderCntVal: poc,
        };
        let setup_dpb = vk::VideoDecodeH265DpbSlotInfoKHR::default().std_reference_info(&setup_info);

        let mut picture_flags: vk::native::StdVideoDecodeH265PictureInfoFlags =
            unsafe { std::mem::zeroed() };
        picture_flags.set_IrapPicFlag(u32::from(is_irap(kind)));
        picture_flags.set_IdrPicFlag(u32::from(is_idr(kind)));
        picture_flags.set_IsReference(u32::from(!sub_layer_non_ref));
        picture_flags.set_short_term_ref_pic_set_sps_flag(u32::from(first.st_rps_bits == 0));
        let none = 0xffu8;
        let fill = |slots: &[Option<usize>]| -> [u8; 8] {
            let mut out = [none; 8];
            for (i, s) in slots.iter().take(8).enumerate() {
                if let Some(s) = s {
                    out[i] = *s as u8;
                }
            }
            out
        };
        let picture_info = vk::native::StdVideoDecodeH265PictureInfo {
            flags: picture_flags,
            sps_video_parameter_set_id: sps.vps_id as u8,
            pps_seq_parameter_set_id: pps.sps_id as u8,
            pps_pic_parameter_set_id: pps.id as u8,
            NumDeltaPocsOfRefRpsIdx: 0,
            PicOrderCntVal: poc,
            NumBitsForSTRefPicSetInSlice: first.st_rps_bits as u16,
            reserved: 0,
            RefPicSetStCurrBefore: fill(&before_slots),
            RefPicSetStCurrAfter: fill(&after_slots),
            RefPicSetLtCurr: fill(&long_slots),
        };
        let picture = vk::VideoDecodeH265PictureInfoKHR::default()
            .std_picture_info(&picture_info)
            .slice_segment_offsets(&offsets);

        let active = self.active.as_mut().expect("engine exists");
        let request = Decode {
            bitstream: &bitstream,
            output: &output,
            setup: slot.map(|s| Reference {
                slot: s,
                next: &setup_dpb as *const _ as *const c_void,
            }),
            references: &references,
            picture_next: &picture as *const _ as *const c_void,
        };
        active.engine.decode(&request)?;

        let output_flag = first.pic_output;
        if output_flag {
            for f in &mut self.dpb {
                if f.waiting {
                    f.latency += 1;
                }
            }
        }
        self.dpb.push(DpbFrame {
            slot,
            output,
            poc,
            reference: !sub_layer_non_ref,
            long: false,
            waiting: output_flag,
            latency: 0,
            pts: chunk.pts_us,
            duration: chunk.duration_us,
            size: self.display,
            color: self.color,
        });
        while self.waiting() > self.reorder || self.latency_exceeded() {
            self.output_next();
        }
        if self.waiting() == 0 {
            self.need_more = true;
        }
        Ok(())
    }

    fn latency_exceeded(&self) -> bool {
        match self.max_latency {
            Some(max) => self.dpb.iter().any(|f| f.waiting && f.latency >= max),
            None => false,
        }
    }

    fn waiting(&self) -> usize {
        self.dpb.iter().filter(|f| f.waiting).count()
    }

    fn bump_all(&mut self) {
        while self.waiting() > 0 {
            self.output_next();
        }
    }

    fn output_next(&mut self) {
        let Some(index) = self
            .dpb
            .iter()
            .enumerate()
            .filter(|(_, f)| f.waiting)
            .min_by_key(|(_, f)| f.poc)
            .map(|(i, _)| i)
        else {
            return;
        };
        self.dpb[index].waiting = false;
        let frame = &self.dpb[index];
        let output = frame.output.clone();
        let (pts, duration, size, color) = (frame.pts, frame.duration, frame.size, frame.color);
        if !frame.reference {
            self.dpb.remove(index);
        }
        let native = NativeFrame {
            kind: NativeKind::VulkanVideo,
            handle: 0,
            drm_fourcc: 0,
            drm_modifier: 0,
            dma_planes: Vec::new(),
            device: Some(self.ctx.identity.clone()),
            owner: Some(output),
        };
        self.events.push_back(Event::Output(VideoFrame {
            width: size.0,
            height: size.1,
            pts_us: pts,
            duration_us: duration,
            color,
            hdr: None,
            data: FrameData::Native(native),
        }));
        self.queued_outputs += 1;
    }

    fn fail(&mut self, error: Error) {
        self.failed = Some(error.clone());
        self.events.push_back(Event::Error(error));
    }
}

impl Instance for HevcDecoder {
    type Input = Chunk;
    type Output = VideoFrame;

    fn submit(&mut self, input: Chunk) -> std::result::Result<(), SubmitError<Chunk>> {
        if self.closed {
            return Err(SubmitError::Failed(
                Error::invalid_state("the decoder is closed"),
                input,
            ));
        }
        if let Some(e) = &self.failed {
            return Err(SubmitError::Failed(e.clone(), input));
        }
        if self.queued_outputs >= OUTPUT_CAP {
            return Err(SubmitError::Full(input));
        }
        if self.need_key {
            if !input.key {
                return Err(SubmitError::Failed(
                    Error::invalid_state("the first chunk after open or reset must be a key chunk"),
                    input,
                ));
            }
            self.need_key = false;
        }
        self.need_more = false;
        if let Err(e) = self.decode_access_unit(&input) {
            self.fail(e);
        }
        Ok(())
    }

    fn poll(&mut self) -> Option<Event<VideoFrame>> {
        if self.closed {
            return None;
        }
        if let Some(event) = self.events.pop_front() {
            if matches!(event, Event::Output(_)) {
                self.queued_outputs = self.queued_outputs.saturating_sub(1);
            }
            return Some(event);
        }
        if self.need_more && self.failed.is_none() {
            self.need_more = false;
            return Some(Event::NeedMoreInput);
        }
        None
    }

    fn flush(&mut self) -> Result<FlushId> {
        if self.closed {
            return Err(Error::invalid_state("the decoder is closed"));
        }
        if let Some(e) = &self.failed {
            return Err(e.clone());
        }
        self.bump_all();
        let id = FlushId(self.next_flush);
        self.next_flush += 1;
        self.events.push_back(Event::Flushed(id));
        Ok(id)
    }

    fn reset(&mut self) -> Result<()> {
        if self.closed {
            return Err(Error::invalid_state("the decoder is closed"));
        }
        self.dpb.clear();
        self.events.clear();
        self.queued_outputs = 0;
        self.failed = None;
        self.need_key = true;
        self.need_more = false;
        self.first_picture = true;
        self.skip_rasl = false;
        self.prev_tid0_poc = 0;
        if let Some(active) = self.active.as_mut() {
            active.engine.reset();
        }
        Ok(())
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.events.clear();
        self.dpb.clear();
        self.active = None;
    }
}

impl Drop for HevcDecoder {
    fn drop(&mut self) {
        self.close();
    }
}
