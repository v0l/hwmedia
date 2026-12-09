use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use crate::{
    Chunk, ColorSpace, Error, Event, FlushId, FrameData, Instance, Layer, Matrix, OutputFormat,
    OutputPreference, Packaging, PixelFormat, Range, Result, SideData, SubmitError,
    VideoDecoderConfig, VideoFrame,
};

use super::bits::{split_annex_b, split_length_prefixed};
use super::decoder::{export_dma, read_back};
use super::ffi::*;
use super::hevc::*;
use super::probe::Device;
use super::structs::*;
use super::va::{Config, Context, Surface, SurfacePool};

const OUTPUT_CAP: usize = 8;
const SPARE_SURFACES: usize = OUTPUT_CAP + 4;

struct DpbFrame {
    surface: Arc<Surface>,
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
    st_before: Vec<u32>,
    st_after: Vec<u32>,
    lt_curr: Vec<u32>,
}

pub struct HevcDecoder {
    dev: Arc<Device>,
    config: Config,
    cfg: VideoDecoderConfig,
    ctx: Option<Context>,
    pool: Option<Arc<SurfacePool>>,
    active: Option<(u32, u32, u32)>,
    sps: HashMap<u32, Sps>,
    pps: HashMap<u32, Pps>,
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

impl HevcDecoder {
    pub fn open(dev: &Arc<Device>, cfg: VideoDecoderConfig) -> Result<Self> {
        if let OutputPreference::Cpu(format) = cfg.output {
            if format != PixelFormat::Nv12 {
                return Err(Error::unsupported(
                    Layer::Backend,
                    "the VA-API decoder gives CPU frames as NV12 only",
                ));
            }
        }
        if matches!(cfg.profile, Some(p) if p != 1) {
            return Err(Error::unsupported(
                Layer::Capability,
                "only HEVC Main is decoded through VA-API",
            ));
        }
        let mut attribs = [ConfigAttrib {
            kind: ATTRIB_RT_FORMAT,
            value: 1,
        }];
        let config = Config::new(dev, super::caps::PROFILE_HEVC_MAIN, 1, &mut attribs)?;
        let mut decoder = HevcDecoder {
            dev: dev.clone(),
            config,
            cfg,
            ctx: None,
            pool: None,
            active: None,
            sps: HashMap::new(),
            pps: HashMap::new(),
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
                }
            }
            NAL_PPS => {
                if let Some(pps) = parse_pps(nal) {
                    self.pps.insert(pps.id, pps);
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

    fn ensure_context(&mut self, sps: &Sps) -> Result<()> {
        let key = (sps.width, sps.height, sps.max_dec_pic_buffering);
        if self.active == Some(key) {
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
        self.ctx = None;
        self.pool = None;
        let count = sps.max_dec_pic_buffering as usize + 1 + SPARE_SURFACES;
        let pool = SurfacePool::new(&self.dev, sps.width, sps.height, count)?;
        let mut ids = pool.ids();
        let mut ctx = Context::new(&self.dev, &self.config, sps.width, sps.height, &mut ids)?;
        ctx.deadline = self.cfg.sync_timeout.unwrap_or(ctx.deadline);
        self.ctx = Some(ctx);
        self.pool = Some(pool);
        self.active = Some(key);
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
        let find_lt = |dpb: &[DpbFrame], e: &LongTermEntry| -> Option<usize> {
            dpb.iter().position(|f| {
                f.reference
                    && if e.msb_present {
                        f.poc == poc + e.poc
                    } else {
                        f.poc & (max_lsb - 1) == e.poc
                    }
            })
        };
        for e in &sh.long_term {
            if let Some(i) = find_lt(&self.dpb, e) {
                keep[i] = true;
                self.dpb[i].long = true;
                if e.used {
                    sets.lt_curr.push(self.dpb[i].surface.id);
                }
            }
        }
        let find_st = |dpb: &[DpbFrame], target: i32| -> Option<usize> {
            dpb.iter()
                .position(|f| f.reference && !f.long && f.poc == target)
        };
        for &(delta, used) in &sh.st_rps.negative {
            if let Some(i) = find_st(&self.dpb, poc + delta) {
                keep[i] = true;
                if used {
                    sets.st_before.push(self.dpb[i].surface.id);
                }
            }
        }
        for &(delta, used) in &sh.st_rps.positive {
            if let Some(i) = find_st(&self.dpb, poc + delta) {
                keep[i] = true;
                if used {
                    sets.st_after.push(self.dpb[i].surface.id);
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
        self.ensure_context(sps)?;
        let poc = self.picture_order(sps, first, no_rasl_output);
        let irap_reset = is_irap(kind) && no_rasl_output;
        let sets = self.apply_rps(sps, first, poc, irap_reset);
        self.reorder = sps.max_num_reorder as usize;
        self.max_latency = (sps.max_latency_increase_plus1 != 0)
            .then(|| sps.max_num_reorder + sps.max_latency_increase_plus1 - 1);
        if irap_reset && !self.first_picture {
            if first.no_output_of_prior_pics {
                self.dpb.clear();
            } else {
                self.bump_all();
                self.dpb.clear();
            }
        } else {
            self.dpb.retain(|f| f.reference || f.waiting);
            while self.waiting() > self.reorder
                || self.latency_exceeded()
                || (self.dpb.len() >= self.dpb_size && self.waiting() > 0)
            {
                self.output_next();
            }
        }
        self.first_picture = false;
        let sets = if irap_reset { RefSets::default() } else { sets };
        let pool = self.pool.clone().expect("context exists");
        let surface = pool
            .take()
            .ok_or_else(|| Error::resource_limit("no free decode surface"))?;
        let mut buffers: Vec<VaBufferId> = Vec::new();
        let result = self.render(slices, sps, pps, poc, &sets, &surface, &mut buffers);
        let ctx = self.ctx.as_ref().expect("context exists");
        for b in &buffers {
            ctx.destroy_buffer(*b);
        }
        result?;
        let output = first.pic_output;
        if output {
            for f in &mut self.dpb {
                if f.waiting {
                    f.latency += 1;
                }
            }
        }
        self.dpb.push(DpbFrame {
            surface,
            poc,
            reference: true,
            long: false,
            waiting: output,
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

    #[allow(clippy::too_many_arguments)]
    fn render(
        &self,
        slices: &[(SliceHeader, &[u8])],
        sps: &Sps,
        pps: &Pps,
        poc: i32,
        sets: &RefSets,
        surface: &Arc<Surface>,
        buffers: &mut Vec<VaBufferId>,
    ) -> Result<()> {
        let ctx = self.ctx.as_ref().expect("context exists");
        let first = &slices[0].0;
        let mut pic: PictureParameterHevc = zeroed();
        pic.curr_pic = PictureHevc::new(surface.id, poc, 0);
        pic.reference_frames = [PictureHevc::invalid(); 15];
        let mut slot_of: HashMap<u32, u8> = HashMap::new();
        let refs: Vec<usize> = (0..self.dpb.len())
            .filter(|&i| self.dpb[i].reference)
            .take(15)
            .collect();
        for (slot, &i) in refs.iter().enumerate() {
            let f = &self.dpb[i];
            let id = f.surface.id;
            let mut flags = 0;
            if f.long {
                flags |= PICTURE_HEVC_LONG_TERM;
            }
            if sets.st_before.contains(&id) {
                flags |= PICTURE_HEVC_ST_CURR_BEFORE;
            }
            if sets.st_after.contains(&id) {
                flags |= PICTURE_HEVC_ST_CURR_AFTER;
            }
            if sets.lt_curr.contains(&id) {
                flags |= PICTURE_HEVC_LT_CURR;
            }
            pic.reference_frames[slot] = PictureHevc::new(id, f.poc, flags);
            slot_of.insert(id, slot as u8);
        }
        pic.pic_width_in_luma_samples = sps.width as u16;
        pic.pic_height_in_luma_samples = sps.height as u16;
        let b = u32::from;
        pic.pic_fields = (sps.chroma_format_idc & 3)
            | (b(sps.separate_colour_plane) << 2)
            | (b(sps.pcm) << 3)
            | (b(sps.scaling_list_enabled) << 4)
            | (b(pps.transform_skip) << 5)
            | (b(sps.amp) << 6)
            | (b(sps.strong_intra_smoothing) << 7)
            | (b(pps.sign_data_hiding) << 8)
            | (b(pps.constrained_intra_pred) << 9)
            | (b(pps.cu_qp_delta) << 10)
            | (b(pps.weighted_pred) << 11)
            | (b(pps.weighted_bipred) << 12)
            | (b(pps.transquant_bypass) << 13)
            | (b(pps.tiles) << 14)
            | (b(pps.entropy_coding_sync) << 15)
            | (b(pps.loop_filter_across_slices) << 16)
            | (b(pps.loop_filter_across_tiles) << 17)
            | (b(sps.pcm_loop_filter_disabled) << 18);
        pic.sps_max_dec_pic_buffering_minus1 = sps.max_dec_pic_buffering.saturating_sub(1) as u8;
        pic.bit_depth_luma_minus8 = (sps.bit_depth_luma - 8) as u8;
        pic.bit_depth_chroma_minus8 = (sps.bit_depth_chroma - 8) as u8;
        pic.pcm_sample_bit_depth_luma_minus1 = sps.pcm_bit_depth_luma.saturating_sub(1) as u8;
        pic.pcm_sample_bit_depth_chroma_minus1 = sps.pcm_bit_depth_chroma.saturating_sub(1) as u8;
        pic.log2_min_luma_coding_block_size_minus3 = (sps.log2_min_cb - 3) as u8;
        pic.log2_diff_max_min_luma_coding_block_size = sps.log2_diff_max_min_cb as u8;
        pic.log2_min_transform_block_size_minus2 = (sps.log2_min_tb - 2) as u8;
        pic.log2_diff_max_min_transform_block_size = sps.log2_diff_max_min_tb as u8;
        pic.log2_min_pcm_luma_coding_block_size_minus3 =
            sps.log2_min_pcm_cb.saturating_sub(3) as u8;
        pic.log2_diff_max_min_pcm_luma_coding_block_size = sps.log2_diff_max_min_pcm_cb as u8;
        pic.max_transform_hierarchy_depth_intra = sps.max_th_depth_intra as u8;
        pic.max_transform_hierarchy_depth_inter = sps.max_th_depth_inter as u8;
        pic.init_qp_minus26 = (pps.init_qp - 26) as i8;
        pic.diff_cu_qp_delta_depth = pps.diff_cu_qp_delta_depth as u8;
        pic.pps_cb_qp_offset = pps.cb_qp_offset as i8;
        pic.pps_cr_qp_offset = pps.cr_qp_offset as i8;
        pic.log2_parallel_merge_level_minus2 = (pps.log2_parallel_merge_level - 2) as u8;
        if pps.tiles {
            pic.num_tile_columns_minus1 = (pps.tile_columns - 1) as u8;
            pic.num_tile_rows_minus1 = (pps.tile_rows - 1) as u8;
            let (cols, rows) = pps.tile_sizes(sps);
            for (i, c) in cols.iter().take(19).enumerate() {
                pic.column_width_minus1[i] = c.saturating_sub(1) as u16;
            }
            for (i, r) in rows.iter().take(21).enumerate() {
                pic.row_height_minus1[i] = r.saturating_sub(1) as u16;
            }
        }
        let irap = is_irap(first.nal_type);
        let intra = slices.iter().all(|(s, _)| s.slice_type == SLICE_I);
        pic.slice_parsing_fields = b(pps.lists_modification_present)
            | (b(sps.long_term_present) << 1)
            | (b(sps.temporal_mvp) << 2)
            | (b(pps.cabac_init_present) << 3)
            | (b(pps.output_flag_present) << 4)
            | (b(pps.dependent_slice_segments) << 5)
            | (b(pps.slice_chroma_qp_offsets_present) << 6)
            | (b(sps.sao) << 7)
            | (b(pps.deblocking_override_enabled) << 8)
            | (b(pps.deblocking_disabled) << 9)
            | (b(pps.slice_header_extension_present) << 10)
            | (b(irap) << 11)
            | (b(is_idr(first.nal_type)) << 12)
            | (b(intra) << 13);
        pic.log2_max_pic_order_cnt_lsb_minus4 = (sps.log2_max_poc_lsb - 4) as u8;
        pic.num_short_term_ref_pic_sets = sps.st_rps.len() as u8;
        pic.num_long_term_ref_pic_sps = sps.lt_ref_pics.len() as u8;
        pic.num_ref_idx_l0_default_active_minus1 = (pps.num_ref_idx_default[0] - 1) as u8;
        pic.num_ref_idx_l1_default_active_minus1 = (pps.num_ref_idx_default[1] - 1) as u8;
        pic.pps_beta_offset_div2 = pps.beta_offset_div2 as i8;
        pic.pps_tc_offset_div2 = pps.tc_offset_div2 as i8;
        pic.num_extra_slice_header_bits = pps.num_extra_slice_header_bits as u8;
        pic.st_rps_bits = first.st_rps_bits;
        buffers.push(ctx.buffer(BUFFER_PICTURE_PARAMETER, &pic)?);

        if sps.scaling_list_enabled {
            let lists = pps
                .scaling
                .clone()
                .or_else(|| sps.scaling.clone())
                .unwrap_or_else(ScalingList::default_lists)
                .raster();
            let iq = IqMatrixHevc {
                scaling_list_4x4: lists.l4,
                scaling_list_8x8: lists.l8,
                scaling_list_16x16: lists.l16,
                scaling_list_32x32: lists.l32,
                scaling_list_dc_16x16: lists.dc16,
                scaling_list_dc_32x32: lists.dc32,
                reserved: [0; PADDING_LOW],
            };
            buffers.push(ctx.buffer(BUFFER_IQ_MATRIX, &iq)?);
        }

        let slot = |i: &u32| slot_of.get(i).copied().unwrap_or(0xff);
        let before: Vec<u8> = sets.st_before.iter().map(slot).collect();
        let after: Vec<u8> = sets.st_after.iter().map(slot).collect();
        let lt: Vec<u8> = sets.lt_curr.iter().map(slot).collect();
        let last = slices.len() - 1;
        for (n, (sh, nal)) in slices.iter().enumerate() {
            let mut sp: SliceParameterHevc = zeroed();
            sp.slice_data_size = nal.len() as u32;
            sp.slice_data_byte_offset = sh.data_byte_offset;
            sp.slice_segment_address = sh.address;
            sp.ref_pic_list = [[0xff; 15]; 2];
            if sh.slice_type != SLICE_I {
                let orders: [Vec<u8>; 2] = [
                    before.iter().chain(&after).chain(&lt).copied().collect(),
                    after.iter().chain(&before).chain(&lt).copied().collect(),
                ];
                let lists = if sh.slice_type == SLICE_B { 2 } else { 1 };
                for l in 0..lists {
                    let base = &orders[l];
                    if base.is_empty() {
                        continue;
                    }
                    let active = sh.num_ref_idx_active[l] as usize;
                    let len = active.max(base.len());
                    let temp: Vec<u8> = base.iter().copied().cycle().take(len).collect();
                    for i in 0..active.min(15) {
                        sp.ref_pic_list[l][i] = match &sh.list_entries[l] {
                            Some(entries) => temp.get(entries[i] as usize).copied().unwrap_or(0xff),
                            None => temp[i],
                        };
                    }
                }
            }
            sp.long_slice_flags = b(n == last)
                | (b(sh.dependent) << 1)
                | ((sh.slice_type & 3) << 2)
                | ((sh.colour_plane_id & 3) << 4)
                | (b(sh.sao_luma) << 6)
                | (b(sh.sao_chroma) << 7)
                | (b(sh.mvd_l1_zero) << 8)
                | (b(sh.cabac_init) << 9)
                | (b(sh.temporal_mvp) << 10)
                | (b(sh.deblocking_disabled) << 11)
                | (b(sh.collocated_from_l0) << 12)
                | (b(sh.loop_filter_across_slices) << 13);
            sp.collocated_ref_idx = if sh.temporal_mvp {
                sh.collocated_ref_idx as u8
            } else {
                0xff
            };
            sp.num_ref_idx_l0_active_minus1 = sh.num_ref_idx_active[0].saturating_sub(1) as u8;
            sp.num_ref_idx_l1_active_minus1 = sh.num_ref_idx_active[1].saturating_sub(1) as u8;
            sp.slice_qp_delta = sh.qp_delta as i8;
            sp.slice_cb_qp_offset = sh.cb_qp_offset as i8;
            sp.slice_cr_qp_offset = sh.cr_qp_offset as i8;
            sp.slice_beta_offset_div2 = sh.beta_offset_div2 as i8;
            sp.slice_tc_offset_div2 = sh.tc_offset_div2 as i8;
            if let Some(w) = &sh.weights {
                sp.luma_log2_weight_denom = w.luma_log2_denom as u8;
                sp.delta_chroma_log2_weight_denom = w.delta_chroma_log2_denom as i8;
                sp.delta_luma_weight_l0 = w.delta_luma[0];
                sp.luma_offset_l0 = w.luma_offset[0];
                sp.delta_chroma_weight_l0 = w.delta_chroma[0];
                sp.chroma_offset_l0 = w.chroma_offset[0];
                sp.delta_luma_weight_l1 = w.delta_luma[1];
                sp.luma_offset_l1 = w.luma_offset[1];
                sp.delta_chroma_weight_l1 = w.delta_chroma[1];
                sp.chroma_offset_l1 = w.chroma_offset[1];
            }
            sp.five_minus_max_num_merge_cand = sh.five_minus_max_merge_cand as u8;
            sp.num_entry_point_offsets = sh.num_entry_points as u16;
            sp.slice_data_num_emu_prevn_bytes = sh.emulation_bytes as u16;
            buffers.push(ctx.buffer(BUFFER_SLICE_PARAMETER, &sp)?);
            buffers.push(ctx.buffer_slice(BUFFER_SLICE_DATA, nal)?);
        }
        ctx.picture(surface.id, buffers)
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
        let surface = frame.surface.clone();
        let (pts, duration, size, color) = (frame.pts, frame.duration, frame.size, frame.color);
        if !frame.reference {
            self.dpb.remove(index);
        }
        match self.make_frame(&surface, pts, duration, size, color) {
            Ok(frame) => {
                self.events.push_back(Event::Output(frame));
                self.queued_outputs += 1;
            }
            Err(e) => {
                self.failed = Some(e.clone());
                self.events.push_back(Event::Error(e));
            }
        }
    }

    fn make_frame(
        &self,
        surface: &Arc<Surface>,
        pts: i64,
        duration: Option<i64>,
        size: (u32, u32),
        color: ColorSpace,
    ) -> Result<VideoFrame> {
        let ctx = self.ctx.as_ref().expect("context exists");
        ctx.sync(surface.id)?;
        let data = match self.cfg.output {
            OutputPreference::Cpu(_) => read_back(&self.dev, surface, size)?,
            _ => FrameData::Native(export_dma(&self.dev, surface)?),
        };
        Ok(VideoFrame {
            width: size.0,
            height: size.1,
            pts_us: pts,
            duration_us: duration,
            color,
            hdr: None,
            data,
        })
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
        if let Some(pool) = &self.pool {
            if pool.available() == 0 {
                return Err(SubmitError::Full(input));
            }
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
        self.prev_tid0_poc = 0;
        Ok(())
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.events.clear();
        self.dpb.clear();
        self.ctx = None;
        self.pool = None;
    }
}

impl Drop for HevcDecoder {
    fn drop(&mut self) {
        self.close();
    }
}
