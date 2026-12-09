use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::Arc;

use ash::vk;

use crate::parse::av1::*;
use crate::{
    Chunk, ColorSpace, Error, Event, FlushId, FrameData, Instance, Layer, Matrix, NativeFrame,
    NativeKind, OutputFormat, Primaries, Range, Result, SideData, SubmitError, Transfer,
    VideoDecoderConfig, VideoFrame,
};

use super::context::Context;
use super::engine::{query_limits, Decode, Engine, Limits, Reference};
use super::images::{Pool, Pooled, Profile};

const OUTPUT_CAP: usize = 8;
const SLOTS: u32 = 9;

struct SequenceStd {
    _header: Box<vk::native::StdVideoAV1SequenceHeader>,
    _color: Box<vk::native::StdVideoAV1ColorConfig>,
    _timing: Box<vk::native::StdVideoAV1TimingInfo>,
}

unsafe impl Send for SequenceStd {}

struct Active {
    engine: Engine,
    pool: Arc<Pool>,
    key: (u32, u32),
}

#[derive(Clone, Default)]
struct Held {
    state: RefState,
    slot: Option<usize>,
    output: Option<Arc<Pooled>>,
}

pub(crate) struct Av1Decoder {
    ctx: Arc<Context>,
    cfg: VideoDecoderConfig,
    active: Option<Active>,
    sequence: Option<SequenceHeader>,
    sequence_bytes: Vec<u8>,
    params_dirty: bool,
    sequence_std: Option<SequenceStd>,
    refs: Vec<Held>,
    events: VecDeque<Event<VideoFrame>>,
    queued_outputs: usize,
    next_flush: u64,
    need_key: bool,
    need_more: bool,
    failed: Option<Error>,
    closed: bool,
    color: ColorSpace,
}

pub(crate) fn limits_for(ctx: &Context) -> Result<(Arc<Profile>, Limits)> {
    let profile = Profile::av1();
    let mut decode = vk::VideoDecodeCapabilitiesKHR::default();
    let mut av1 = vk::VideoDecodeAV1CapabilitiesKHR::default();
    let mut caps = vk::VideoCapabilitiesKHR::default()
        .push_next(&mut decode)
        .push_next(&mut av1);
    let limits = query_limits(ctx, &profile, &mut caps)?;
    Ok((profile, limits))
}

fn color_of(base: ColorSpace, seq: &SequenceHeader) -> ColorSpace {
    let mut color = base;
    color.range = if seq.color_range {
        Range::Full
    } else {
        Range::Limited
    };
    if seq.color_description_present {
        color.matrix = match seq.matrix_coefficients {
            1 => Matrix::Bt709,
            5 | 6 => Matrix::Bt601,
            9 => Matrix::Bt2020,
            _ => color.matrix,
        };
        color.primaries = match seq.color_primaries {
            1 => Primaries::Bt709,
            9 => Primaries::Bt2020,
            _ => color.primaries,
        };
        color.transfer = match seq.transfer_characteristics {
            1 => Transfer::Bt709,
            13 => Transfer::Srgb,
            16 => Transfer::Pq,
            18 => Transfer::Hlg,
            _ => color.transfer,
        };
    }
    color
}

impl Av1Decoder {
    pub fn open(ctx: &Arc<Context>, cfg: VideoDecoderConfig) -> Result<Self> {
        let mut decoder = Av1Decoder {
            ctx: ctx.clone(),
            cfg,
            active: None,
            sequence: None,
            sequence_bytes: Vec::new(),
            params_dirty: false,
            sequence_std: None,
            refs: vec![Held::default(); 8],
            events: VecDeque::new(),
            queued_outputs: 0,
            next_flush: 1,
            need_key: true,
            need_more: false,
            failed: None,
            closed: false,
            color: ColorSpace::default(),
        };
        let headers: Vec<Vec<u8>> = decoder
            .cfg
            .side_data
            .iter()
            .filter_map(|s| match s {
                SideData::SequenceHeader(bytes) => Some(bytes.clone()),
                _ => None,
            })
            .collect();
        for bytes in headers {
            decoder.ingest_sequence_obus(&bytes);
        }
        Ok(decoder)
    }

    fn ingest_sequence_obus(&mut self, data: &[u8]) {
        let Some(obus) = split_obus(data) else { return };
        for obu in obus {
            if obu.kind == OBU_SEQUENCE_HEADER {
                self.ingest_sequence(obu.payload);
            }
        }
    }

    fn ingest_sequence(&mut self, payload: &[u8]) {
        if self.sequence_bytes == payload {
            return;
        }
        if let Some(seq) = parse_sequence_header(payload) {
            self.sequence = Some(seq);
            self.sequence_bytes = payload.to_vec();
            self.params_dirty = true;
        }
    }

    fn ensure_engine(&mut self, seq: &SequenceHeader) -> Result<()> {
        let (w, h) = seq.max_size();
        if self.active.as_ref().is_some_and(|a| a.key == (w, h)) {
            return Ok(());
        }
        if seq.profile != 0 || seq.bit_depth != 8 || seq.mono_chrome {
            return Err(Error::unsupported(
                Layer::Capability,
                "only 8 bit 4:2:0 AV1 main profile is decoded",
            ));
        }
        self.active = None;
        for held in self.refs.iter_mut() {
            *held = Held::default();
        }
        let (profile, limits) = limits_for(&self.ctx)?;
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
        let engine = Engine::new(
            &self.ctx,
            &profile,
            limits,
            extent,
            SLOTS.min(limits.max_dpb_slots),
            7.min(limits.max_active_references),
        )?;
        let pool = Pool::new(&self.ctx, &profile, extent);
        self.active = Some(Active {
            engine,
            pool,
            key: (w, h),
        });
        self.params_dirty = true;
        self.color = color_of(self.cfg.color, seq);
        self.events
            .push_back(Event::FormatChanged(OutputFormat::Video {
                width: w,
                height: h,
                color: self.color,
            }));
        Ok(())
    }

    fn upload_parameters(&mut self, seq: &SequenceHeader) -> Result<()> {
        if !self.params_dirty {
            return Ok(());
        }
        let mut color_flags: vk::native::StdVideoAV1ColorConfigFlags =
            unsafe { std::mem::zeroed() };
        color_flags.set_mono_chrome(u32::from(seq.mono_chrome));
        color_flags.set_color_range(u32::from(seq.color_range));
        color_flags.set_separate_uv_delta_q(u32::from(seq.separate_uv_delta_q));
        color_flags.set_color_description_present_flag(u32::from(seq.color_description_present));
        let mut color: Box<vk::native::StdVideoAV1ColorConfig> =
            Box::new(unsafe { std::mem::zeroed() });
        color.flags = color_flags;
        color.BitDepth = seq.bit_depth;
        color.subsampling_x = seq.subsampling_x;
        color.subsampling_y = seq.subsampling_y;
        if seq.color_description_present {
            color.color_primaries = u32::from(seq.color_primaries);
            color.transfer_characteristics = u32::from(seq.transfer_characteristics);
            color.matrix_coefficients = u32::from(seq.matrix_coefficients);
        }
        color.chroma_sample_position = u32::from(seq.chroma_sample_position);

        let mut flags: vk::native::StdVideoAV1SequenceHeaderFlags = unsafe { std::mem::zeroed() };
        flags.set_still_picture(u32::from(seq.still_picture));
        flags.set_reduced_still_picture_header(u32::from(seq.reduced_still_picture_header));
        flags.set_use_128x128_superblock(u32::from(seq.use_128x128_superblock));
        flags.set_enable_filter_intra(u32::from(seq.enable_filter_intra));
        flags.set_enable_intra_edge_filter(u32::from(seq.enable_intra_edge_filter));
        flags.set_enable_interintra_compound(u32::from(seq.enable_interintra_compound));
        flags.set_enable_masked_compound(u32::from(seq.enable_masked_compound));
        flags.set_enable_warped_motion(u32::from(seq.enable_warped_motion));
        flags.set_enable_dual_filter(u32::from(seq.enable_dual_filter));
        flags.set_enable_order_hint(u32::from(seq.enable_order_hint));
        flags.set_enable_jnt_comp(u32::from(seq.enable_jnt_comp));
        flags.set_enable_ref_frame_mvs(u32::from(seq.enable_ref_frame_mvs));
        flags.set_frame_id_numbers_present_flag(u32::from(seq.frame_id_numbers_present));
        flags.set_enable_superres(u32::from(seq.enable_superres));
        flags.set_enable_cdef(u32::from(seq.enable_cdef));
        flags.set_enable_restoration(u32::from(seq.enable_restoration));
        flags.set_film_grain_params_present(u32::from(seq.film_grain_params_present));
        let mut std: vk::native::StdVideoAV1SequenceHeader = unsafe { std::mem::zeroed() };
        std.flags = flags;
        std.seq_profile = u32::from(seq.profile);
        std.frame_width_bits_minus_1 = seq.frame_width_bits_minus_1 as u8;
        std.frame_height_bits_minus_1 = seq.frame_height_bits_minus_1 as u8;
        std.max_frame_width_minus_1 = seq.max_frame_width_minus_1 as u16;
        std.max_frame_height_minus_1 = seq.max_frame_height_minus_1 as u16;
        std.delta_frame_id_length_minus_2 = seq.delta_frame_id_length_minus_2 as u8;
        std.additional_frame_id_length_minus_1 = seq.additional_frame_id_length_minus_1 as u8;
        std.order_hint_bits_minus_1 = seq.order_hint_bits.saturating_sub(1) as u8;
        std.seq_force_integer_mv = seq.seq_force_integer_mv;
        std.seq_force_screen_content_tools = seq.seq_force_screen_content_tools;
        std.pColorConfig = &*color;
        let timing: Box<vk::native::StdVideoAV1TimingInfo> =
            Box::new(unsafe { std::mem::zeroed() });
        std.pTimingInfo = &*timing;
        let header = Box::new(std);
        let create = vk::VideoDecodeAV1SessionParametersCreateInfoKHR {
            p_std_sequence_header: &*header,
            ..Default::default()
        };
        let active = self.active.as_mut().expect("engine exists");
        active
            .engine
            .replace_params(&create as *const _ as *const c_void)?;
        self.sequence_std = Some(SequenceStd {
            _header: header,
            _color: color,
            _timing: timing,
        });
        self.params_dirty = false;
        Ok(())
    }

    fn free_slot(&self) -> Option<usize> {
        let count = self.active.as_ref()?.engine.slot_count();
        (0..count).find(|s| !self.refs.iter().any(|h| h.slot == Some(*s)))
    }

    fn decode_access_unit(&mut self, chunk: &Chunk) -> Result<()> {
        for side in &chunk.side_data {
            if let SideData::SequenceHeader(bytes) = side {
                self.ingest_sequence_obus(bytes);
            }
        }
        let obus =
            split_obus(&chunk.data).ok_or_else(|| Error::invalid_state("malformed AV1 OBUs"))?;
        let mut pending: Option<(FrameHeader, Vec<u8>, usize)> = None;
        for obu in &obus {
            match obu.kind {
                OBU_SEQUENCE_HEADER => self.ingest_sequence(obu.payload),
                OBU_FRAME_HEADER | OBU_REDUNDANT_FRAME_HEADER => {
                    if pending.is_some() {
                        continue;
                    }
                    let seq = self.sequence.clone().ok_or_else(|| {
                        Error::invalid_state("an AV1 frame arrived before a sequence header")
                    })?;
                    let states = self.states();
                    let header = parse_frame_header(
                        obu.payload,
                        &seq,
                        &states,
                        obu.temporal_id,
                        obu.spatial_id,
                    )
                    .map_err(Error::invalid_state)?;
                    if header.show_existing_frame {
                        self.show_existing(&header, chunk)?;
                    } else {
                        pending = Some((header, obu.raw.to_vec(), 0));
                    }
                }
                OBU_FRAME => {
                    let seq = self.sequence.clone().ok_or_else(|| {
                        Error::invalid_state("an AV1 frame arrived before a sequence header")
                    })?;
                    let states = self.states();
                    let header = parse_frame_header(
                        obu.payload,
                        &seq,
                        &states,
                        obu.temporal_id,
                        obu.spatial_id,
                    )
                    .map_err(Error::invalid_state)?;
                    let header_bytes = header.header_bits.div_ceil(8);
                    let (_, _, tiles) =
                        parse_tile_group(&obu.payload[header_bytes..], &header.tile)
                            .map_err(Error::invalid_state)?;
                    let base = obu.payload_offset + header_bytes;
                    let positions: Vec<(usize, usize)> =
                        tiles.iter().map(|(o, s)| (base + o, *s)).collect();
                    self.decode_frame(&seq, &header, obu.raw, &positions, chunk)?;
                }
                OBU_TILE_GROUP => {
                    let Some((header, mut raw, _)) = pending.take() else {
                        continue;
                    };
                    let seq = self.sequence.clone().expect("sequence exists");
                    let (_, end, tiles) = parse_tile_group(obu.payload, &header.tile)
                        .map_err(Error::invalid_state)?;
                    let base = raw.len() + obu.payload_offset;
                    raw.extend_from_slice(obu.raw);
                    let positions: Vec<(usize, usize)> =
                        tiles.iter().map(|(o, s)| (base + o, *s)).collect();
                    let _ = end;
                    self.decode_frame(&seq, &header, &raw, &positions, chunk)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn states(&self) -> [RefState; 8] {
        std::array::from_fn(|i| self.refs[i].state.clone())
    }

    fn show_existing(&mut self, header: &FrameHeader, chunk: &Chunk) -> Result<()> {
        let held = self.refs[header.frame_to_show].clone();
        let output = held.output.clone().ok_or_else(|| {
            Error::invalid_state("show_existing_frame names a reference with no picture")
        })?;
        let size = (held.state.upscaled_width, held.state.frame_height);
        self.push_output(output, chunk, size);
        if header.frame_type == KEY_FRAME {
            for r in self.refs.iter_mut() {
                *r = held.clone();
            }
        }
        Ok(())
    }

    fn push_output(&mut self, output: Arc<Pooled>, chunk: &Chunk, size: (u32, u32)) {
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
            pts_us: chunk.pts_us,
            duration_us: chunk.duration_us,
            color: self.color,
            hdr: None,
            data: FrameData::Native(native),
        }));
        self.queued_outputs += 1;
        self.need_more = false;
    }

    fn decode_frame(
        &mut self,
        seq: &SequenceHeader,
        h: &FrameHeader,
        bitstream: &[u8],
        tiles: &[(usize, usize)],
        chunk: &Chunk,
    ) -> Result<()> {
        if self.need_key_missing(h) {
            return Err(Error::invalid_state(
                "the stream has no decodable start: no key frame before an inter frame",
            ));
        }
        if h.film_grain.apply_grain {
            return Err(Error::unsupported(
                Layer::Capability,
                "AV1 film grain is not applied by this decoder",
            ));
        }
        self.ensure_engine(seq)?;
        let extent = self.active.as_ref().expect("engine exists").key;
        if (h.upscaled_width, h.frame_height) != extent || h.use_superres {
            return Err(Error::unsupported(
                Layer::Capability,
                "AV1 frames that change size or use superres are not decoded",
            ));
        }
        self.upload_parameters(seq)?;

        let slot = Some(self.free_slot().ok_or_else(|| {
            Error::resource_limit("no free reference slot in the decoded picture buffer")
        })?);
        let retained = if h.refresh_frame_flags != 0 {
            slot
        } else {
            None
        };
        let output = self.active.as_ref().expect("engine exists").pool.take()?;

        let mut name_slots = [-1i32; 7];
        let mut used: Vec<(usize, usize)> = Vec::new();
        if !h.is_intra() {
            for i in 0..7 {
                let index = h.ref_frame_idx[i] as usize;
                let held = &self.refs[index];
                let s = held.slot.ok_or_else(|| {
                    Error::invalid_state("an AV1 frame refers to an empty reference")
                })?;
                name_slots[i] = s as i32;
                if !used.iter().any(|(slot, _)| *slot == s) {
                    used.push((s, i));
                }
            }
        }
        let ref_infos: Vec<vk::native::StdVideoDecodeAV1ReferenceInfo> = used
            .iter()
            .map(|(_, name)| {
                let held = &self.refs[h.ref_frame_idx[*name] as usize];
                reference_info(&held.state)
            })
            .collect();
        let ref_dpb: Vec<vk::VideoDecodeAV1DpbSlotInfoKHR<'_>> = ref_infos
            .iter()
            .map(|i| vk::VideoDecodeAV1DpbSlotInfoKHR {
                p_std_reference_info: i,
                ..Default::default()
            })
            .collect();
        let references: Vec<Reference> = used
            .iter()
            .zip(&ref_dpb)
            .map(|((slot, _), info)| Reference {
                slot: *slot,
                next: info as *const _ as *const c_void,
            })
            .collect();

        let setup_state = h.state_after(seq);
        let setup_info = reference_info(&setup_state);
        let setup_dpb = vk::VideoDecodeAV1DpbSlotInfoKHR {
            p_std_reference_info: &setup_info,
            ..Default::default()
        };

        let mut tile_info_flags: vk::native::StdVideoAV1TileInfoFlags =
            unsafe { std::mem::zeroed() };
        tile_info_flags.set_uniform_tile_spacing_flag(u32::from(h.tile.uniform));
        let padded = |values: &[u16]| {
            let mut out = [0u16; 65];
            for (slot, value) in out.iter_mut().zip(values) {
                *slot = *value;
            }
            out
        };
        let mi_col_starts = padded(&h.tile.mi_col_starts);
        let mi_row_starts = padded(&h.tile.mi_row_starts);
        let width_in_sbs = padded(&h.tile.width_in_sbs_minus1);
        let height_in_sbs = padded(&h.tile.height_in_sbs_minus1);
        let mut tile_info: vk::native::StdVideoAV1TileInfo = unsafe { std::mem::zeroed() };
        tile_info.flags = tile_info_flags;
        tile_info.TileCols = h.tile.cols as u8;
        tile_info.TileRows = h.tile.rows as u8;
        tile_info.context_update_tile_id = h.tile.context_update_tile_id;
        tile_info.tile_size_bytes_minus_1 = h.tile.tile_size_bytes_minus_1;
        tile_info.pMiColStarts = mi_col_starts.as_ptr();
        tile_info.pMiRowStarts = mi_row_starts.as_ptr();
        tile_info.pWidthInSbsMinus1 = width_in_sbs.as_ptr();
        tile_info.pHeightInSbsMinus1 = height_in_sbs.as_ptr();
        let mut quant_flags: vk::native::StdVideoAV1QuantizationFlags =
            unsafe { std::mem::zeroed() };
        quant_flags.set_using_qmatrix(u32::from(h.quant.using_qmatrix));
        quant_flags.set_diff_uv_delta(u32::from(h.quant.diff_uv_delta));
        let mut quant: vk::native::StdVideoAV1Quantization = unsafe { std::mem::zeroed() };
        quant.flags = quant_flags;
        quant.base_q_idx = h.quant.base_q_idx;
        quant.DeltaQYDc = h.quant.delta_q_y_dc;
        quant.DeltaQUDc = h.quant.delta_q_u_dc;
        quant.DeltaQUAc = h.quant.delta_q_u_ac;
        quant.DeltaQVDc = h.quant.delta_q_v_dc;
        quant.DeltaQVAc = h.quant.delta_q_v_ac;
        quant.qm_y = h.quant.qm_y;
        quant.qm_u = h.quant.qm_u;
        quant.qm_v = h.quant.qm_v;
        let mut segmentation: vk::native::StdVideoAV1Segmentation = unsafe { std::mem::zeroed() };
        segmentation.FeatureEnabled = h.seg.feature_enabled;
        segmentation.FeatureData = h.seg.feature_data;
        let mut lf_flags: vk::native::StdVideoAV1LoopFilterFlags = unsafe { std::mem::zeroed() };
        lf_flags.set_loop_filter_delta_enabled(u32::from(h.lf.delta_enabled));
        lf_flags.set_loop_filter_delta_update(u32::from(h.lf.delta_update));
        let mut loop_filter: vk::native::StdVideoAV1LoopFilter = unsafe { std::mem::zeroed() };
        loop_filter.flags = lf_flags;
        loop_filter.loop_filter_level = h.lf.level;
        loop_filter.loop_filter_sharpness = h.lf.sharpness;
        loop_filter.update_ref_delta = h.lf.update_ref_delta;
        loop_filter.loop_filter_ref_deltas = h.lf.ref_deltas;
        loop_filter.update_mode_delta = h.lf.update_mode_delta;
        loop_filter.loop_filter_mode_deltas = h.lf.mode_deltas;
        let mut cdef: vk::native::StdVideoAV1CDEF = unsafe { std::mem::zeroed() };
        cdef.cdef_damping_minus_3 = h.cdef.damping_minus_3;
        cdef.cdef_bits = h.cdef.bits;
        cdef.cdef_y_pri_strength = h.cdef.y_pri;
        cdef.cdef_y_sec_strength = h.cdef.y_sec.map(|v| if v == 4 { 3 } else { v });
        cdef.cdef_uv_pri_strength = h.cdef.uv_pri;
        cdef.cdef_uv_sec_strength = h.cdef.uv_sec.map(|v| if v == 4 { 3 } else { v });
        let mut restoration: vk::native::StdVideoAV1LoopRestoration = unsafe { std::mem::zeroed() };
        restoration.FrameRestorationType = [
            u32::from(h.lr.kind[0]),
            u32::from(h.lr.kind[1]),
            u32::from(h.lr.kind[2]),
        ];
        restoration.LoopRestorationSize = if h.uses_lr {
            h.lr.size.map(|s| s.max(32).trailing_zeros() as u16 - 5)
        } else {
            [1, 1, 1]
        };
        let mut global_motion: vk::native::StdVideoAV1GlobalMotion = unsafe { std::mem::zeroed() };
        global_motion.GmType = h.gm_type;
        global_motion.gm_params = h.gm_params;

        let mut f: vk::native::StdVideoDecodeAV1PictureInfoFlags = unsafe { std::mem::zeroed() };
        f.set_error_resilient_mode(u32::from(h.error_resilient_mode));
        f.set_disable_cdf_update(u32::from(h.disable_cdf_update));
        f.set_use_superres(u32::from(h.use_superres));
        f.set_render_and_frame_size_different(u32::from(
            h.render_width != h.upscaled_width || h.render_height != h.frame_height,
        ));
        f.set_allow_screen_content_tools(u32::from(h.allow_screen_content_tools));
        f.set_is_filter_switchable(u32::from(h.is_filter_switchable));
        f.set_force_integer_mv(u32::from(h.force_integer_mv));
        f.set_frame_size_override_flag(u32::from(h.frame_size_override_flag));
        f.set_buffer_removal_time_present_flag(u32::from(h.buffer_removal_time_present));
        f.set_allow_intrabc(u32::from(h.allow_intrabc));
        f.set_allow_high_precision_mv(u32::from(h.allow_high_precision_mv));
        f.set_is_motion_mode_switchable(u32::from(h.is_motion_mode_switchable));
        f.set_use_ref_frame_mvs(u32::from(h.use_ref_frame_mvs));
        f.set_disable_frame_end_update_cdf(u32::from(h.disable_frame_end_update_cdf));
        f.set_allow_warped_motion(u32::from(h.allow_warped_motion));
        f.set_reduced_tx_set(u32::from(h.reduced_tx_set));
        f.set_reference_select(u32::from(h.reference_select));
        f.set_skip_mode_present(u32::from(h.skip_mode_present));
        f.set_delta_q_present(u32::from(h.delta_q_present));
        f.set_delta_lf_present(u32::from(h.delta_lf_present));
        f.set_delta_lf_multi(u32::from(h.delta_lf_multi));
        f.set_segmentation_enabled(u32::from(h.seg.enabled));
        f.set_segmentation_update_map(u32::from(h.seg.update_map));
        f.set_segmentation_temporal_update(u32::from(h.seg.temporal_update));
        f.set_segmentation_update_data(u32::from(h.seg.update_data));
        f.set_UsesLr(u32::from(h.uses_lr));
        f.set_usesChromaLr(u32::from(h.uses_chroma_lr));
        f.set_apply_grain(u32::from(h.film_grain.apply_grain));
        let mut picture_info: vk::native::StdVideoDecodeAV1PictureInfo =
            unsafe { std::mem::zeroed() };
        picture_info.flags = f;
        picture_info.frame_type = u32::from(h.frame_type);
        picture_info.current_frame_id = h.current_frame_id;
        picture_info.OrderHint = h.order_hint;
        picture_info.primary_ref_frame = h.primary_ref_frame;
        picture_info.refresh_frame_flags = h.refresh_frame_flags;
        picture_info.interpolation_filter = u32::from(h.interpolation_filter);
        picture_info.TxMode = u32::from(h.tx_mode);
        picture_info.delta_q_res = h.delta_q_res;
        picture_info.delta_lf_res = h.delta_lf_res;
        picture_info.SkipModeFrame = h.skip_mode_frame;
        picture_info.coded_denom = h.coded_denom;
        picture_info.OrderHints = h.order_hints;
        picture_info.expectedFrameId = h.expected_frame_id;
        picture_info.pTileInfo = &tile_info;
        picture_info.pQuantization = &quant;
        picture_info.pSegmentation = &segmentation;
        picture_info.pLoopFilter = &loop_filter;
        picture_info.pCDEF = &cdef;
        picture_info.pLoopRestoration = &restoration;
        picture_info.pGlobalMotion = &global_motion;
        let first_tile = tiles.first().map(|(o, _)| *o).unwrap_or(0);
        let bitstream = &bitstream[first_tile..];
        let offsets: Vec<u32> = tiles
            .iter()
            .map(|(o, _)| (*o - first_tile) as u32)
            .collect();
        let sizes: Vec<u32> = tiles.iter().map(|(_, s)| *s as u32).collect();
        let mut picture = vk::VideoDecodeAV1PictureInfoKHR::default()
            .std_picture_info(&picture_info)
            .frame_header_offset(0)
            .tile_offsets(&offsets)
            .tile_sizes(&sizes);
        picture.reference_name_slot_indices = name_slots;

        let active = self.active.as_mut().expect("engine exists");
        let request = Decode {
            bitstream,
            output: &output,
            setup: slot.map(|s| Reference {
                slot: s,
                next: &setup_dpb as *const _ as *const c_void,
            }),
            references: &references,
            picture_next: &picture as *const _ as *const c_void,
        };
        active.engine.decode(&request)?;

        if h.show_frame {
            self.push_output(output.clone(), chunk, (h.upscaled_width, h.frame_height));
        }
        for (i, held) in self.refs.iter_mut().enumerate() {
            if h.refresh_frame_flags & (1 << i) != 0 {
                *held = Held {
                    state: setup_state.clone(),
                    slot: retained,
                    output: Some(output.clone()),
                };
            }
        }
        Ok(())
    }

    fn need_key_missing(&self, h: &FrameHeader) -> bool {
        h.frame_type != KEY_FRAME && self.refs.iter().all(|r| r.slot.is_none())
    }

    fn fail(&mut self, error: Error) {
        self.failed = Some(error.clone());
        self.events.push_back(Event::Error(error));
    }
}

fn reference_info(state: &RefState) -> vk::native::StdVideoDecodeAV1ReferenceInfo {
    let mut flags: vk::native::StdVideoDecodeAV1ReferenceInfoFlags = unsafe { std::mem::zeroed() };
    flags.set_disable_frame_end_update_cdf(u32::from(state.disable_frame_end_update_cdf));
    flags.set_segmentation_enabled(u32::from(state.segmentation_enabled));
    let mut info: vk::native::StdVideoDecodeAV1ReferenceInfo = unsafe { std::mem::zeroed() };
    info.flags = flags;
    info.frame_type = state.frame_type;
    info.RefFrameSignBias = state.sign_bias;
    info.OrderHint = state.order_hint;
    info.SavedOrderHints = state.saved_order_hints;
    info
}

impl Instance for Av1Decoder {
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
        self.need_more = true;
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
        let id = FlushId(self.next_flush);
        self.next_flush += 1;
        self.events.push_back(Event::Flushed(id));
        Ok(id)
    }

    fn reset(&mut self) -> Result<()> {
        if self.closed {
            return Err(Error::invalid_state("the decoder is closed"));
        }
        for held in self.refs.iter_mut() {
            *held = Held::default();
        }
        self.events.clear();
        self.queued_outputs = 0;
        self.failed = None;
        self.need_key = true;
        self.need_more = false;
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
        for held in self.refs.iter_mut() {
            *held = Held::default();
        }
        self.active = None;
    }
}

impl Drop for Av1Decoder {
    fn drop(&mut self) {
        self.close();
    }
}
