use std::sync::Arc;

use crate::{
    Chunk, ColorSpace, Error, Layer, OutputPreference, PixelFormat, Result, VideoDecoderConfig,
};

use super::ffi::*;
use super::probe::Device;
use super::queue::{Meta, Queue, SPARE_SURFACES, VaCodec};
use super::structs::*;
use super::va::{Config, Context, Surface, SurfaceFormat, SurfacePool};
use super::vp9::*;

pub struct Vp9Decoder {
    dev: Arc<Device>,
    config: Option<Config>,
    cfg: VideoDecoderConfig,
    ctx: Option<Context>,
    pool: Option<Arc<SurfacePool>>,
    active: Option<(u32, u32, u32)>,
    slots: [Option<Arc<Surface>>; 8],
    state: Persistent,
    queue: Queue,
    color: ColorSpace,
}

impl Vp9Decoder {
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
                    "the VA-API VP9 decoder gives CPU frames as 420, 422 or 444 at 8, 10 or 12 bit",
                ));
            }
        }
        if matches!(cfg.profile, Some(p) if p > 3) {
            return Err(Error::unsupported(
                Layer::Capability,
                "only VP9 profiles 0, 1, 2 and 3 are decoded through VA-API",
            ));
        }
        Ok(Vp9Decoder {
            queue: Queue::new(dev, cfg.output),
            dev: dev.clone(),
            config: None,
            color: cfg.color,
            cfg,
            ctx: None,
            pool: None,
            active: None,
            slots: Default::default(),
            state: Persistent::default(),
        })
    }

    fn ensure_context(&mut self, h: &FrameHeader) -> Result<()> {
        let key = (h.width, h.height, h.bit_depth);
        if self.active == Some(key) {
            return Ok(());
        }
        if h.frame_type != KEY_FRAME && self.active.is_some() {
            return Err(Error::unsupported(
                Layer::Capability,
                "VP9 size or depth changes on a non key frame are not decoded",
            ));
        }
        let depth = h.bit_depth as u8;
        let chroma = match h.subsampling {
            (1, 1) => crate::ChromaFormat::Yuv420,
            (1, 0) => crate::ChromaFormat::Yuv422,
            (0, 0) => crate::ChromaFormat::Yuv444,
            _ => {
                return Err(Error::unsupported(
                    Layer::Capability,
                    "VP9 chroma subsampling is not decoded through VA-API",
                ));
            }
        };
        let format = SurfaceFormat::of(depth, chroma)?;
        self.cfg.output.check_format(format)?;
        let profile = match h.profile {
            0 => super::caps::PROFILE_VP9_0,
            1 => super::caps::PROFILE_VP9_1,
            2 => super::caps::PROFILE_VP9_2,
            3 => super::caps::PROFILE_VP9_3,
            _ => {
                return Err(Error::unsupported(
                    Layer::Capability,
                    "VP9 profile is not decoded through VA-API",
                ));
            }
        };
        self.slots = Default::default();
        self.ctx = None;
        self.pool = None;
        self.config = None;
        let mut attribs = [ConfigAttrib {
            kind: ATTRIB_RT_FORMAT,
            value: format.rt,
        }];
        let config = match Config::new(&self.dev, profile, 1, &mut attribs) {
            Ok(config) => config,
            Err(e) if e.kind == crate::ErrorKind::Unsupported => {
                return Err(Error::unsupported(
                    Layer::Capability,
                    format!(
                        "driver refuses VP9 profile {profile} at {depth} bit {:?}: {e}",
                        chroma
                    ),
                ));
            }
            Err(e) => return Err(e),
        };
        let count = 8 + 1 + SPARE_SURFACES;
        let pool = match SurfacePool::new(&self.dev, format, h.width, h.height, count) {
            Ok(pool) => pool,
            Err(e) if e.kind == crate::ErrorKind::Unsupported => {
                return Err(Error::unsupported(
                    Layer::Capability,
                    format!(
                        "driver refuses {:?} for VP9 profile {profile}: {e}",
                        format.pixel
                    ),
                ));
            }
            Err(e) => return Err(e),
        };
        let mut ids = pool.ids();
        let mut ctx = Context::new(&self.dev, &config, h.width, h.height, &mut ids)?;
        self.config = Some(config);
        ctx.deadline = self.cfg.sync_timeout.unwrap_or(ctx.deadline);
        self.ctx = Some(ctx);
        self.pool = Some(pool);
        self.active = Some(key);
        self.queue.format_changed((h.width, h.height), self.color);
        Ok(())
    }

    fn decode_chunk(&mut self, chunk: &Chunk) -> Result<()> {
        for frame in split_superframe(&chunk.data) {
            let h = parse_frame_header(frame, &mut self.state)
                .ok_or_else(|| Error::invalid_state("bad VP9 frame header"))?;
            if let Some(slot) = h.show_existing {
                let surface = self.slots[slot]
                    .clone()
                    .ok_or_else(|| Error::invalid_state("VP9 shows an empty reference slot"))?;
                self.output(&surface, chunk);
                continue;
            }
            if h.profile > 3 || !matches!(h.bit_depth, 8 | 10 | 12) {
                return Err(Error::unsupported(
                    Layer::Capability,
                    format!(
                        "VP9 profile {} at {} bits is not decoded through VA-API",
                        h.profile, h.bit_depth
                    ),
                ));
            }
            if self.active.is_none() && h.frame_type != KEY_FRAME {
                return Err(Error::invalid_state(
                    "the stream has no decodable start: no key frame before a delta frame",
                ));
            }
            self.ensure_context(&h)?;
            if !h.intra() && h.ref_idx.iter().any(|&i| self.slots[i].is_none()) {
                return Err(Error::invalid_state("VP9 frame refers to an empty slot"));
            }
            let pool = self.pool.clone().expect("context exists");
            let surface = pool
                .take()
                .ok_or_else(|| Error::resource_limit("no free decode surface"))?;
            let mut buffers = Vec::new();
            let result = self.render(&h, frame, &surface, &mut buffers);
            let ctx = self.ctx.as_ref().expect("context exists");
            for b in &buffers {
                ctx.destroy_buffer(*b);
            }
            match result {
                Ok(()) => {}
                Err(e) if matches!(e.kind, crate::ErrorKind::Platform(_)) => {
                    return Err(Error::unsupported(
                        Layer::Capability,
                        format!(
                            "driver rejected VP9 profile {} at {} bit: {e}",
                            h.profile, h.bit_depth
                        ),
                    ));
                }
                Err(e) => return Err(e),
            }
            for i in 0..8 {
                if h.refresh_flags & (1 << i) != 0 {
                    self.slots[i] = Some(surface.clone());
                    self.state.slot_sizes[i] = (h.width, h.height);
                }
            }
            if h.show_frame {
                self.output(&surface, chunk);
            }
        }
        Ok(())
    }

    fn render(
        &self,
        h: &FrameHeader,
        frame: &[u8],
        surface: &Arc<Surface>,
        buffers: &mut Vec<VaBufferId>,
    ) -> Result<()> {
        let ctx = self.ctx.as_ref().expect("context exists");
        let mut pic: PictureParameterVp9 = zeroed();
        pic.frame_width = h.width as u16;
        pic.frame_height = h.height as u16;
        for (i, slot) in self.slots.iter().enumerate() {
            pic.reference_frames[i] = slot.as_ref().map(|s| s.id).unwrap_or(VA_INVALID_ID);
        }
        let b = u32::from;
        let (last, golden, alt) = if h.intra() {
            (0, 0, 0)
        } else {
            (
                h.ref_idx[0] as u32,
                h.ref_idx[1] as u32,
                h.ref_idx[2] as u32,
            )
        };
        pic.pic_fields = h.subsampling.0
            | (h.subsampling.1 << 1)
            | (h.frame_type << 2)
            | (b(h.show_frame) << 3)
            | (b(h.error_resilient) << 4)
            | (b(h.intra_only) << 5)
            | (b(h.high_precision_mv) << 6)
            | ((h.interp_filter & 7) << 7)
            | (b(h.frame_parallel) << 10)
            | ((h.reset_frame_context & 3) << 11)
            | (b(h.refresh_frame_context) << 13)
            | ((h.frame_context_idx & 3) << 14)
            | (b(h.segmentation) << 16)
            | (b(h.seg_temporal_update) << 17)
            | (b(h.seg_update_map) << 18)
            | (last << 19)
            | (b(h.sign_bias[0]) << 22)
            | (golden << 23)
            | (b(h.sign_bias[1]) << 26)
            | (alt << 27)
            | (b(h.sign_bias[2]) << 30)
            | (b(h.lossless()) << 31);
        pic.filter_level = h.filter_level as u8;
        pic.sharpness_level = h.sharpness as u8;
        pic.log2_tile_rows = h.log2_tile_rows as u8;
        pic.log2_tile_columns = h.log2_tile_cols as u8;
        pic.frame_header_length_in_bytes = h.uncompressed_size as u8;
        pic.first_partition_size = h.header_size as u16;
        if h.segmentation {
            pic.mb_segment_tree_probs = self.state.tree_probs;
            pic.segment_pred_probs = self.state.pred_probs;
        } else {
            pic.mb_segment_tree_probs = [255; 7];
            pic.segment_pred_probs = [255; 3];
        }
        pic.profile = h.profile as u8;
        pic.bit_depth = if h.bit_depth == 12 {
            2
        } else {
            h.bit_depth as u8
        };
        buffers.push(ctx.buffer(BUFFER_PICTURE_PARAMETER, &pic)?);

        let mut sp: SliceParameterVp9 = zeroed();
        sp.slice_data_size = frame.len() as u32;
        for (seg, param) in sp.seg_param.iter_mut().enumerate() {
            let q = h.segment_qindex(&self.state, seg);
            param.luma_dc_quant_scale = dc_q(q + h.delta_q[0], h.bit_depth);
            param.luma_ac_quant_scale = ac_q(q, h.bit_depth);
            param.chroma_dc_quant_scale = dc_q(q + h.delta_q[1], h.bit_depth);
            param.chroma_ac_quant_scale = ac_q(q + h.delta_q[2], h.bit_depth);
            param.filter_level = h.segment_filter_levels(&self.state, seg);
            if h.segmentation {
                let reference = self.state.features[seg][2];
                let skip = self.state.features[seg][3];
                param.segment_flags = u16::from(reference.enabled)
                    | (((reference.value & 3) as u16) << 1)
                    | (u16::from(skip.enabled) << 3);
            }
        }
        buffers.push(ctx.buffer(BUFFER_SLICE_PARAMETER, &sp)?);
        buffers.push(ctx.buffer_slice(BUFFER_SLICE_DATA, frame)?);
        ctx.picture(surface.id, buffers)
    }

    fn output(&mut self, surface: &Arc<Surface>, chunk: &Chunk) {
        let meta = Meta {
            pts: chunk.pts_us,
            duration: chunk.duration_us,
            size: self.active.map_or((0, 0), |(w, h, _)| (w, h)),
            color: self.color,
        };
        self.queue.emit(self.ctx.as_ref(), surface, meta);
    }
}

impl VaCodec for Vp9Decoder {
    fn queue(&mut self) -> &mut Queue {
        &mut self.queue
    }

    fn pool(&self) -> Option<&Arc<SurfacePool>> {
        self.pool.as_ref()
    }

    fn decode(&mut self, chunk: &Chunk) -> Result<()> {
        let before = self.queue.queued();
        let result = self.decode_chunk(chunk);
        self.queue.need_more = self.queue.queued() == before;
        result
    }

    fn reset(&mut self) {
        self.slots = Default::default();
        self.state = Persistent::default();
    }

    fn release(&mut self) {
        self.slots = Default::default();
        self.ctx = None;
        self.pool = None;
    }
}
