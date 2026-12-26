use std::collections::VecDeque;
use std::sync::Arc;

use crate::{
    Chunk, ColorSpace, Error, Event, FlushId, FrameData, Instance, Layer, OutputFormat,
    OutputPreference, PixelFormat, Result, SubmitError, VideoDecoderConfig, VideoFrame,
};

use super::decoder::{export_dma, read_back};
use super::ffi::*;
use super::probe::Device;
use super::structs::*;
use super::va::{Config, Context, Surface, SurfaceFormat, SurfacePool};
use super::vp9::*;

const OUTPUT_CAP: usize = 8;
const SPARE_SURFACES: usize = OUTPUT_CAP + 4;

pub struct Vp9Decoder {
    dev: Arc<Device>,
    config: Option<Config>,
    cfg: VideoDecoderConfig,
    ctx: Option<Context>,
    pool: Option<Arc<SurfacePool>>,
    active: Option<(u32, u32, u32)>,
    slots: [Option<Arc<Surface>>; 8],
    state: Persistent,
    events: VecDeque<Event<VideoFrame>>,
    queued_outputs: usize,
    next_flush: u64,
    need_key: bool,
    need_more: bool,
    failed: Option<Error>,
    closed: bool,
    color: ColorSpace,
}

impl Vp9Decoder {
    pub fn open(dev: &Arc<Device>, cfg: VideoDecoderConfig) -> Result<Self> {
        if let OutputPreference::Cpu(format) = cfg.output {
            if !matches!(format, PixelFormat::Nv12 | PixelFormat::P010) {
                return Err(Error::unsupported(
                    Layer::Backend,
                    "the VA-API VP9 decoder gives CPU frames as NV12 or P010 only",
                ));
            }
        }
        if matches!(cfg.profile, Some(p) if p != 0 && p != 2) {
            return Err(Error::unsupported(
                Layer::Capability,
                "only VP9 profiles 0 and 2 are decoded through VA-API",
            ));
        }
        Ok(Vp9Decoder {
            dev: dev.clone(),
            config: None,
            color: cfg.color,
            cfg,
            ctx: None,
            pool: None,
            active: None,
            slots: Default::default(),
            state: Persistent::default(),
            events: VecDeque::new(),
            queued_outputs: 0,
            next_flush: 1,
            need_key: true,
            need_more: false,
            failed: None,
            closed: false,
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
        let format = SurfaceFormat::of_depth(depth)?;
        self.cfg.output.check_depth(depth)?;
        let profile = if h.profile == 2 {
            super::caps::PROFILE_VP9_2
        } else {
            super::caps::PROFILE_VP9_0
        };
        self.slots = Default::default();
        self.ctx = None;
        self.pool = None;
        self.config = None;
        let mut attribs = [ConfigAttrib {
            kind: ATTRIB_RT_FORMAT,
            value: format.rt,
        }];
        let config = Config::new(&self.dev, profile, 1, &mut attribs)?;
        let count = 8 + 1 + SPARE_SURFACES;
        let pool = SurfacePool::new(&self.dev, format, h.width, h.height, count)?;
        let mut ids = pool.ids();
        let mut ctx = Context::new(&self.dev, &config, h.width, h.height, &mut ids)?;
        self.config = Some(config);
        ctx.deadline = self.cfg.sync_timeout.unwrap_or(ctx.deadline);
        self.ctx = Some(ctx);
        self.pool = Some(pool);
        self.active = Some(key);
        self.events
            .push_back(Event::FormatChanged(OutputFormat::Video {
                width: h.width,
                height: h.height,
                color: self.color,
            }));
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
            if !matches!((h.profile, h.bit_depth), (0, 8) | (2, 10)) || h.subsampling != (1, 1) {
                return Err(Error::unsupported(
                    Layer::Capability,
                    format!(
                        "VP9 profile {} at {} bits is not decoded through VA-API, only 4:2:0 profile 0 and 10 bit profile 2",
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
            result?;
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
        pic.bit_depth = h.bit_depth as u8;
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
        let size = self.active.map_or((0, 0), |(w, h, _)| (w, h));
        match self.make_frame(surface, chunk, size) {
            Ok(frame) => {
                self.events.push_back(Event::Output(frame));
                self.queued_outputs += 1;
            }
            Err(e) => self.fail(e),
        }
    }

    fn make_frame(
        &self,
        surface: &Arc<Surface>,
        chunk: &Chunk,
        size: (u32, u32),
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
            pts_us: chunk.pts_us,
            duration_us: chunk.duration_us,
            color: self.color,
            hdr: None,
            data,
        })
    }

    fn fail(&mut self, error: Error) {
        self.failed = Some(error.clone());
        self.events.push_back(Event::Error(error));
    }
}

impl Instance for Vp9Decoder {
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
        let before = self.queued_outputs;
        if let Err(e) = self.decode_chunk(&input) {
            self.fail(e);
        }
        self.need_more = self.queued_outputs == before;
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
        let id = FlushId(self.next_flush);
        self.next_flush += 1;
        self.events.push_back(Event::Flushed(id));
        Ok(id)
    }

    fn reset(&mut self) -> Result<()> {
        if self.closed {
            return Err(Error::invalid_state("the decoder is closed"));
        }
        self.slots = Default::default();
        self.state = Persistent::default();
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
        self.slots = Default::default();
        self.ctx = None;
        self.pool = None;
    }
}

impl Drop for Vp9Decoder {
    fn drop(&mut self) {
        self.close();
    }
}
