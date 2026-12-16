use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use crate::parse::hevc_dpb::{RefSets, Tracker};
use crate::parse::hevc_stream::{HevcStream, Unit};
use crate::{
    Chunk, ColorSpace, Error, Event, FlushId, FrameData, Instance, Layer, Matrix, OutputFormat,
    OutputPreference, PixelFormat, Range, Result, SubmitError, VideoDecoderConfig, VideoFrame,
};

use super::decoder::{export_dma, read_back};
use super::ffi::*;
use super::hevc::*;
use super::probe::Device;
use super::structs::*;
use super::va::{Config, Context, Surface, SurfacePool};

const OUTPUT_CAP: usize = 8;
const SPARE_SURFACES: usize = OUTPUT_CAP + 4;

#[derive(Clone)]
struct Pic {
    surface: Arc<Surface>,
    pts: i64,
    duration: Option<i64>,
    size: (u32, u32),
    color: ColorSpace,
}

pub struct HevcDecoder {
    dev: Arc<Device>,
    config: Config,
    cfg: VideoDecoderConfig,
    ctx: Option<Context>,
    pool: Option<Arc<SurfacePool>>,
    active: Option<(u32, u32, u32)>,
    stream: HevcStream,
    tracker: Tracker<Pic>,
    events: VecDeque<Event<VideoFrame>>,
    queued_outputs: usize,
    next_flush: u64,
    need_key: bool,
    need_more: bool,
    failed: Option<Error>,
    closed: bool,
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
            stream: HevcStream::default(),
            tracker: Tracker::new(),
            events: VecDeque::new(),
            queued_outputs: 0,
            next_flush: 1,
            need_key: true,
            need_more: false,
            failed: None,
            closed: false,
            display: (0, 0),
            color: ColorSpace::default(),
        };
        decoder.stream.ingest_side_data(&decoder.cfg.side_data);
        Ok(decoder)
    }

    fn decode_access_unit(&mut self, chunk: &Chunk) -> Result<()> {
        self.stream.ingest_side_data(&chunk.side_data);
        for unit in self.stream.units(&chunk.data, self.cfg.packaging) {
            match unit? {
                Unit::EndOfSequence => self.tracker.end_of_sequence(),
                Unit::Picture(p) => self.decode_picture(&p.slices, &p.sps, &p.pps, chunk)?,
            }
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
        self.tracker.frames.clear();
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

    fn decode_picture(
        &mut self,
        slices: &[(SliceHeader, Vec<u8>)],
        sps: &Sps,
        pps: &Pps,
        chunk: &Chunk,
    ) -> Result<()> {
        let first = &slices[0].0;
        let Some(no_rasl_output) = self.tracker.admit(first)? else {
            return Ok(());
        };
        self.ensure_context(sps)?;
        let started = self.tracker.start(sps, first, no_rasl_output);
        for pic in started.outputs {
            self.emit(&pic);
        }
        let poc = started.poc;
        let pool = self.pool.clone().expect("context exists");
        let surface = pool
            .take()
            .ok_or_else(|| Error::resource_limit("no free decode surface"))?;
        let mut buffers: Vec<VaBufferId> = Vec::new();
        let result = self.render(slices, sps, pps, poc, &started.sets, &surface, &mut buffers);
        let ctx = self.ctx.as_ref().expect("context exists");
        for b in &buffers {
            ctx.destroy_buffer(*b);
        }
        result?;
        let pic = Pic {
            surface,
            pts: chunk.pts_us,
            duration: chunk.duration_us,
            size: self.display,
            color: self.color,
        };
        for out in self.tracker.finish(pic, poc, first.pic_output) {
            self.emit(&out);
        }
        if self.tracker.waiting() == 0 {
            self.need_more = true;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn render(
        &self,
        slices: &[(SliceHeader, Vec<u8>)],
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
        let mut slot_of: HashMap<u64, u8> = HashMap::new();
        for (slot, f) in self
            .tracker
            .frames
            .iter()
            .filter(|f| f.reference)
            .take(15)
            .enumerate()
        {
            let id = f.id;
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
            pic.reference_frames[slot] = PictureHevc::new(f.payload.surface.id, f.poc, flags);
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

        let slot = |i: &u64| slot_of.get(i).copied().unwrap_or(0xff);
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

    fn emit(&mut self, pic: &Pic) {
        match self.make_frame(&pic.surface, pic.pts, pic.duration, pic.size, pic.color) {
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

    fn bump_all(&mut self) {
        for pic in self.tracker.flush() {
            self.emit(&pic);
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
        self.tracker.reset();
        self.events.clear();
        self.queued_outputs = 0;
        self.failed = None;
        self.need_key = true;
        self.need_more = false;
        Ok(())
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.events.clear();
        self.tracker.frames.clear();
        self.ctx = None;
        self.pool = None;
    }
}

impl Drop for HevcDecoder {
    fn drop(&mut self) {
        self.close();
    }
}
