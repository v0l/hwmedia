use std::sync::Arc;

use crate::parse::av1::*;
use crate::parse::av1_stream::{Av1Sink, Av1Stream};
use crate::{
    Chunk, ColorSpace, Error, Layer, OutputPreference, PixelFormat, Result, VideoDecoderConfig,
};

use super::ffi::*;
use super::probe::Device;
use super::queue::{Meta, Queue, VaCodec, SPARE_SURFACES};
use super::structs::*;
use super::va::{Config, Context, Surface, SurfaceFormat, SurfacePool};

const REFERENCE_SLOTS: usize = 8;

#[derive(Clone, Default)]
struct Held {
    state: RefState,
    surface: Option<Arc<Surface>>,
}

pub struct Av1Decoder {
    dev: Arc<Device>,
    config: Option<Config>,
    cfg: VideoDecoderConfig,
    ctx: Option<Context>,
    pool: Option<Arc<SurfacePool>>,
    active: Option<(u32, u32, u8)>,
    stream: Av1Stream,
    refs: [Held; REFERENCE_SLOTS],
    queue: Queue,
    color: ColorSpace,
}

impl Av1Decoder {
    pub fn open(dev: &Arc<Device>, cfg: VideoDecoderConfig) -> Result<Self> {
        if let OutputPreference::Cpu(format) = cfg.output {
            if !matches!(
                format,
                PixelFormat::Nv12
                    | PixelFormat::P010
                    | PixelFormat::P012
                    | PixelFormat::Nv16
                    | PixelFormat::P210
                    | PixelFormat::P216
                    | PixelFormat::I444
                    | PixelFormat::I444P16
                    | PixelFormat::I444P12
            ) {
                return Err(Error::unsupported(
                    Layer::Backend,
                    "the VA-API AV1 decoder gives CPU frames as 420, 422 or 444 at 8, 10 or 12 bit",
                ));
            }
        }
        if matches!(cfg.profile, Some(p) if p > 1) {
            return Err(Error::unsupported(
                Layer::Capability,
                "only AV1 Main and High profiles are decoded through VA-API",
            ));
        }
        let mut decoder = Av1Decoder {
            queue: Queue::new(dev, cfg.output),
            dev: dev.clone(),
            config: None,
            color: cfg.color,
            cfg,
            ctx: None,
            pool: None,
            active: None,
            stream: Av1Stream::default(),
            refs: Default::default(),
        };
        let side_data = decoder.cfg.side_data.clone();
        decoder.ingest_side_data(&side_data);
        Ok(decoder)
    }

    fn ensure_context(&mut self, seq: &SequenceHeader, h: &FrameHeader) -> Result<()> {
        let key = (h.upscaled_width, h.frame_height, seq.bit_depth);
        if self.active == Some(key) {
            return Ok(());
        }
        if h.frame_type != KEY_FRAME && self.active.is_some() {
            return Err(Error::unsupported(
                Layer::Capability,
                "AV1 size or depth changes on a non key frame are not decoded",
            ));
        }
        if seq.profile > 1 || seq.mono_chrome {
            return Err(Error::unsupported(
                Layer::Capability,
                "only AV1 Main and High profiles are decoded through VA-API",
            ));
        }
        let chroma = match (seq.subsampling_x, seq.subsampling_y) {
            (1, 1) => crate::ChromaFormat::Yuv420,
            (1, 0) => crate::ChromaFormat::Yuv422,
            (0, 0) => crate::ChromaFormat::Yuv444,
            _ => {
                return Err(Error::unsupported(
                    Layer::Capability,
                    "AV1 chroma subsampling is not decoded through VA-API",
                ));
            }
        };
        let format = SurfaceFormat::of(seq.bit_depth, chroma)?;
        self.cfg.output.check_format(format)?;
        self.refs = Default::default();
        self.ctx = None;
        self.pool = None;
        self.config = None;
        let mut attribs = [ConfigAttrib {
            kind: ATTRIB_RT_FORMAT,
            value: format.rt,
        }];
        let va_profile = if seq.profile == 1 {
            super::caps::PROFILE_AV1_1
        } else {
            super::caps::PROFILE_AV1_0
        };
        let config = Config::new(&self.dev, va_profile, 1, &mut attribs)?;
        let (width, height) = (h.upscaled_width, h.frame_height);
        let count = REFERENCE_SLOTS + 1 + SPARE_SURFACES;
        let pool = SurfacePool::new(&self.dev, format, width, height, count)?;
        let mut ids = pool.ids();
        let mut ctx = Context::new(&self.dev, &config, width, height, &mut ids)?;
        ctx.deadline = self.cfg.sync_timeout.unwrap_or(ctx.deadline);
        self.config = Some(config);
        self.ctx = Some(ctx);
        self.pool = Some(pool);
        self.active = Some(key);
        self.color = seq.color_over(self.cfg.color);
        self.queue.format_changed((width, height), self.color);
        Ok(())
    }

    fn output(&mut self, surface: &Arc<Surface>, size: (u32, u32), chunk: &Chunk) {
        let meta = Meta {
            pts: chunk.pts_us,
            duration: chunk.duration_us,
            size,
            color: self.color,
        };
        self.queue.emit(self.ctx.as_ref(), surface, meta);
    }

    fn picture(&self, seq: &SequenceHeader, h: &FrameHeader, surface: u32) -> PictureParameterAv1 {
        let b = u32::from;
        let mut pic: PictureParameterAv1 = zeroed();
        pic.profile = seq.profile;
        pic.order_hint_bits_minus_1 = seq.order_hint_bits.saturating_sub(1) as u8;
        pic.bit_depth_idx = (seq.bit_depth - 8) / 2;
        pic.matrix_coefficients = seq.matrix_coefficients;
        pic.seq_info_fields = b(seq.still_picture)
            | (b(seq.use_128x128_superblock) << 1)
            | (b(seq.enable_filter_intra) << 2)
            | (b(seq.enable_intra_edge_filter) << 3)
            | (b(seq.enable_interintra_compound) << 4)
            | (b(seq.enable_masked_compound) << 5)
            | (b(seq.enable_dual_filter) << 6)
            | (b(seq.enable_order_hint) << 7)
            | (b(seq.enable_jnt_comp) << 8)
            | (b(seq.enable_cdef) << 9)
            | (b(seq.mono_chrome) << 10)
            | (b(seq.color_range) << 11)
            | (u32::from(seq.subsampling_x) << 12)
            | (u32::from(seq.subsampling_y) << 13)
            | (u32::from(seq.chroma_sample_position & 1) << 14)
            | (b(seq.film_grain_params_present) << 15);
        pic.current_frame = surface;
        pic.current_display_picture = surface;
        pic.frame_width_minus1 = (h.upscaled_width - 1) as u16;
        pic.frame_height_minus1 = (h.frame_height - 1) as u16;
        for (slot, held) in pic.ref_frame_map.iter_mut().zip(&self.refs) {
            *slot = held.surface.as_ref().map_or(VA_INVALID_ID, |s| s.id);
        }
        pic.ref_frame_idx = h.ref_frame_idx;
        pic.primary_ref_frame = h.primary_ref_frame;
        pic.order_hint = h.order_hint;
        pic.segment_info_fields = b(h.seg.enabled)
            | (b(h.seg.update_map) << 1)
            | (b(h.seg.temporal_update) << 2)
            | (b(h.seg.update_data) << 3);
        pic.feature_data = h.seg.feature_data;
        pic.feature_mask = h.seg.feature_enabled;
        pic.tile_cols = h.tile.cols as u8;
        pic.tile_rows = h.tile.rows as u8;
        for (to, from) in pic
            .width_in_sbs_minus_1
            .iter_mut()
            .zip(&h.tile.width_in_sbs_minus1)
        {
            *to = *from;
        }
        for (to, from) in pic
            .height_in_sbs_minus_1
            .iter_mut()
            .zip(&h.tile.height_in_sbs_minus1)
        {
            *to = *from;
        }
        pic.context_update_tile_id = h.tile.context_update_tile_id;
        pic.pic_info_fields = u32::from(h.frame_type)
            | (b(h.show_frame) << 2)
            | (b(h.showable_frame) << 3)
            | (b(h.error_resilient_mode) << 4)
            | (b(h.disable_cdf_update) << 5)
            | (b(h.allow_screen_content_tools) << 6)
            | (b(h.force_integer_mv) << 7)
            | (b(h.allow_intrabc) << 8)
            | (b(h.use_superres) << 9)
            | (b(h.allow_high_precision_mv) << 10)
            | (b(h.is_motion_mode_switchable) << 11)
            | (b(h.use_ref_frame_mvs) << 12)
            | (b(h.disable_frame_end_update_cdf) << 13)
            | (b(h.tile.uniform) << 14)
            | (b(h.allow_warped_motion) << 15);
        pic.superres_scale_denominator = 8;
        pic.interp_filter = h.interpolation_filter;
        pic.filter_level = [h.lf.level[0], h.lf.level[1]];
        pic.filter_level_u = h.lf.level[2];
        pic.filter_level_v = h.lf.level[3];
        pic.loop_filter_info_fields = (h.lf.sharpness & 7)
            | (u8::from(h.lf.delta_enabled) << 3)
            | (u8::from(h.lf.delta_update) << 4);
        pic.ref_deltas = h.lf.ref_deltas;
        pic.mode_deltas = h.lf.mode_deltas;
        pic.base_qindex = h.quant.base_q_idx;
        pic.y_dc_delta_q = h.quant.delta_q_y_dc;
        pic.u_dc_delta_q = h.quant.delta_q_u_dc;
        pic.u_ac_delta_q = h.quant.delta_q_u_ac;
        pic.v_dc_delta_q = h.quant.delta_q_v_dc;
        pic.v_ac_delta_q = h.quant.delta_q_v_ac;
        pic.qmatrix_fields = u16::from(h.quant.using_qmatrix)
            | (u16::from(h.quant.qm_y) << 1)
            | (u16::from(h.quant.qm_u) << 5)
            | (u16::from(h.quant.qm_v) << 9);
        pic.mode_control_fields = b(h.delta_q_present)
            | (u32::from(h.delta_q_res) << 1)
            | (b(h.delta_lf_present) << 3)
            | (u32::from(h.delta_lf_res) << 4)
            | (b(h.delta_lf_multi) << 6)
            | (u32::from(h.tx_mode) << 7)
            | (b(h.reference_select) << 9)
            | (b(h.reduced_tx_set) << 10)
            | (b(h.skip_mode_present) << 11);
        pic.cdef_damping_minus_3 = h.cdef.damping_minus_3;
        pic.cdef_bits = h.cdef.bits;
        let strength = |pri: u8, sec: u8| (pri << 2) | sec.min(3);
        for i in 0..8 {
            pic.cdef_y_strengths[i] = strength(h.cdef.y_pri[i], h.cdef.y_sec[i]);
            pic.cdef_uv_strengths[i] = strength(h.cdef.uv_pri[i], h.cdef.uv_sec[i]);
        }
        if h.uses_lr {
            let unit_shift = h.lr.size[0].trailing_zeros().saturating_sub(6) as u16;
            pic.loop_restoration_fields = u16::from(h.lr.kind[0])
                | (u16::from(h.lr.kind[1]) << 2)
                | (u16::from(h.lr.kind[2]) << 4)
                | (unit_shift << 6)
                | (u16::from(h.lr.size[1] != h.lr.size[0]) << 8);
        }
        for (i, warped) in pic.wm.iter_mut().enumerate() {
            warped.wmtype = u32::from(h.gm_type[i + 1]);
            warped.wmmat[..6].copy_from_slice(&h.gm_params[i + 1]);
        }
        pic
    }

    fn render(
        &self,
        pic: &PictureParameterAv1,
        data: &[u8],
        tiles: &[(usize, usize)],
        cols: usize,
        buffers: &mut Vec<VaBufferId>,
    ) -> Result<()> {
        let ctx = self.ctx.as_ref().expect("context exists");
        let first = tiles.first().map_or(0, |(offset, _)| *offset);
        let params: Vec<SliceParameterAv1> = tiles
            .iter()
            .enumerate()
            .map(|(n, (offset, size))| {
                let mut tile: SliceParameterAv1 = zeroed();
                tile.slice_data_size = *size as u32;
                tile.slice_data_offset = (offset - first) as u32;
                tile.tile_row = (n / cols) as u16;
                tile.tile_column = (n % cols) as u16;
                tile.tg_end = (tiles.len() - 1) as u16;
                tile
            })
            .collect();
        buffers.push(ctx.buffer(BUFFER_PICTURE_PARAMETER, pic)?);
        buffers.push(ctx.buffer_array(BUFFER_SLICE_PARAMETER, &params)?);
        buffers.push(ctx.buffer_slice(BUFFER_SLICE_DATA, &data[first..])?);
        ctx.picture(pic.current_frame, buffers)
    }
}

impl Av1Sink for Av1Decoder {
    fn stream(&mut self) -> &mut Av1Stream {
        &mut self.stream
    }

    fn ref_states(&self) -> [RefState; 8] {
        std::array::from_fn(|i| self.refs[i].state.clone())
    }

    fn show_existing(&mut self, header: &FrameHeader, chunk: &Chunk) -> Result<()> {
        let held = self.refs[header.frame_to_show].clone();
        let surface = held.surface.clone().ok_or_else(|| {
            Error::invalid_state("show_existing_frame names a reference with no picture")
        })?;
        let size = (held.state.upscaled_width, held.state.frame_height);
        self.output(&surface, size, chunk);
        if header.frame_type == KEY_FRAME {
            self.refs = std::array::from_fn(|_| held.clone());
        }
        Ok(())
    }

    fn decode_frame(
        &mut self,
        seq: &SequenceHeader,
        h: &FrameHeader,
        data: &[u8],
        tiles: &[(usize, usize)],
        chunk: &Chunk,
    ) -> Result<()> {
        let missing = !h.is_intra()
            && h.ref_frame_idx
                .iter()
                .any(|&i| self.refs[i as usize].surface.is_none());
        if missing || (self.active.is_none() && h.frame_type != KEY_FRAME) {
            return Err(Error::invalid_state(
                "the stream has no decodable start: a frame refers to a picture that was not decoded",
            ));
        }
        if h.film_grain.apply_grain {
            return Err(Error::unsupported(
                Layer::Capability,
                "AV1 film grain is not applied by this decoder",
            ));
        }
        if h.use_superres {
            return Err(Error::unsupported(
                Layer::Capability,
                "AV1 superres is not decoded",
            ));
        }
        self.ensure_context(seq, h)?;
        let surface = self
            .pool
            .clone()
            .expect("context exists")
            .take()
            .ok_or_else(|| Error::resource_limit("no free decode surface"))?;
        let pic = self.picture(seq, h, surface.id);
        let mut buffers = Vec::new();
        let result = self.render(&pic, data, tiles, h.tile.cols, &mut buffers);
        let ctx = self.ctx.as_ref().expect("context exists");
        for b in &buffers {
            ctx.destroy_buffer(*b);
        }
        result?;
        let state = h.state_after(seq);
        for (i, held) in self.refs.iter_mut().enumerate() {
            if h.refresh_frame_flags & (1 << i) != 0 {
                *held = Held {
                    state: state.clone(),
                    surface: Some(surface.clone()),
                };
            }
        }
        if h.show_frame {
            self.output(&surface, (h.upscaled_width, h.frame_height), chunk);
        }
        Ok(())
    }
}

impl VaCodec for Av1Decoder {
    fn queue(&mut self) -> &mut Queue {
        &mut self.queue
    }

    fn pool(&self) -> Option<&Arc<SurfacePool>> {
        self.pool.as_ref()
    }

    fn decode(&mut self, chunk: &Chunk) -> Result<()> {
        let before = self.queue.queued();
        let result = self.decode_temporal_unit(chunk);
        self.queue.need_more = self.queue.queued() == before;
        result
    }

    fn reset(&mut self) {
        self.refs = Default::default();
    }

    fn release(&mut self) {
        self.refs = Default::default();
        self.ctx = None;
        self.pool = None;
    }
}
