use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::Arc;

use ash::vk;

use crate::parse::bits::{split_annex_b, split_length_prefixed};
use crate::parse::h264::*;
use crate::{
    Chunk, ColorSpace, Error, Event, FlushId, FrameData, Instance, Layer, Matrix, NativeFrame,
    NativeKind, OutputFormat, Packaging, Range, Result, SideData, SubmitError, VideoDecoderConfig,
    VideoFrame,
};

use super::context::{unsupported, Context};
use super::engine::{query_limits, Decode, Engine, Limits, Reference};
use super::images::{Pool, Pooled, Profile};

const OUTPUT_CAP: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Marking {
    Unused,
    Short,
    Long(u32),
}

struct DpbFrame {
    slot: Option<usize>,
    output: Arc<Pooled>,
    frame_num: u32,
    wrap: i32,
    poc: i32,
    marking: Marking,
    waiting: bool,
    pts: i64,
    duration: Option<i64>,
    size: (u32, u32),
    color: ColorSpace,
}

struct Active {
    engine: Engine,
    pool: Arc<Pool>,
    key: (u32, u32, u32),
}

pub(crate) struct H264Decoder {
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
    prev_poc_msb: i32,
    prev_poc_lsb: i32,
    prev_frame_num: u32,
    prev_frame_num_offset: i32,
    reorder: usize,
    dpb_size: usize,
    display: (u32, u32),
    color: ColorSpace,
}

fn level_enum(level_idc: u8) -> u32 {
    match level_idc {
        9 | 10 => 0,
        11 => 1,
        12 => 2,
        13 => 3,
        20 => 4,
        21 => 5,
        22 => 6,
        30 => 7,
        31 => 8,
        32 => 9,
        40 => 10,
        41 => 11,
        42 => 12,
        50 => 13,
        51 => 14,
        52 => 15,
        60 => 16,
        61 => 17,
        _ => 18,
    }
}

fn scaling_of(lists: &ScalingLists) -> vk::native::StdVideoH264ScalingLists {
    let mut out = vk::native::StdVideoH264ScalingLists {
        scaling_list_present_mask: 0,
        use_default_scaling_matrix_mask: 0,
        ScalingList4x4: [[0; 16]; 6],
        ScalingList8x8: [[0; 64]; 6],
    };
    for i in 0..12 {
        match lists.states[i] {
            ListState::Absent => {}
            ListState::UseDefault => out.use_default_scaling_matrix_mask |= 1 << i,
            ListState::Explicit => {
                out.scaling_list_present_mask |= 1 << i;
                if i < 6 {
                    out.ScalingList4x4[i] = lists.l4[i];
                } else {
                    out.ScalingList8x8[i - 6] = lists.l8[i - 6];
                }
            }
        }
    }
    out
}

pub(crate) fn profile_of(profile: Option<u32>) -> u32 {
    match profile {
        Some(p) if matches!(p, 66 | 77 | 100) => p,
        _ => vk::native::StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_HIGH,
    }
}

pub(crate) fn limits_for(ctx: &Context, profile_idc: u32) -> Result<(Arc<Profile>, Limits)> {
    let profile = Profile::h264(profile_idc);
    let mut decode = vk::VideoDecodeCapabilitiesKHR::default();
    let mut h264 = vk::VideoDecodeH264CapabilitiesKHR::default();
    let mut caps = vk::VideoCapabilitiesKHR::default()
        .push_next(&mut decode)
        .push_next(&mut h264);
    let limits = query_limits(ctx, &profile, &mut caps)?;
    Ok((profile, limits))
}

impl H264Decoder {
    pub fn open(ctx: &Arc<Context>, cfg: VideoDecoderConfig) -> Result<Self> {
        let mut decoder = H264Decoder {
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
            prev_poc_msb: 0,
            prev_poc_lsb: 0,
            prev_frame_num: 0,
            prev_frame_num_offset: 0,
            reorder: 0,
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
        match nal.first().map(|b| b & 0x1f) {
            Some(NAL_SPS) => {
                if let Some(sps) = parse_sps(nal) {
                    self.sps.insert(sps.id, sps);
                    self.params_dirty = true;
                }
            }
            Some(NAL_PPS) => {
                let known = self.sps.clone();
                if let Some(pps) = parse_pps(nal, |id| known.get(&id).cloned()) {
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
        let mut group_sps: Option<(Sps, Pps)> = None;
        for nal in nals {
            let kind = nal[0] & 0x1f;
            match kind {
                NAL_SPS | NAL_PPS => self.ingest_parameter_set(nal),
                NAL_SLICE | NAL_IDR => {
                    let sps_map = &self.sps;
                    let pps_map = &self.pps;
                    let (header, sps, pps) = parse_slice_header(
                        nal,
                        |id| sps_map.get(&id).cloned(),
                        |id| pps_map.get(&id).cloned(),
                    )
                    .map_err(Error::invalid_state)?;
                    if header.redundant_pic_cnt > 0 {
                        continue;
                    }
                    if let Some((first, _)) = group.first() {
                        if starts_new_picture(first, &header) {
                            let (s, p) = group_sps.take().expect("group has parameters");
                            self.decode_picture(&group, &s, &p, chunk)?;
                            group.clear();
                        }
                    }
                    if group.is_empty() {
                        group_sps = Some((sps, pps));
                    }
                    group.push((header, nal));
                }
                _ => {}
            }
        }
        if let Some((s, p)) = group_sps {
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
        let (w, h) = sps.coded_size();
        let key = (w, h, sps.max_num_ref_frames.max(1));
        if self.active.as_ref().is_some_and(|a| a.key == key) {
            return Ok(());
        }
        if sps.chroma_format_idc != 1 || sps.bit_depth_luma != 8 || sps.bit_depth_chroma != 8 {
            return Err(Error::unsupported(
                Layer::Capability,
                "only 8 bit 4:2:0 H.264 is decoded",
            ));
        }
        if !sps.frame_mbs_only {
            return Err(Error::unsupported(
                Layer::Capability,
                "interlaced H.264 is not decoded",
            ));
        }
        self.bump_all();
        self.dpb.clear();
        self.active = None;
        let (profile, limits) =
            limits_for(&self.ctx, profile_of(Some(u32::from(sps.profile_idc))))?;
        let extent = vk::Extent2D {
            width: w,
            height: h,
        };
        if w < limits.min_extent.width
            || h < limits.min_extent.height
            || w > limits.max_extent.width
            || h > limits.max_extent.height
        {
            return Err(Error::unsupported(
                Layer::Capability,
                format!("{w}x{h} is outside the decode limits of this device"),
            ));
        }
        let refs = sps.max_num_ref_frames.max(1);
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
        self.dpb_size = sps.dpb_frames() as usize;
        let display = sps.display_size();
        let color = self.color_of(sps);
        self.display = display;
        self.color = color;
        self.events
            .push_back(Event::FormatChanged(OutputFormat::Video {
                width: display.0,
                height: display.1,
                color,
            }));
        Ok(())
    }

    fn upload_parameters(&mut self) -> Result<()> {
        if !self.params_dirty {
            return Ok(());
        }
        let sps_lists: HashMap<u32, vk::native::StdVideoH264ScalingLists> = self
            .sps
            .iter()
            .filter(|(_, s)| s.scaling.present)
            .map(|(id, s)| (*id, scaling_of(&s.scaling)))
            .collect();
        let pps_lists: HashMap<u32, vk::native::StdVideoH264ScalingLists> = self
            .pps
            .iter()
            .filter_map(|(id, p)| p.scaling.as_ref().map(|l| (*id, scaling_of(l))))
            .collect();
        let offsets: HashMap<u32, Vec<i32>> = self
            .sps
            .iter()
            .map(|(id, s)| (*id, s.offset_for_ref_frame.clone()))
            .collect();
        let mut std_sps = Vec::new();
        for (id, s) in &self.sps {
            let mut flags: vk::native::StdVideoH264SpsFlags = unsafe { std::mem::zeroed() };
            let c = u32::from(s.constraint_flags);
            flags.set_constraint_set0_flag((c >> 7) & 1);
            flags.set_constraint_set1_flag((c >> 6) & 1);
            flags.set_constraint_set2_flag((c >> 5) & 1);
            flags.set_constraint_set3_flag((c >> 4) & 1);
            flags.set_constraint_set4_flag((c >> 3) & 1);
            flags.set_constraint_set5_flag((c >> 2) & 1);
            flags.set_direct_8x8_inference_flag(u32::from(s.direct_8x8_inference));
            flags.set_mb_adaptive_frame_field_flag(u32::from(s.mbaff));
            flags.set_frame_mbs_only_flag(u32::from(s.frame_mbs_only));
            flags.set_delta_pic_order_always_zero_flag(u32::from(s.delta_pic_order_always_zero));
            flags.set_gaps_in_frame_num_value_allowed_flag(u32::from(s.gaps_allowed));
            flags.set_frame_cropping_flag(u32::from(s.crop.iter().any(|c| *c != 0)));
            flags.set_seq_scaling_matrix_present_flag(u32::from(s.scaling.present));
            let mut std: vk::native::StdVideoH264SequenceParameterSet =
                unsafe { std::mem::zeroed() };
            std.flags = flags;
            std.profile_idc = u32::from(s.profile_idc);
            std.level_idc = level_enum(s.level_idc);
            std.chroma_format_idc = s.chroma_format_idc;
            std.seq_parameter_set_id = *id as u8;
            std.bit_depth_luma_minus8 = (s.bit_depth_luma - 8) as u8;
            std.bit_depth_chroma_minus8 = (s.bit_depth_chroma - 8) as u8;
            std.log2_max_frame_num_minus4 = (s.log2_max_frame_num - 4) as u8;
            std.pic_order_cnt_type = s.poc_type;
            std.offset_for_non_ref_pic = s.offset_for_non_ref_pic;
            std.offset_for_top_to_bottom_field = s.offset_for_top_to_bottom;
            std.log2_max_pic_order_cnt_lsb_minus4 = s.log2_max_poc_lsb.saturating_sub(4) as u8;
            std.num_ref_frames_in_pic_order_cnt_cycle = s.offset_for_ref_frame.len() as u8;
            std.max_num_ref_frames = s.max_num_ref_frames as u8;
            std.pic_width_in_mbs_minus1 = s.width_mbs - 1;
            std.pic_height_in_map_units_minus1 = s.height_map_units - 1;
            std.frame_crop_left_offset = s.crop[0];
            std.frame_crop_right_offset = s.crop[1];
            std.frame_crop_top_offset = s.crop[2];
            std.frame_crop_bottom_offset = s.crop[3];
            if let Some(list) = offsets.get(id).filter(|l| !l.is_empty()) {
                std.pOffsetForRefFrame = list.as_ptr();
            }
            if let Some(lists) = sps_lists.get(id) {
                std.pScalingLists = lists;
            }
            std_sps.push(std);
        }
        let mut std_pps = Vec::new();
        for (id, p) in &self.pps {
            let mut flags: vk::native::StdVideoH264PpsFlags = unsafe { std::mem::zeroed() };
            flags.set_transform_8x8_mode_flag(u32::from(p.transform_8x8_mode));
            flags.set_redundant_pic_cnt_present_flag(u32::from(p.redundant_pic_cnt_present));
            flags.set_constrained_intra_pred_flag(u32::from(p.constrained_intra_pred));
            flags.set_deblocking_filter_control_present_flag(u32::from(
                p.deblocking_filter_control_present,
            ));
            flags.set_weighted_pred_flag(u32::from(p.weighted_pred));
            flags.set_bottom_field_pic_order_in_frame_present_flag(u32::from(
                p.bottom_field_pic_order_present,
            ));
            flags.set_entropy_coding_mode_flag(u32::from(p.entropy_coding));
            flags.set_pic_scaling_matrix_present_flag(u32::from(p.scaling.is_some()));
            let mut std: vk::native::StdVideoH264PictureParameterSet =
                unsafe { std::mem::zeroed() };
            std.flags = flags;
            std.seq_parameter_set_id = p.sps_id as u8;
            std.pic_parameter_set_id = *id as u8;
            std.num_ref_idx_l0_default_active_minus1 = (p.num_ref_idx_default[0] - 1) as u8;
            std.num_ref_idx_l1_default_active_minus1 = (p.num_ref_idx_default[1] - 1) as u8;
            std.weighted_bipred_idc = p.weighted_bipred_idc;
            std.pic_init_qp_minus26 = (p.pic_init_qp - 26) as i8;
            std.pic_init_qs_minus26 = (p.pic_init_qs - 26) as i8;
            std.chroma_qp_index_offset = p.chroma_qp_index_offset as i8;
            std.second_chroma_qp_index_offset = p.second_chroma_qp_index_offset as i8;
            if let Some(lists) = pps_lists.get(id) {
                std.pScalingLists = lists;
            }
            std_pps.push(std);
        }
        let add = vk::VideoDecodeH264SessionParametersAddInfoKHR::default()
            .std_sp_ss(&std_sps)
            .std_pp_ss(&std_pps);
        let mut create = vk::VideoDecodeH264SessionParametersCreateInfoKHR::default()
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

    fn frame_poc(&mut self, sps: &Sps, sh: &SliceHeader) -> i32 {
        let max_frame_num = sps.max_frame_num() as i32;
        let frame_num_offset = if sh.idr {
            0
        } else if self.prev_frame_num > sh.frame_num {
            self.prev_frame_num_offset + max_frame_num
        } else {
            self.prev_frame_num_offset
        };
        let poc = match sps.poc_type {
            0 => {
                if sh.idr {
                    self.prev_poc_msb = 0;
                    self.prev_poc_lsb = 0;
                }
                let max_lsb = 1i32 << sps.log2_max_poc_lsb;
                let lsb = sh.poc_lsb as i32;
                let msb = if lsb < self.prev_poc_lsb && self.prev_poc_lsb - lsb >= max_lsb / 2 {
                    self.prev_poc_msb + max_lsb
                } else if lsb > self.prev_poc_lsb && lsb - self.prev_poc_lsb > max_lsb / 2 {
                    self.prev_poc_msb - max_lsb
                } else {
                    self.prev_poc_msb
                };
                let top = msb + lsb;
                let bottom = top + sh.delta_poc_bottom;
                if sh.nal_ref_idc != 0 {
                    self.prev_poc_msb = msb;
                    self.prev_poc_lsb = lsb;
                }
                top.min(bottom)
            }
            1 => {
                let cycle_len = sps.offset_for_ref_frame.len() as i32;
                let mut abs = if cycle_len != 0 {
                    frame_num_offset + sh.frame_num as i32
                } else {
                    0
                };
                if sh.nal_ref_idc == 0 && abs > 0 {
                    abs -= 1;
                }
                let mut expected = 0;
                if abs > 0 {
                    let cycle = (abs - 1) / cycle_len;
                    let in_cycle = ((abs - 1) % cycle_len) as usize;
                    let sum: i32 = sps.offset_for_ref_frame.iter().sum();
                    expected =
                        cycle * sum + sps.offset_for_ref_frame[..=in_cycle].iter().sum::<i32>();
                }
                if sh.nal_ref_idc == 0 {
                    expected += sps.offset_for_non_ref_pic;
                }
                let top = expected + sh.delta_poc[0];
                let bottom = top + sps.offset_for_top_to_bottom + sh.delta_poc[1];
                top.min(bottom)
            }
            _ => {
                if sh.idr {
                    0
                } else {
                    2 * (frame_num_offset + sh.frame_num as i32) - i32::from(sh.nal_ref_idc == 0)
                }
            }
        };
        self.prev_frame_num_offset = frame_num_offset;
        self.prev_frame_num = sh.frame_num;
        poc
    }

    fn update_wraps(&mut self, frame_num: u32, max_frame_num: u32) {
        for f in &mut self.dpb {
            f.wrap = if f.frame_num > frame_num {
                f.frame_num as i32 - max_frame_num as i32
            } else {
                f.frame_num as i32
            };
        }
    }

    fn free_slot(&self) -> Option<usize> {
        let count = self.active.as_ref()?.engine.slot_count();
        (0..count).find(|s| {
            !self
                .dpb
                .iter()
                .any(|f| f.slot == Some(*s) && f.marking != Marking::Unused)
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
        self.ensure_engine(sps)?;
        if first.idr {
            if first.no_output_of_prior_pics {
                for f in &mut self.dpb {
                    f.waiting = false;
                }
            }
            self.bump_all();
            self.dpb.clear();
        } else if self.dpb.is_empty() && !self.has_decoded() {
            return Err(Error::invalid_state(
                "the stream has no decodable start: no IDR picture before a delta picture",
            ));
        }
        self.reorder = sps.reorder_depth(self.cfg.low_latency) as usize;
        let poc = self.frame_poc(sps, first);
        self.update_wraps(first.frame_num, sps.max_frame_num());
        self.upload_parameters()?;

        let is_reference = first.nal_ref_idc != 0;
        let slot = if is_reference {
            let slot = self.free_slot().ok_or_else(|| {
                Error::resource_limit("no free reference slot in the decoded picture buffer")
            })?;
            Some(slot)
        } else {
            None
        };
        let output = self.active.as_ref().expect("engine exists").pool.take()?;

        let mut bitstream = Vec::new();
        let mut offsets = Vec::new();
        for (_, nal) in slices {
            offsets.push(bitstream.len() as u32);
            bitstream.extend_from_slice(&[0, 0, 1]);
            bitstream.extend_from_slice(nal);
        }

        let mut ref_infos: Vec<vk::native::StdVideoDecodeH264ReferenceInfo> = Vec::new();
        let mut ref_slots: Vec<usize> = Vec::new();
        for f in &self.dpb {
            let Some(s) = f.slot else { continue };
            if f.marking == Marking::Unused {
                continue;
            }
            let mut flags: vk::native::StdVideoDecodeH264ReferenceInfoFlags =
                unsafe { std::mem::zeroed() };
            let frame_num = match f.marking {
                Marking::Long(i) => {
                    flags.set_used_for_long_term_reference(1);
                    i
                }
                _ => f.frame_num,
            };
            ref_infos.push(vk::native::StdVideoDecodeH264ReferenceInfo {
                flags,
                FrameNum: frame_num as u16,
                reserved: 0,
                PicOrderCnt: [f.poc, f.poc],
            });
            ref_slots.push(s);
        }
        let ref_dpb: Vec<vk::VideoDecodeH264DpbSlotInfoKHR<'_>> = ref_infos
            .iter()
            .map(|i| vk::VideoDecodeH264DpbSlotInfoKHR::default().std_reference_info(i))
            .collect();
        let references: Vec<Reference> = ref_slots
            .iter()
            .zip(&ref_dpb)
            .map(|(slot, info)| Reference {
                slot: *slot,
                next: info as *const _ as *const c_void,
            })
            .collect();

        let mut setup_flags: vk::native::StdVideoDecodeH264ReferenceInfoFlags =
            unsafe { std::mem::zeroed() };
        if first.idr && first.long_term_reference {
            setup_flags.set_used_for_long_term_reference(1);
        }
        let setup_info = vk::native::StdVideoDecodeH264ReferenceInfo {
            flags: setup_flags,
            FrameNum: first.frame_num as u16,
            reserved: 0,
            PicOrderCnt: [poc, poc],
        };
        let setup_dpb =
            vk::VideoDecodeH264DpbSlotInfoKHR::default().std_reference_info(&setup_info);

        let mut picture_flags: vk::native::StdVideoDecodeH264PictureInfoFlags =
            unsafe { std::mem::zeroed() };
        picture_flags.set_is_intra(u32::from(
            slices.iter().all(|(h, _)| h.slice_type == SLICE_I),
        ));
        picture_flags.set_IdrPicFlag(u32::from(first.idr));
        picture_flags.set_is_reference(u32::from(is_reference));
        let picture_info = vk::native::StdVideoDecodeH264PictureInfo {
            flags: picture_flags,
            seq_parameter_set_id: pps.sps_id as u8,
            pic_parameter_set_id: pps.id as u8,
            reserved1: 0,
            reserved2: 0,
            frame_num: first.frame_num as u16,
            idr_pic_id: first.idr_pic_id as u16,
            PicOrderCnt: [poc, poc],
        };
        let picture = vk::VideoDecodeH264PictureInfoKHR::default()
            .std_picture_info(&picture_info)
            .slice_offsets(&offsets);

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

        let mut marking = Marking::Unused;
        let mut cur_frame_num = first.frame_num;
        let mut cur_poc = poc;
        if is_reference {
            marking = Marking::Short;
            if first.idr {
                if first.long_term_reference {
                    marking = Marking::Long(0);
                }
            } else if first.adaptive_marking {
                let mut cleared = false;
                for m in &first.mmco {
                    match m.op {
                        1 => {
                            let target = first.frame_num as i32 - (m.a as i32 + 1);
                            for f in &mut self.dpb {
                                if f.marking == Marking::Short && f.wrap == target {
                                    f.marking = Marking::Unused;
                                }
                            }
                        }
                        2 => {
                            for f in &mut self.dpb {
                                if f.marking == Marking::Long(m.a) {
                                    f.marking = Marking::Unused;
                                }
                            }
                        }
                        3 => {
                            let target = first.frame_num as i32 - (m.a as i32 + 1);
                            for f in &mut self.dpb {
                                if f.marking == Marking::Long(m.b) {
                                    f.marking = Marking::Unused;
                                }
                            }
                            for f in &mut self.dpb {
                                if f.marking == Marking::Short && f.wrap == target {
                                    f.marking = Marking::Long(m.b);
                                }
                            }
                        }
                        4 => {
                            for f in &mut self.dpb {
                                if let Marking::Long(i) = f.marking {
                                    if m.a == 0 || i > m.a - 1 {
                                        f.marking = Marking::Unused;
                                    }
                                }
                            }
                        }
                        5 => cleared = true,
                        6 => {
                            for f in &mut self.dpb {
                                if f.marking == Marking::Long(m.a) {
                                    f.marking = Marking::Unused;
                                }
                            }
                            marking = Marking::Long(m.a);
                        }
                        _ => {}
                    }
                }
                if cleared {
                    self.bump_all();
                    self.dpb.clear();
                    cur_frame_num = 0;
                    cur_poc = 0;
                    self.prev_frame_num = 0;
                    self.prev_frame_num_offset = 0;
                    self.prev_poc_msb = 0;
                    self.prev_poc_lsb = 0;
                }
            } else {
                let refs = self
                    .dpb
                    .iter()
                    .filter(|f| f.marking != Marking::Unused)
                    .count();
                if refs >= (sps.max_num_ref_frames.max(1) as usize) {
                    let victim = self
                        .dpb
                        .iter()
                        .enumerate()
                        .filter(|(_, f)| f.marking == Marking::Short)
                        .min_by_key(|(_, f)| f.wrap)
                        .map(|(i, _)| i);
                    if let Some(i) = victim {
                        self.dpb[i].marking = Marking::Unused;
                    }
                }
            }
        }
        self.dpb
            .retain(|f| f.marking != Marking::Unused || f.waiting);
        self.dpb.push(DpbFrame {
            slot,
            output,
            frame_num: cur_frame_num,
            wrap: cur_frame_num as i32,
            poc: cur_poc,
            marking,
            waiting: true,
            pts: chunk.pts_us,
            duration: chunk.duration_us,
            size: self.display,
            color: self.color,
        });
        self.bump();
        Ok(())
    }

    fn has_decoded(&self) -> bool {
        self.queued_outputs > 0 || !self.dpb.is_empty()
    }

    fn waiting(&self) -> usize {
        self.dpb.iter().filter(|f| f.waiting).count()
    }

    fn bump(&mut self) {
        while self.waiting() > self.reorder
            || (self.dpb.len() > self.dpb_size + 1 && self.waiting() > 0)
        {
            self.output_next();
        }
        if self.waiting() == 0 {
            self.need_more = true;
        }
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
        if frame.marking == Marking::Unused {
            self.dpb.remove(index);
        }
        let mut native = NativeFrame {
            kind: NativeKind::VulkanVideo,
            handle: 0,
            drm_fourcc: 0,
            drm_modifier: 0,
            dma_planes: Vec::new(),
            device: Some(self.ctx.identity.clone()),
            owner: Some(output),
        };
        native.handle = 0;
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

impl Instance for H264Decoder {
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
        self.prev_poc_msb = 0;
        self.prev_poc_lsb = 0;
        self.prev_frame_num = 0;
        self.prev_frame_num_offset = 0;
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

impl Drop for H264Decoder {
    fn drop(&mut self) {
        self.close();
    }
}

pub(crate) fn unsupported_codec(codec: &crate::Codec) -> Error {
    unsupported(format!("{codec} has no Vulkan video decoder yet"))
}
