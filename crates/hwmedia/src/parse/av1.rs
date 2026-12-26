use super::bits::BitReader;
use crate::{ColorSpace, Matrix, Primaries, Range, Transfer};

pub const OBU_SEQUENCE_HEADER: u8 = 1;
pub const OBU_FRAME_HEADER: u8 = 3;
pub const OBU_TILE_GROUP: u8 = 4;
pub const OBU_FRAME: u8 = 6;
pub const OBU_REDUNDANT_FRAME_HEADER: u8 = 7;

pub const KEY_FRAME: u8 = 0;
pub const INTRA_ONLY_FRAME: u8 = 2;
pub const SWITCH_FRAME: u8 = 3;

pub const PRIMARY_REF_NONE: u8 = 7;
const SELECT: u8 = 2;
const WARPEDMODEL_PREC_BITS: u32 = 16;

pub const DEFAULT_REF_DELTAS: [i8; 8] = [1, 0, 0, 0, -1, 0, -1, -1];

#[derive(Debug)]
pub struct Obu<'a> {
    pub kind: u8,
    pub temporal_id: u8,
    pub spatial_id: u8,
    pub payload: &'a [u8],
    pub raw: &'a [u8],
    pub payload_offset: usize,
}

fn leb128(data: &[u8]) -> Option<(u64, usize)> {
    let mut value = 0u64;
    for i in 0..8 {
        let byte = *data.get(i)?;
        value |= u64::from(byte & 0x7f) << (i * 7);
        if byte & 0x80 == 0 {
            return Some((value, i + 1));
        }
    }
    None
}

pub fn split_obus(data: &[u8]) -> Option<Vec<Obu<'_>>> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < data.len() {
        let header = data[at];
        if header & 0x80 != 0 {
            return None;
        }
        let kind = (header >> 3) & 0xf;
        let has_extension = header & 4 != 0;
        let has_size = header & 2 != 0;
        let mut used = 1;
        let (mut temporal_id, mut spatial_id) = (0, 0);
        if has_extension {
            let ext = *data.get(at + 1)?;
            temporal_id = ext >> 5;
            spatial_id = (ext >> 3) & 3;
            used += 1;
        }
        let size = if has_size {
            let (size, len) = leb128(&data[at + used..])?;
            used += len;
            size as usize
        } else {
            data.len() - at - used
        };
        let start = at + used;
        let payload = data.get(start..start + size)?;
        out.push(Obu {
            kind,
            temporal_id,
            spatial_id,
            payload,
            raw: &data[at..start + size],
            payload_offset: used,
        });
        at = start + size;
    }
    Some(out)
}

#[derive(Clone, Debug, Default)]
pub struct SequenceHeader {
    pub profile: u8,
    pub still_picture: bool,
    pub reduced_still_picture_header: bool,
    pub timing_info_present: bool,
    pub num_units_in_display_tick: u32,
    pub time_scale: u32,
    pub equal_picture_interval: bool,
    pub num_ticks_per_picture_minus_1: u32,
    pub decoder_model_info_present: bool,
    pub buffer_delay_length_minus_1: u32,
    pub buffer_removal_time_length_minus_1: u32,
    pub frame_presentation_time_length_minus_1: u32,
    pub initial_display_delay_present: bool,
    pub operating_point_idc: Vec<u32>,
    pub decoder_model_present_for_op: Vec<bool>,
    pub frame_width_bits_minus_1: u32,
    pub frame_height_bits_minus_1: u32,
    pub max_frame_width_minus_1: u32,
    pub max_frame_height_minus_1: u32,
    pub frame_id_numbers_present: bool,
    pub delta_frame_id_length_minus_2: u32,
    pub additional_frame_id_length_minus_1: u32,
    pub use_128x128_superblock: bool,
    pub enable_filter_intra: bool,
    pub enable_intra_edge_filter: bool,
    pub enable_interintra_compound: bool,
    pub enable_masked_compound: bool,
    pub enable_warped_motion: bool,
    pub enable_dual_filter: bool,
    pub enable_order_hint: bool,
    pub enable_jnt_comp: bool,
    pub enable_ref_frame_mvs: bool,
    pub seq_force_screen_content_tools: u8,
    pub seq_force_integer_mv: u8,
    pub order_hint_bits: u32,
    pub enable_superres: bool,
    pub enable_cdef: bool,
    pub enable_restoration: bool,
    pub bit_depth: u8,
    pub mono_chrome: bool,
    pub subsampling_x: u8,
    pub subsampling_y: u8,
    pub color_range: bool,
    pub color_description_present: bool,
    pub color_primaries: u8,
    pub transfer_characteristics: u8,
    pub matrix_coefficients: u8,
    pub chroma_sample_position: u8,
    pub separate_uv_delta_q: bool,
    pub film_grain_params_present: bool,
}

impl SequenceHeader {
    pub fn color_over(&self, base: ColorSpace) -> ColorSpace {
        let mut color = base;
        color.range = if self.color_range {
            Range::Full
        } else {
            Range::Limited
        };
        if self.color_description_present {
            color.matrix = match self.matrix_coefficients {
                1 => Matrix::Bt709,
                5 | 6 => Matrix::Bt601,
                9 => Matrix::Bt2020,
                _ => color.matrix,
            };
            color.primaries = match self.color_primaries {
                1 => Primaries::Bt709,
                9 => Primaries::Bt2020,
                _ => color.primaries,
            };
            color.transfer = match self.transfer_characteristics {
                1 => Transfer::Bt709,
                13 => Transfer::Srgb,
                16 => Transfer::Pq,
                18 => Transfer::Hlg,
                _ => color.transfer,
            };
        }
        color
    }

    pub fn num_planes(&self) -> usize {
        if self.mono_chrome {
            1
        } else {
            3
        }
    }

    pub fn max_size(&self) -> (u32, u32) {
        (
            self.max_frame_width_minus_1 + 1,
            self.max_frame_height_minus_1 + 1,
        )
    }

    pub fn id_len(&self) -> u32 {
        self.additional_frame_id_length_minus_1 + self.delta_frame_id_length_minus_2 + 3
    }

    fn relative_dist(&self, a: u8, b: u8) -> i32 {
        if !self.enable_order_hint {
            return 0;
        }
        let diff = i32::from(a) - i32::from(b);
        let m = 1i32 << (self.order_hint_bits - 1);
        (diff & (m - 1)) - (diff & m)
    }
}

fn uvlc(r: &mut BitReader) -> Option<u32> {
    let mut zeros = 0;
    while r.bit()? == 0 {
        zeros += 1;
        if zeros >= 32 {
            return Some(u32::MAX);
        }
    }
    if zeros >= 32 {
        return Some(u32::MAX);
    }
    Some(r.bits(zeros)? + (1u32 << zeros) - 1)
}

pub fn parse_sequence_header(payload: &[u8]) -> Option<SequenceHeader> {
    let mut r = BitReader::new(payload);
    let mut s = SequenceHeader {
        profile: r.bits(3)? as u8,
        still_picture: r.flag()?,
        reduced_still_picture_header: r.flag()?,
        ..Default::default()
    };
    if s.reduced_still_picture_header {
        s.operating_point_idc = vec![0];
        s.decoder_model_present_for_op = vec![false];
        r.skip(5)?;
    } else {
        s.timing_info_present = r.flag()?;
        if s.timing_info_present {
            s.num_units_in_display_tick = r.bits(32)?;
            s.time_scale = r.bits(32)?;
            s.equal_picture_interval = r.flag()?;
            if s.equal_picture_interval {
                s.num_ticks_per_picture_minus_1 = uvlc(&mut r)?;
            }
            s.decoder_model_info_present = r.flag()?;
            if s.decoder_model_info_present {
                s.buffer_delay_length_minus_1 = r.bits(5)?;
                r.skip(32)?;
                s.buffer_removal_time_length_minus_1 = r.bits(5)?;
                s.frame_presentation_time_length_minus_1 = r.bits(5)?;
            }
        }
        s.initial_display_delay_present = r.flag()?;
        let count = r.bits(5)? + 1;
        for _ in 0..count {
            s.operating_point_idc.push(r.bits(12)?);
            let level = r.bits(5)?;
            if level > 7 {
                r.skip(1)?;
            }
            let mut model_present = false;
            if s.decoder_model_info_present {
                model_present = r.flag()?;
                if model_present {
                    let n = s.buffer_delay_length_minus_1 + 1;
                    r.skip(n as usize * 2 + 1)?;
                }
            }
            s.decoder_model_present_for_op.push(model_present);
            if s.initial_display_delay_present && r.flag()? {
                r.skip(4)?;
            }
        }
    }
    s.frame_width_bits_minus_1 = r.bits(4)?;
    s.frame_height_bits_minus_1 = r.bits(4)?;
    s.max_frame_width_minus_1 = r.bits(s.frame_width_bits_minus_1 + 1)?;
    s.max_frame_height_minus_1 = r.bits(s.frame_height_bits_minus_1 + 1)?;
    if !s.reduced_still_picture_header {
        s.frame_id_numbers_present = r.flag()?;
    }
    if s.frame_id_numbers_present {
        s.delta_frame_id_length_minus_2 = r.bits(4)?;
        s.additional_frame_id_length_minus_1 = r.bits(3)?;
    }
    s.use_128x128_superblock = r.flag()?;
    s.enable_filter_intra = r.flag()?;
    s.enable_intra_edge_filter = r.flag()?;
    s.seq_force_screen_content_tools = SELECT;
    s.seq_force_integer_mv = SELECT;
    if !s.reduced_still_picture_header {
        s.enable_interintra_compound = r.flag()?;
        s.enable_masked_compound = r.flag()?;
        s.enable_warped_motion = r.flag()?;
        s.enable_dual_filter = r.flag()?;
        s.enable_order_hint = r.flag()?;
        if s.enable_order_hint {
            s.enable_jnt_comp = r.flag()?;
            s.enable_ref_frame_mvs = r.flag()?;
        }
        if !r.flag()? {
            s.seq_force_screen_content_tools = r.bits(1)? as u8;
        }
        if s.seq_force_screen_content_tools > 0 && !r.flag()? {
            s.seq_force_integer_mv = r.bits(1)? as u8;
        }
        if s.enable_order_hint {
            s.order_hint_bits = r.bits(3)? + 1;
        }
    }
    s.enable_superres = r.flag()?;
    s.enable_cdef = r.flag()?;
    s.enable_restoration = r.flag()?;

    let high_bitdepth = r.flag()?;
    s.bit_depth = if s.profile == 2 && high_bitdepth {
        if r.flag()? {
            12
        } else {
            10
        }
    } else if high_bitdepth {
        10
    } else {
        8
    };
    if s.profile != 1 {
        s.mono_chrome = r.flag()?;
    }
    s.color_description_present = r.flag()?;
    if s.color_description_present {
        s.color_primaries = r.bits(8)? as u8;
        s.transfer_characteristics = r.bits(8)? as u8;
        s.matrix_coefficients = r.bits(8)? as u8;
    } else {
        s.color_primaries = 2;
        s.transfer_characteristics = 2;
        s.matrix_coefficients = 2;
    }
    if s.mono_chrome {
        s.color_range = r.flag()?;
        s.subsampling_x = 1;
        s.subsampling_y = 1;
    } else if s.color_primaries == 1
        && s.transfer_characteristics == 13
        && s.matrix_coefficients == 0
    {
        s.color_range = true;
    } else {
        s.color_range = r.flag()?;
        match s.profile {
            0 => {
                s.subsampling_x = 1;
                s.subsampling_y = 1;
            }
            1 => {}
            _ => {
                if s.bit_depth == 12 {
                    s.subsampling_x = r.bits(1)? as u8;
                    if s.subsampling_x == 1 {
                        s.subsampling_y = r.bits(1)? as u8;
                    }
                } else {
                    s.subsampling_x = 1;
                }
            }
        }
        if s.subsampling_x == 1 && s.subsampling_y == 1 {
            s.chroma_sample_position = r.bits(2)? as u8;
        }
    }
    if !s.mono_chrome {
        s.separate_uv_delta_q = r.flag()?;
    }
    s.film_grain_params_present = r.flag()?;
    Some(s)
}

#[derive(Clone, Debug, Default)]
#[cfg_attr(not(feature = "wgpu"), allow(dead_code))]
pub struct RefState {
    pub valid: bool,
    pub upscaled_width: u32,
    pub frame_height: u32,
    pub render_width: u32,
    pub render_height: u32,
    pub frame_type: u8,
    pub order_hint: u8,
    pub saved_order_hints: [u8; 8],
    pub gm_params: [[i32; 6]; 8],
    pub lf_ref_deltas: [i8; 8],
    pub lf_mode_deltas: [i8; 2],
    pub seg_enabled: [u8; 8],
    pub seg_data: [[i16; 8]; 8],
    pub film_grain: FilmGrain,
    pub disable_frame_end_update_cdf: bool,
    pub segmentation_enabled: bool,
    pub sign_bias: u8,
}

#[derive(Clone, Debug, Default)]
pub struct TileInfo {
    pub uniform: bool,
    pub cols: usize,
    pub rows: usize,
    pub cols_log2: u32,
    pub rows_log2: u32,
    pub mi_col_starts: Vec<u16>,
    pub mi_row_starts: Vec<u16>,
    pub width_in_sbs_minus1: Vec<u16>,
    pub height_in_sbs_minus1: Vec<u16>,
    pub context_update_tile_id: u16,
    pub tile_size_bytes_minus_1: u8,
}

#[derive(Clone, Debug, Default)]
pub struct Quantization {
    pub base_q_idx: u8,
    pub delta_q_y_dc: i8,
    pub delta_q_u_dc: i8,
    pub delta_q_u_ac: i8,
    pub delta_q_v_dc: i8,
    pub delta_q_v_ac: i8,
    pub using_qmatrix: bool,
    pub diff_uv_delta: bool,
    pub qm_y: u8,
    pub qm_u: u8,
    pub qm_v: u8,
}

#[derive(Clone, Debug, Default)]
pub struct Segmentation {
    pub enabled: bool,
    pub update_map: bool,
    pub temporal_update: bool,
    pub update_data: bool,
    pub feature_enabled: [u8; 8],
    pub feature_data: [[i16; 8]; 8],
}

#[derive(Clone, Debug, Default)]
pub struct LoopFilter {
    pub level: [u8; 4],
    pub sharpness: u8,
    pub delta_enabled: bool,
    pub delta_update: bool,
    pub update_ref_delta: u8,
    pub ref_deltas: [i8; 8],
    pub update_mode_delta: u8,
    pub mode_deltas: [i8; 2],
}

#[derive(Clone, Debug, Default)]
pub struct Cdef {
    pub damping_minus_3: u8,
    pub bits: u8,
    pub y_pri: [u8; 8],
    pub y_sec: [u8; 8],
    pub uv_pri: [u8; 8],
    pub uv_sec: [u8; 8],
}

#[derive(Clone, Debug, Default)]
pub struct LoopRestoration {
    pub kind: [u8; 3],
    pub size: [u16; 3],
}

#[derive(Clone, Debug, Default)]
pub struct FilmGrain {
    pub apply_grain: bool,
    pub grain_seed: u16,
}

#[derive(Clone, Debug, Default)]
pub struct FrameHeader {
    pub show_existing_frame: bool,
    pub frame_to_show: usize,
    pub frame_type: u8,
    pub show_frame: bool,
    pub showable_frame: bool,
    pub error_resilient_mode: bool,
    pub disable_cdf_update: bool,
    pub allow_screen_content_tools: bool,
    pub force_integer_mv: bool,
    pub current_frame_id: u32,
    pub frame_size_override_flag: bool,
    pub order_hint: u8,
    pub primary_ref_frame: u8,
    pub refresh_frame_flags: u8,
    pub frame_width: u32,
    pub frame_height: u32,
    pub upscaled_width: u32,
    pub render_width: u32,
    pub render_height: u32,
    pub use_superres: bool,
    pub coded_denom: u8,
    pub allow_intrabc: bool,
    pub ref_frame_idx: [u8; 7],
    pub allow_high_precision_mv: bool,
    pub is_filter_switchable: bool,
    pub interpolation_filter: u8,
    pub is_motion_mode_switchable: bool,
    pub use_ref_frame_mvs: bool,
    pub order_hints: [u8; 8],
    pub disable_frame_end_update_cdf: bool,
    pub tile: TileInfo,
    pub quant: Quantization,
    pub seg: Segmentation,
    pub delta_q_present: bool,
    pub delta_q_res: u8,
    pub delta_lf_present: bool,
    pub delta_lf_res: u8,
    pub delta_lf_multi: bool,
    pub coded_lossless: bool,
    pub all_lossless: bool,
    pub lf: LoopFilter,
    pub cdef: Cdef,
    pub lr: LoopRestoration,
    pub uses_lr: bool,
    pub uses_chroma_lr: bool,
    pub tx_mode: u8,
    pub reference_select: bool,
    pub skip_mode_present: bool,
    pub skip_mode_frame: [u8; 2],
    pub allow_warped_motion: bool,
    pub reduced_tx_set: bool,
    pub gm_type: [u8; 8],
    pub gm_params: [[i32; 6]; 8],
    pub film_grain: FilmGrain,
    pub expected_frame_id: [u32; 8],
    pub buffer_removal_time_present: bool,
    pub header_bits: usize,
}

impl FrameHeader {
    pub fn is_intra(&self) -> bool {
        self.frame_type == KEY_FRAME || self.frame_type == INTRA_ONLY_FRAME
    }

    pub fn sign_bias(&self, seq: &SequenceHeader, reference: usize) -> bool {
        seq.enable_order_hint && seq.relative_dist(self.order_hints[reference], self.order_hint) > 0
    }

    pub fn state_after(&self, seq: &SequenceHeader) -> RefState {
        let mut sign_bias = 0u8;
        for name in 1..8 {
            if self.sign_bias(seq, name) {
                sign_bias |= 1 << name;
            }
        }
        RefState {
            sign_bias,
            valid: true,
            upscaled_width: self.upscaled_width,
            frame_height: self.frame_height,
            render_width: self.render_width,
            render_height: self.render_height,
            frame_type: self.frame_type,
            order_hint: self.order_hint,
            saved_order_hints: self.order_hints,
            gm_params: self.gm_params,
            lf_ref_deltas: self.lf.ref_deltas,
            lf_mode_deltas: self.lf.mode_deltas,
            seg_enabled: self.seg.feature_enabled,
            seg_data: self.seg.feature_data,
            film_grain: self.film_grain.clone(),
            disable_frame_end_update_cdf: self.disable_frame_end_update_cdf,
            segmentation_enabled: self.seg.enabled,
        }
    }
}

fn tile_log2(block: u32, target: u32) -> u32 {
    let mut k = 0;
    while (block << k) < target {
        k += 1;
    }
    k
}

fn ns(r: &mut BitReader, n: u32) -> Option<u32> {
    if n <= 1 {
        return Some(0);
    }
    let w = 32 - n.leading_zeros();
    let m = (1u32 << w) - n;
    let v = r.bits(w - 1)?;
    if v < m {
        return Some(v);
    }
    let extra = r.bits(1)?;
    Some((v << 1) - m + extra)
}

fn su(r: &mut BitReader, n: u32) -> Option<i32> {
    let value = r.bits(n)? as i32;
    let sign = 1i32 << (n - 1);
    Some(if value & sign != 0 {
        value - 2 * sign
    } else {
        value
    })
}

fn default_gm() -> [[i32; 6]; 8] {
    let mut out = [[0; 6]; 8];
    for p in out.iter_mut() {
        p[2] = 1 << WARPEDMODEL_PREC_BITS;
        p[5] = 1 << WARPEDMODEL_PREC_BITS;
    }
    out
}

fn inverse_recenter(r: i32, v: i32) -> i32 {
    if v > 2 * r {
        v
    } else if v & 1 == 1 {
        r - ((v + 1) >> 1)
    } else {
        r + (v >> 1)
    }
}

fn decode_subexp(r: &mut BitReader, num_syms: i32) -> Option<i32> {
    let mut i = 0;
    let mut mk = 0;
    let k = 3;
    loop {
        let b2 = if i > 0 { k + i - 1 } else { k };
        let a = 1 << b2;
        if num_syms <= mk + 3 * a {
            return Some(ns(r, (num_syms - mk) as u32)? as i32 + mk);
        }
        if r.flag()? {
            i += 1;
            mk += a;
        } else {
            return Some(r.bits(b2 as u32)? as i32 + mk);
        }
    }
}

fn decode_unsigned_subexp_with_ref(r: &mut BitReader, mx: i32, reference: i32) -> Option<i32> {
    let v = decode_subexp(r, mx)?;
    Some(if (reference << 1) <= mx {
        inverse_recenter(reference, v)
    } else {
        mx - 1 - inverse_recenter(mx - 1 - reference, v)
    })
}

fn decode_signed_subexp_with_ref(
    r: &mut BitReader,
    low: i32,
    high: i32,
    reference: i32,
) -> Option<i32> {
    let x = decode_unsigned_subexp_with_ref(r, high - low, reference - low)?;
    Some(x + low)
}

fn read_global_param(
    r: &mut BitReader,
    kind: u8,
    idx: usize,
    allow_high_precision_mv: bool,
    previous: &[i32; 6],
) -> Option<i32> {
    let mut abs_bits = 12;
    let mut prec_bits = 15;
    if idx < 2 {
        if kind == 1 {
            let adjust = i32::from(!allow_high_precision_mv);
            abs_bits = 9 - adjust;
            prec_bits = 3 - adjust;
        } else {
            abs_bits = 12;
            prec_bits = 6;
        }
    }
    let prec_diff = WARPEDMODEL_PREC_BITS as i32 - prec_bits;
    let round = if idx % 3 == 2 {
        1 << WARPEDMODEL_PREC_BITS
    } else {
        0
    };
    let sub = if idx % 3 == 2 { 1 << prec_bits } else { 0 };
    let mx = 1 << abs_bits;
    let reference = (previous[idx] >> prec_diff) - sub;
    Some((decode_signed_subexp_with_ref(r, -mx, mx + 1, reference)? << prec_diff) + round)
}

const FEATURE_BITS: [u32; 8] = [8, 6, 6, 6, 6, 3, 0, 0];
const FEATURE_SIGNED: [bool; 8] = [true, true, true, true, true, false, false, false];
const FEATURE_MAX: [i32; 8] = [255, 63, 63, 63, 63, 7, 0, 0];

pub fn parse_frame_header(
    data: &[u8],
    seq: &SequenceHeader,
    refs: &[RefState; 8],
    temporal_id: u8,
    spatial_id: u8,
) -> Result<FrameHeader, String> {
    let bad = || "truncated AV1 frame header".to_string();
    let mut r = BitReader::new(data);
    let mut h = FrameHeader::default();
    let id_len = seq.id_len();
    let all_frames = 0xffu8;

    if seq.reduced_still_picture_header {
        h.frame_type = KEY_FRAME;
        h.show_frame = true;
    } else {
        h.show_existing_frame = r.flag().ok_or_else(bad)?;
        if h.show_existing_frame {
            h.frame_to_show = r.bits(3).ok_or_else(bad)? as usize;
            if seq.decoder_model_info_present && !seq.equal_picture_interval {
                r.skip(seq.frame_presentation_time_length_minus_1 as usize + 1)
                    .ok_or_else(bad)?;
            }
            if seq.frame_id_numbers_present {
                r.skip(id_len as usize).ok_or_else(bad)?;
            }
            let shown = &refs[h.frame_to_show];
            if !shown.valid {
                return Err("show_existing_frame names an empty reference".into());
            }
            h.frame_type = shown.frame_type;
            h.refresh_frame_flags = if h.frame_type == KEY_FRAME {
                all_frames
            } else {
                0
            };
            h.film_grain = shown.film_grain.clone();
            h.header_bits = r.position();
            return Ok(h);
        }
        h.frame_type = r.bits(2).ok_or_else(bad)? as u8;
        h.show_frame = r.flag().ok_or_else(bad)?;
        if h.show_frame && seq.decoder_model_info_present && !seq.equal_picture_interval {
            r.skip(seq.frame_presentation_time_length_minus_1 as usize + 1)
                .ok_or_else(bad)?;
        }
        h.showable_frame = if h.show_frame {
            h.frame_type != KEY_FRAME
        } else {
            r.flag().ok_or_else(bad)?
        };
        h.error_resilient_mode =
            if h.frame_type == SWITCH_FRAME || (h.frame_type == KEY_FRAME && h.show_frame) {
                true
            } else {
                r.flag().ok_or_else(bad)?
            };
    }
    let intra = h.is_intra();
    let mut reference_state: [RefState; 8] = refs.clone();
    if h.frame_type == KEY_FRAME && h.show_frame {
        for state in reference_state.iter_mut() {
            state.valid = false;
            state.order_hint = 0;
        }
    }
    h.disable_cdf_update = r.flag().ok_or_else(bad)?;
    h.allow_screen_content_tools = if seq.seq_force_screen_content_tools == SELECT {
        r.flag().ok_or_else(bad)?
    } else {
        seq.seq_force_screen_content_tools == 1
    };
    if h.allow_screen_content_tools {
        h.force_integer_mv = if seq.seq_force_integer_mv == SELECT {
            r.flag().ok_or_else(bad)?
        } else {
            seq.seq_force_integer_mv == 1
        };
    }
    if intra {
        h.force_integer_mv = true;
    }
    if seq.frame_id_numbers_present {
        h.current_frame_id = r.bits(id_len).ok_or_else(bad)?;
    }
    h.frame_size_override_flag = if h.frame_type == SWITCH_FRAME {
        true
    } else if seq.reduced_still_picture_header {
        false
    } else {
        r.flag().ok_or_else(bad)?
    };
    h.order_hint = r.bits(seq.order_hint_bits).ok_or_else(bad)? as u8;
    h.primary_ref_frame = if intra || h.error_resilient_mode {
        PRIMARY_REF_NONE
    } else {
        r.bits(3).ok_or_else(bad)? as u8
    };
    if seq.decoder_model_info_present {
        h.buffer_removal_time_present = r.flag().ok_or_else(bad)?;
        if h.buffer_removal_time_present {
            for op in 0..seq.operating_point_idc.len() {
                if seq.decoder_model_present_for_op[op] {
                    let idc = seq.operating_point_idc[op];
                    let in_temporal = (idc >> temporal_id) & 1 == 1;
                    let in_spatial = (idc >> (spatial_id + 8)) & 1 == 1;
                    if idc == 0 || (in_temporal && in_spatial) {
                        r.skip(seq.buffer_removal_time_length_minus_1 as usize + 1)
                            .ok_or_else(bad)?;
                    }
                }
            }
        }
    }
    h.refresh_frame_flags =
        if h.frame_type == SWITCH_FRAME || (h.frame_type == KEY_FRAME && h.show_frame) {
            all_frames
        } else {
            r.bits(8).ok_or_else(bad)? as u8
        };
    if (!intra || h.refresh_frame_flags != all_frames)
        && h.error_resilient_mode
        && seq.enable_order_hint
    {
        for state in reference_state.iter_mut() {
            let hint = r.bits(seq.order_hint_bits).ok_or_else(bad)? as u8;
            if hint != state.order_hint || !state.valid {
                state.valid = false;
                state.order_hint = hint;
            }
        }
    }

    let (max_w, max_h) = seq.max_size();
    let frame_size = |h: &mut FrameHeader, r: &mut BitReader| -> Option<()> {
        if h.frame_size_override_flag {
            h.frame_width = r.bits(seq.frame_width_bits_minus_1 + 1)? + 1;
            h.frame_height = r.bits(seq.frame_height_bits_minus_1 + 1)? + 1;
        } else {
            h.frame_width = max_w;
            h.frame_height = max_h;
        }
        h.use_superres = seq.enable_superres && r.flag()?;
        let denom = if h.use_superres {
            h.coded_denom = r.bits(3)? as u8;
            u32::from(h.coded_denom) + 9
        } else {
            8
        };
        h.upscaled_width = h.frame_width;
        h.frame_width = (h.upscaled_width * 8 + denom / 2) / denom;
        Some(())
    };
    let render_size = |h: &mut FrameHeader, r: &mut BitReader| -> Option<()> {
        if r.flag()? {
            h.render_width = r.bits(16)? + 1;
            h.render_height = r.bits(16)? + 1;
        } else {
            h.render_width = h.upscaled_width;
            h.render_height = h.frame_height;
        }
        Some(())
    };

    if h.frame_type == KEY_FRAME || h.frame_type == INTRA_ONLY_FRAME {
        frame_size(&mut h, &mut r).ok_or_else(bad)?;
        render_size(&mut h, &mut r).ok_or_else(bad)?;
        if h.allow_screen_content_tools && h.upscaled_width == h.frame_width {
            h.allow_intrabc = r.flag().ok_or_else(bad)?;
        }
    } else {
        let mut short_signaling = false;
        if seq.enable_order_hint {
            short_signaling = r.flag().ok_or_else(bad)?;
        }
        if short_signaling {
            return Err("AV1 frame_refs_short_signaling is not supported".into());
        }
        for i in 0..7 {
            h.ref_frame_idx[i] = r.bits(3).ok_or_else(bad)? as u8;
            if seq.frame_id_numbers_present {
                let delta = r
                    .bits(seq.delta_frame_id_length_minus_2 + 2)
                    .ok_or_else(bad)?
                    + 1;
                let modulus = 1u32 << id_len;
                h.expected_frame_id[i] = (h.current_frame_id + modulus - delta) % modulus;
            }
        }
        if h.frame_size_override_flag && !h.error_resilient_mode {
            let mut found = false;
            for i in 0..7 {
                if r.flag().ok_or_else(bad)? {
                    let state = &reference_state[h.ref_frame_idx[i] as usize];
                    h.upscaled_width = state.upscaled_width;
                    h.frame_width = h.upscaled_width;
                    h.frame_height = state.frame_height;
                    h.render_width = state.render_width;
                    h.render_height = state.render_height;
                    found = true;
                    break;
                }
            }
            if found {
                h.use_superres = seq.enable_superres && r.flag().ok_or_else(bad)?;
                let denom = if h.use_superres {
                    h.coded_denom = r.bits(3).ok_or_else(bad)? as u8;
                    u32::from(h.coded_denom) + 9
                } else {
                    8
                };
                h.upscaled_width = h.frame_width;
                h.frame_width = (h.upscaled_width * 8 + denom / 2) / denom;
            } else {
                frame_size(&mut h, &mut r).ok_or_else(bad)?;
                render_size(&mut h, &mut r).ok_or_else(bad)?;
            }
        } else {
            frame_size(&mut h, &mut r).ok_or_else(bad)?;
            render_size(&mut h, &mut r).ok_or_else(bad)?;
        }
        h.allow_high_precision_mv = if h.force_integer_mv {
            false
        } else {
            r.flag().ok_or_else(bad)?
        };
        h.is_filter_switchable = r.flag().ok_or_else(bad)?;
        h.interpolation_filter = if h.is_filter_switchable {
            4
        } else {
            r.bits(2).ok_or_else(bad)? as u8
        };
        h.is_motion_mode_switchable = r.flag().ok_or_else(bad)?;
        h.use_ref_frame_mvs = if h.error_resilient_mode || !seq.enable_ref_frame_mvs {
            false
        } else {
            r.flag().ok_or_else(bad)?
        };
        for i in 0..7 {
            h.order_hints[i + 1] = reference_state[h.ref_frame_idx[i] as usize].order_hint;
        }
    }
    h.disable_frame_end_update_cdf = if seq.reduced_still_picture_header || h.disable_cdf_update {
        true
    } else {
        r.flag().ok_or_else(bad)?
    };

    let previous = if h.primary_ref_frame == PRIMARY_REF_NONE {
        None
    } else {
        Some(&reference_state[h.ref_frame_idx[h.primary_ref_frame as usize] as usize])
    };
    let mut previous_gm = default_gm();
    h.lf.ref_deltas = DEFAULT_REF_DELTAS;
    if let Some(p) = previous {
        previous_gm = p.gm_params;
        h.lf.ref_deltas = p.lf_ref_deltas;
        h.lf.mode_deltas = p.lf_mode_deltas;
        h.seg.feature_enabled = p.seg_enabled;
        h.seg.feature_data = p.seg_data;
    }

    let sb_shift = if seq.use_128x128_superblock { 5 } else { 4 };
    let mi_cols = 2 * ((h.frame_width + 7) >> 3);
    let mi_rows = 2 * ((h.frame_height + 7) >> 3);
    let sb_cols = if seq.use_128x128_superblock {
        (mi_cols + 31) >> 5
    } else {
        (mi_cols + 15) >> 4
    };
    let sb_rows = if seq.use_128x128_superblock {
        (mi_rows + 31) >> 5
    } else {
        (mi_rows + 15) >> 4
    };
    let sb_size = sb_shift + 2;
    let max_tile_width_sb = 4096 >> sb_size;
    let mut max_tile_area_sb = (4096 * 2304) >> (2 * sb_size);
    let min_log2_tile_cols = tile_log2(max_tile_width_sb, sb_cols);
    let max_log2_tile_cols = tile_log2(1, sb_cols.min(64));
    let max_log2_tile_rows = tile_log2(1, sb_rows.min(64));
    let min_log2_tiles = min_log2_tile_cols.max(tile_log2(max_tile_area_sb, sb_rows * sb_cols));
    let mut t = TileInfo {
        uniform: r.flag().ok_or_else(bad)?,
        ..Default::default()
    };
    if t.uniform {
        t.cols_log2 = min_log2_tile_cols;
        while t.cols_log2 < max_log2_tile_cols {
            if r.flag().ok_or_else(bad)? {
                t.cols_log2 += 1;
            } else {
                break;
            }
        }
        let tile_width_sb = (sb_cols + (1 << t.cols_log2) - 1) >> t.cols_log2;
        let mut start = 0;
        while start < sb_cols {
            t.mi_col_starts.push((start << sb_shift) as u16);
            t.width_in_sbs_minus1
                .push((tile_width_sb.min(sb_cols - start) - 1) as u16);
            start += tile_width_sb;
        }
        t.cols = t.mi_col_starts.len();
        t.mi_col_starts.push(mi_cols as u16);
        let min_log2_tile_rows = min_log2_tiles.saturating_sub(t.cols_log2);
        t.rows_log2 = min_log2_tile_rows;
        while t.rows_log2 < max_log2_tile_rows {
            if r.flag().ok_or_else(bad)? {
                t.rows_log2 += 1;
            } else {
                break;
            }
        }
        let tile_height_sb = (sb_rows + (1 << t.rows_log2) - 1) >> t.rows_log2;
        let mut start = 0;
        while start < sb_rows {
            t.mi_row_starts.push((start << sb_shift) as u16);
            t.height_in_sbs_minus1
                .push((tile_height_sb.min(sb_rows - start) - 1) as u16);
            start += tile_height_sb;
        }
        t.rows = t.mi_row_starts.len();
        t.mi_row_starts.push(mi_rows as u16);
    } else {
        let mut widest = 0;
        let mut start = 0;
        while start < sb_cols {
            t.mi_col_starts.push((start << sb_shift) as u16);
            let max_width = (sb_cols - start).min(max_tile_width_sb);
            let size = ns(&mut r, max_width).ok_or_else(bad)? + 1;
            t.width_in_sbs_minus1.push((size - 1) as u16);
            widest = widest.max(size);
            start += size;
        }
        t.cols = t.mi_col_starts.len();
        t.mi_col_starts.push(mi_cols as u16);
        t.cols_log2 = tile_log2(1, t.cols as u32);
        if min_log2_tiles > 0 {
            max_tile_area_sb = (sb_rows * sb_cols) >> (min_log2_tiles + 1);
        } else {
            max_tile_area_sb = sb_rows * sb_cols;
        }
        let max_tile_height_sb = (max_tile_area_sb / widest.max(1)).max(1);
        let mut start = 0;
        while start < sb_rows {
            t.mi_row_starts.push((start << sb_shift) as u16);
            let max_height = (sb_rows - start).min(max_tile_height_sb);
            let size = ns(&mut r, max_height).ok_or_else(bad)? + 1;
            t.height_in_sbs_minus1.push((size - 1) as u16);
            start += size;
        }
        t.rows = t.mi_row_starts.len();
        t.mi_row_starts.push(mi_rows as u16);
        t.rows_log2 = tile_log2(1, t.rows as u32);
    }
    if t.cols_log2 > 0 || t.rows_log2 > 0 {
        t.context_update_tile_id = r.bits(t.rows_log2 + t.cols_log2).ok_or_else(bad)? as u16;
        t.tile_size_bytes_minus_1 = r.bits(2).ok_or_else(bad)? as u8;
    }
    h.tile = t;

    let read_delta_q = |r: &mut BitReader| -> Option<i8> {
        if r.flag()? {
            Some(su(r, 7)? as i8)
        } else {
            Some(0)
        }
    };
    let planes = seq.num_planes();
    h.quant.base_q_idx = r.bits(8).ok_or_else(bad)? as u8;
    h.quant.delta_q_y_dc = read_delta_q(&mut r).ok_or_else(bad)?;
    if planes > 1 {
        h.quant.diff_uv_delta = if seq.separate_uv_delta_q {
            r.flag().ok_or_else(bad)?
        } else {
            false
        };
        h.quant.delta_q_u_dc = read_delta_q(&mut r).ok_or_else(bad)?;
        h.quant.delta_q_u_ac = read_delta_q(&mut r).ok_or_else(bad)?;
        if h.quant.diff_uv_delta {
            h.quant.delta_q_v_dc = read_delta_q(&mut r).ok_or_else(bad)?;
            h.quant.delta_q_v_ac = read_delta_q(&mut r).ok_or_else(bad)?;
        } else {
            h.quant.delta_q_v_dc = h.quant.delta_q_u_dc;
            h.quant.delta_q_v_ac = h.quant.delta_q_u_ac;
        }
    }
    h.quant.using_qmatrix = r.flag().ok_or_else(bad)?;
    if h.quant.using_qmatrix {
        h.quant.qm_y = r.bits(4).ok_or_else(bad)? as u8;
        h.quant.qm_u = r.bits(4).ok_or_else(bad)? as u8;
        h.quant.qm_v = if seq.separate_uv_delta_q {
            r.bits(4).ok_or_else(bad)? as u8
        } else {
            h.quant.qm_u
        };
    }

    h.seg.enabled = r.flag().ok_or_else(bad)?;
    if h.seg.enabled {
        if h.primary_ref_frame == PRIMARY_REF_NONE {
            h.seg.update_map = true;
            h.seg.temporal_update = false;
            h.seg.update_data = true;
        } else {
            h.seg.update_map = r.flag().ok_or_else(bad)?;
            if h.seg.update_map {
                h.seg.temporal_update = r.flag().ok_or_else(bad)?;
            }
            h.seg.update_data = r.flag().ok_or_else(bad)?;
        }
        if h.seg.update_data {
            for i in 0..8 {
                for j in 0..8 {
                    let enabled = r.flag().ok_or_else(bad)?;
                    h.seg.feature_enabled[i] =
                        (h.seg.feature_enabled[i] & !(1 << j)) | (u8::from(enabled) << j);
                    let mut clipped = 0i32;
                    if enabled {
                        let bits = FEATURE_BITS[j];
                        let limit = FEATURE_MAX[j];
                        if FEATURE_SIGNED[j] {
                            let v = su(&mut r, 1 + bits).ok_or_else(bad)?;
                            clipped = v.clamp(-limit, limit);
                        } else {
                            let v = r.bits(bits).ok_or_else(bad)? as i32;
                            clipped = v.clamp(0, limit);
                        }
                    }
                    h.seg.feature_data[i][j] = clipped as i16;
                }
            }
        }
    } else {
        h.seg.feature_enabled = [0; 8];
        h.seg.feature_data = [[0; 8]; 8];
    }

    if h.quant.base_q_idx > 0 {
        h.delta_q_present = r.flag().ok_or_else(bad)?;
        if h.delta_q_present {
            h.delta_q_res = r.bits(2).ok_or_else(bad)? as u8;
        }
    }
    if h.delta_q_present && !h.allow_intrabc {
        h.delta_lf_present = r.flag().ok_or_else(bad)?;
        if h.delta_lf_present {
            h.delta_lf_res = r.bits(2).ok_or_else(bad)? as u8;
            h.delta_lf_multi = r.flag().ok_or_else(bad)?;
        }
    }

    h.coded_lossless = true;
    for segment in 0..8 {
        let mut q = i32::from(h.quant.base_q_idx);
        if h.seg.enabled && h.seg.feature_enabled[segment] & 1 == 1 {
            q = (q + i32::from(h.seg.feature_data[segment][0])).clamp(0, 255);
        }
        let lossless = q == 0
            && h.quant.delta_q_y_dc == 0
            && h.quant.delta_q_u_ac == 0
            && h.quant.delta_q_u_dc == 0
            && h.quant.delta_q_v_ac == 0
            && h.quant.delta_q_v_dc == 0;
        if !lossless {
            h.coded_lossless = false;
        }
    }
    h.all_lossless = h.coded_lossless && h.frame_width == h.upscaled_width;

    if h.coded_lossless || h.allow_intrabc {
        h.lf.ref_deltas = DEFAULT_REF_DELTAS;
        h.lf.mode_deltas = [0; 2];
    } else {
        h.lf.level[0] = r.bits(6).ok_or_else(bad)? as u8;
        h.lf.level[1] = r.bits(6).ok_or_else(bad)? as u8;
        if planes > 1 && (h.lf.level[0] != 0 || h.lf.level[1] != 0) {
            h.lf.level[2] = r.bits(6).ok_or_else(bad)? as u8;
            h.lf.level[3] = r.bits(6).ok_or_else(bad)? as u8;
        }
        h.lf.sharpness = r.bits(3).ok_or_else(bad)? as u8;
        h.lf.delta_enabled = r.flag().ok_or_else(bad)?;
        if h.lf.delta_enabled {
            h.lf.delta_update = r.flag().ok_or_else(bad)?;
            if h.lf.delta_update {
                for i in 0..8 {
                    if r.flag().ok_or_else(bad)? {
                        h.lf.update_ref_delta |= 1 << i;
                        h.lf.ref_deltas[i] = su(&mut r, 7).ok_or_else(bad)? as i8;
                    }
                }
                for i in 0..2 {
                    if r.flag().ok_or_else(bad)? {
                        h.lf.update_mode_delta |= 1 << i;
                        h.lf.mode_deltas[i] = su(&mut r, 7).ok_or_else(bad)? as i8;
                    }
                }
            }
        }
    }

    if !(h.coded_lossless || h.allow_intrabc || !seq.enable_cdef) {
        h.cdef.damping_minus_3 = r.bits(2).ok_or_else(bad)? as u8;
        h.cdef.bits = r.bits(2).ok_or_else(bad)? as u8;
        for i in 0..(1usize << h.cdef.bits) {
            h.cdef.y_pri[i] = r.bits(4).ok_or_else(bad)? as u8;
            let mut sec = r.bits(2).ok_or_else(bad)? as u8;
            if sec == 3 {
                sec += 1;
            }
            h.cdef.y_sec[i] = sec;
            if planes > 1 {
                h.cdef.uv_pri[i] = r.bits(4).ok_or_else(bad)? as u8;
                let mut sec = r.bits(2).ok_or_else(bad)? as u8;
                if sec == 3 {
                    sec += 1;
                }
                h.cdef.uv_sec[i] = sec;
            }
        }
    }

    if !(h.all_lossless || h.allow_intrabc || !seq.enable_restoration) {
        const REMAP: [u8; 4] = [0, 3, 1, 2];
        for i in 0..planes {
            let kind = r.bits(2).ok_or_else(bad)? as usize;
            h.lr.kind[i] = REMAP[kind];
            if h.lr.kind[i] != 0 {
                h.uses_lr = true;
                if i > 0 {
                    h.uses_chroma_lr = true;
                }
            }
        }
        if h.uses_lr {
            let mut shift;
            if seq.use_128x128_superblock {
                shift = r.bits(1).ok_or_else(bad)?;
                shift += 1;
            } else {
                shift = r.bits(1).ok_or_else(bad)?;
                if shift == 1 {
                    shift += r.bits(1).ok_or_else(bad)?;
                }
            }
            h.lr.size[0] = 256 >> (2 - shift);
            if planes > 1 {
                let uv_shift =
                    if seq.subsampling_x == 1 && seq.subsampling_y == 1 && h.uses_chroma_lr {
                        r.bits(1).ok_or_else(bad)?
                    } else {
                        0
                    };
                h.lr.size[1] = h.lr.size[0] >> uv_shift;
                h.lr.size[2] = h.lr.size[0] >> uv_shift;
            }
        }
    }

    h.tx_mode = if h.coded_lossless {
        0
    } else if r.flag().ok_or_else(bad)? {
        2
    } else {
        1
    };
    h.reference_select = if intra {
        false
    } else {
        r.flag().ok_or_else(bad)?
    };

    let mut skip_allowed = false;
    if !(intra || !h.reference_select || !seq.enable_order_hint) {
        let mut forward: Option<(usize, u8)> = None;
        let mut backward: Option<(usize, u8)> = None;
        for i in 0..7 {
            let hint = reference_state[h.ref_frame_idx[i] as usize].order_hint;
            if seq.relative_dist(hint, h.order_hint) < 0 {
                if forward.is_none_or(|(_, fh)| seq.relative_dist(hint, fh) > 0) {
                    forward = Some((i, hint));
                }
            } else if seq.relative_dist(hint, h.order_hint) > 0
                && backward.is_none_or(|(_, bh)| seq.relative_dist(hint, bh) < 0)
            {
                backward = Some((i, hint));
            }
        }
        if let Some((fi, fh)) = forward {
            if let Some((bi, _)) = backward {
                skip_allowed = true;
                h.skip_mode_frame = [1 + fi.min(bi) as u8, 1 + fi.max(bi) as u8];
            } else {
                let mut second: Option<(usize, u8)> = None;
                for i in 0..7 {
                    let hint = reference_state[h.ref_frame_idx[i] as usize].order_hint;
                    if seq.relative_dist(hint, fh) < 0
                        && second.is_none_or(|(_, sh)| seq.relative_dist(hint, sh) > 0)
                    {
                        second = Some((i, hint));
                    }
                }
                if let Some((si, _)) = second {
                    skip_allowed = true;
                    h.skip_mode_frame = [1 + fi.min(si) as u8, 1 + fi.max(si) as u8];
                }
            }
        }
    }
    h.skip_mode_present = if skip_allowed {
        r.flag().ok_or_else(bad)?
    } else {
        false
    };
    h.allow_warped_motion = if intra || h.error_resilient_mode || !seq.enable_warped_motion {
        false
    } else {
        r.flag().ok_or_else(bad)?
    };
    h.reduced_tx_set = r.flag().ok_or_else(bad)?;

    h.gm_params = default_gm();
    if !intra {
        for reference in 1..8 {
            let kind = if r.flag().ok_or_else(bad)? {
                if r.flag().ok_or_else(bad)? {
                    2
                } else if r.flag().ok_or_else(bad)? {
                    1
                } else {
                    3
                }
            } else {
                0
            };
            h.gm_type[reference] = kind;
            let previous = &previous_gm[reference];
            let hp = h.allow_high_precision_mv;
            if kind >= 2 {
                h.gm_params[reference][2] =
                    read_global_param(&mut r, kind, 2, hp, previous).ok_or_else(bad)?;
                h.gm_params[reference][3] =
                    read_global_param(&mut r, kind, 3, hp, previous).ok_or_else(bad)?;
                if kind == 3 {
                    h.gm_params[reference][4] =
                        read_global_param(&mut r, kind, 4, hp, previous).ok_or_else(bad)?;
                    h.gm_params[reference][5] =
                        read_global_param(&mut r, kind, 5, hp, previous).ok_or_else(bad)?;
                } else {
                    h.gm_params[reference][4] = -h.gm_params[reference][3];
                    h.gm_params[reference][5] = h.gm_params[reference][2];
                }
            }
            if kind >= 1 {
                h.gm_params[reference][0] =
                    read_global_param(&mut r, kind, 0, hp, previous).ok_or_else(bad)?;
                h.gm_params[reference][1] =
                    read_global_param(&mut r, kind, 1, hp, previous).ok_or_else(bad)?;
            }
        }
    }

    if seq.film_grain_params_present && (h.show_frame || h.showable_frame) {
        h.film_grain.apply_grain = r.flag().ok_or_else(bad)?;
        if h.film_grain.apply_grain {
            h.film_grain.grain_seed = r.bits(16).ok_or_else(bad)? as u16;
        }
    }

    h.header_bits = r.position();
    Ok(h)
}

pub type TileGroup = (usize, usize, Vec<(usize, usize)>);

pub fn parse_tile_group(data: &[u8], tile: &TileInfo) -> Result<TileGroup, String> {
    let bad = || "truncated AV1 tile group".to_string();
    let tiles = tile.cols * tile.rows;
    let mut r = BitReader::new(data);
    let (mut start, mut end) = (0usize, tiles - 1);
    if tiles > 1 && r.flag().ok_or_else(bad)? {
        let bits = tile.cols_log2 + tile.rows_log2;
        start = r.bits(bits).ok_or_else(bad)? as usize;
        end = r.bits(bits).ok_or_else(bad)? as usize;
    }
    let mut at = r.position().div_ceil(8);
    let mut out = Vec::new();
    for n in start..=end {
        let size = if n == end {
            data.len().checked_sub(at).ok_or_else(bad)?
        } else {
            let width = tile.tile_size_bytes_minus_1 as usize + 1;
            let field = data.get(at..at + width).ok_or_else(bad)?;
            let mut value = 0usize;
            for (i, b) in field.iter().enumerate() {
                value |= (*b as usize) << (8 * i);
            }
            at += width;
            value + 1
        };
        if at + size > data.len() {
            return Err(bad());
        }
        out.push((at, size));
        at += size;
    }
    Ok((start, end, out))
}
