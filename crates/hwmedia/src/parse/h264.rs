use super::bits::{unescape, BitReader};
use super::colour::{parse_vui_colour, Colour};

pub const NAL_SLICE: u8 = 1;
pub const NAL_IDR: u8 = 5;
pub const NAL_SPS: u8 = 7;
pub const NAL_PPS: u8 = 8;

pub const SLICE_P: u8 = 0;
pub const SLICE_B: u8 = 1;
pub const SLICE_I: u8 = 2;

const FLAT_4X4: [u8; 16] = [16; 16];
const FLAT_8X8: [u8; 64] = [16; 64];

const DEFAULT_4X4_INTRA: [u8; 16] = [
    6, 13, 13, 20, 20, 20, 28, 28, 28, 28, 32, 32, 32, 37, 37, 42,
];
const DEFAULT_4X4_INTER: [u8; 16] = [
    10, 14, 14, 20, 20, 20, 24, 24, 24, 24, 27, 27, 27, 30, 30, 34,
];
const DEFAULT_8X8_INTRA: [u8; 64] = [
    6, 10, 10, 13, 11, 13, 16, 16, 16, 16, 18, 18, 18, 18, 18, 23, 23, 23, 23, 23, 23, 25, 25, 25,
    25, 25, 25, 25, 27, 27, 27, 27, 27, 27, 27, 27, 29, 29, 29, 29, 29, 29, 29, 31, 31, 31, 31, 31,
    31, 33, 33, 33, 33, 33, 36, 36, 36, 36, 38, 38, 38, 40, 40, 42,
];
const DEFAULT_8X8_INTER: [u8; 64] = [
    9, 13, 13, 15, 13, 15, 17, 17, 17, 17, 19, 19, 19, 19, 19, 21, 21, 21, 21, 21, 21, 22, 22, 22,
    22, 22, 22, 22, 24, 24, 24, 24, 24, 24, 24, 24, 25, 25, 25, 25, 25, 25, 25, 27, 27, 27, 27, 27,
    27, 28, 28, 28, 28, 28, 30, 30, 30, 30, 32, 32, 32, 33, 33, 35,
];

const ZIGZAG_4X4: [usize; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];
const ZIGZAG_8X8: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

pub fn level_for(width: u32, height: u32, fps: f64, bitrate: u32) -> u8 {
    let mbs = (width.div_ceil(16) * height.div_ceil(16)) as f64;
    let rate = mbs * fps;
    let table: [(u8, f64, f64, u32); 13] = [
        (10, 396.0, 1485.0, 64_000),
        (11, 900.0, 3000.0, 192_000),
        (12, 2376.0, 6000.0, 384_000),
        (13, 2376.0, 11880.0, 768_000),
        (20, 2376.0, 11880.0, 2_000_000),
        (21, 4752.0, 19800.0, 4_000_000),
        (22, 8100.0, 20250.0, 4_000_000),
        (30, 8100.0, 40500.0, 10_000_000),
        (31, 18000.0, 108000.0, 14_000_000),
        (32, 20480.0, 216000.0, 20_000_000),
        (40, 32768.0, 245760.0, 20_000_000),
        (42, 34816.0, 522240.0, 50_000_000),
        (50, 110400.0, 589824.0, 135_000_000),
    ];
    for (level, max_mbs, max_rate, max_bitrate) in table {
        if mbs <= max_mbs && rate <= max_rate && bitrate <= max_bitrate {
            return level;
        }
    }
    51
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListState {
    Absent,
    UseDefault,
    Explicit,
}

#[derive(Clone, Debug)]
pub struct ScalingLists {
    pub present: bool,
    pub states: [ListState; 12],
    pub l4: [[u8; 16]; 6],
    pub l8: [[u8; 64]; 6],
}

impl ScalingLists {
    fn absent() -> Self {
        Self {
            present: false,
            states: [ListState::Absent; 12],
            l4: [[0; 16]; 6],
            l8: [[0; 64]; 6],
        }
    }
}

fn parse_list(r: &mut BitReader, out: &mut [u8]) -> Option<bool> {
    let mut last = 8i32;
    let mut next = 8i32;
    for (i, slot) in out.iter_mut().enumerate() {
        if next != 0 {
            let delta = r.se()?;
            next = (last + delta + 256) % 256;
            if i == 0 && next == 0 {
                return Some(true);
            }
        }
        let value = if next == 0 { last } else { next };
        *slot = value as u8;
        last = value;
    }
    Some(false)
}

fn parse_scaling(r: &mut BitReader, count: usize) -> Option<ScalingLists> {
    let mut lists = ScalingLists::absent();
    lists.present = true;
    for i in 0..count {
        if r.flag()? {
            let use_default = if i < 6 {
                parse_list(r, &mut lists.l4[i])?
            } else {
                parse_list(r, &mut lists.l8[i - 6])?
            };
            lists.states[i] = if use_default {
                ListState::UseDefault
            } else {
                ListState::Explicit
            };
        }
    }
    Some(lists)
}

fn default_4x4(i: usize) -> [u8; 16] {
    if i < 3 {
        DEFAULT_4X4_INTRA
    } else {
        DEFAULT_4X4_INTER
    }
}

fn default_8x8(i: usize) -> [u8; 64] {
    if i.is_multiple_of(2) {
        DEFAULT_8X8_INTRA
    } else {
        DEFAULT_8X8_INTER
    }
}

struct Resolved {
    l4: [[u8; 16]; 6],
    l8: [[u8; 64]; 6],
}

fn resolve(lists: &ScalingLists, fallback: Option<&Resolved>) -> Resolved {
    let mut out = Resolved {
        l4: [FLAT_4X4; 6],
        l8: [FLAT_8X8; 6],
    };
    for i in 0..12 {
        let is4 = i < 6;
        let idx = if is4 { i } else { i - 6 };
        let state = lists.states[i];
        let pick4 = |out: &Resolved, idx: usize| -> [u8; 16] {
            match state {
                ListState::Explicit => lists.l4[idx],
                ListState::UseDefault => default_4x4(idx),
                ListState::Absent => {
                    if idx == 0 || idx == 3 {
                        match fallback {
                            Some(f) => f.l4[idx],
                            None => default_4x4(idx),
                        }
                    } else {
                        out.l4[idx - 1]
                    }
                }
            }
        };
        let pick8 = |out: &Resolved, idx: usize| -> [u8; 64] {
            match state {
                ListState::Explicit => lists.l8[idx],
                ListState::UseDefault => default_8x8(idx),
                ListState::Absent => {
                    if idx < 2 {
                        match fallback {
                            Some(f) => f.l8[idx],
                            None => default_8x8(idx),
                        }
                    } else {
                        out.l8[idx - 2]
                    }
                }
            }
        };
        if is4 {
            out.l4[idx] = pick4(&out, idx);
        } else {
            out.l8[idx] = pick8(&out, idx);
        }
    }
    out
}

#[derive(Clone, Debug)]
pub struct Sps {
    pub profile_idc: u8,
    pub constraint_flags: u8,
    pub level_idc: u8,
    pub id: u32,
    pub chroma_format_idc: u32,
    pub bit_depth_luma: u32,
    pub bit_depth_chroma: u32,
    pub scaling: ScalingLists,
    pub log2_max_frame_num: u32,
    pub poc_type: u32,
    pub log2_max_poc_lsb: u32,
    pub delta_pic_order_always_zero: bool,
    pub offset_for_non_ref_pic: i32,
    pub offset_for_top_to_bottom: i32,
    pub offset_for_ref_frame: Vec<i32>,
    pub max_num_ref_frames: u32,
    pub gaps_allowed: bool,
    pub width_mbs: u32,
    pub height_map_units: u32,
    pub frame_mbs_only: bool,
    pub mbaff: bool,
    pub direct_8x8_inference: bool,
    pub crop: [u32; 4],
    pub num_reorder_frames: Option<u32>,
    pub max_dec_frame_buffering: Option<u32>,
    pub colour: Colour,
}

impl Sps {
    pub fn height_mbs(&self) -> u32 {
        self.height_map_units * if self.frame_mbs_only { 1 } else { 2 }
    }

    pub fn coded_size(&self) -> (u32, u32) {
        (self.width_mbs * 16, self.height_mbs() * 16)
    }

    pub fn display_size(&self) -> (u32, u32) {
        let (w, h) = self.coded_size();
        let (sx, sy) = match self.chroma_format_idc {
            0 | 3 => (1, 1),
            2 => (2, 1),
            _ => (2, 2),
        };
        let sy = sy * if self.frame_mbs_only { 1 } else { 2 };
        (
            w.saturating_sub(sx * (self.crop[0] + self.crop[1])),
            h.saturating_sub(sy * (self.crop[2] + self.crop[3])),
        )
    }

    pub fn max_frame_num(&self) -> u32 {
        1 << self.log2_max_frame_num
    }

    pub fn dpb_frames(&self) -> u32 {
        let max_dpb_mbs: u32 = match self.level_idc {
            9 | 10 => 396,
            11 => {
                if self.constraint_flags & 0x10 != 0 && matches!(self.profile_idc, 66 | 77 | 88) {
                    396
                } else {
                    900
                }
            }
            12 | 13 | 20 => 2376,
            21 => 4752,
            22 | 30 => 8100,
            31 => 18000,
            32 => 20480,
            40 | 41 => 32768,
            42 => 34816,
            50 => 110400,
            51 | 52 => 184320,
            _ => 696320,
        };
        let frame_mbs = (self.width_mbs * self.height_mbs()).max(1);
        (max_dpb_mbs / frame_mbs).clamp(1, 16)
    }

    pub fn reorder_depth(&self, low_latency: bool) -> u32 {
        if let Some(n) = self.num_reorder_frames {
            return n;
        }
        if low_latency || self.poc_type == 2 {
            return 0;
        }
        self.max_dec_frame_buffering
            .unwrap_or_else(|| self.dpb_frames())
    }
}

fn skip_hrd(r: &mut BitReader) -> Option<()> {
    let cpb_cnt = r.ue()? + 1;
    r.skip(8)?;
    for _ in 0..cpb_cnt {
        r.ue()?;
        r.ue()?;
        r.skip(1)?;
    }
    r.skip(20)
}

pub fn parse_sps(nal: &[u8]) -> Option<Sps> {
    let raw = unescape(nal.get(1..)?);
    let mut r = BitReader::new(&raw);
    let profile_idc = r.bits(8)? as u8;
    let constraint_flags = r.bits(8)? as u8;
    let level_idc = r.bits(8)? as u8;
    let id = r.ue()?;
    let mut chroma_format_idc = 1;
    let mut bit_depth_luma = 8;
    let mut bit_depth_chroma = 8;
    let mut scaling = ScalingLists::absent();
    if matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        chroma_format_idc = r.ue()?;
        if chroma_format_idc == 3 {
            r.skip(1)?;
        }
        bit_depth_luma = r.ue()? + 8;
        bit_depth_chroma = r.ue()? + 8;
        r.skip(1)?;
        if r.flag()? {
            let count = if chroma_format_idc != 3 { 8 } else { 12 };
            scaling = parse_scaling(&mut r, count)?;
        }
    }
    let log2_max_frame_num = r.ue()? + 4;
    let poc_type = r.ue()?;
    let mut log2_max_poc_lsb = 0;
    let mut delta_pic_order_always_zero = false;
    let mut offset_for_non_ref_pic = 0;
    let mut offset_for_top_to_bottom = 0;
    let mut offset_for_ref_frame = Vec::new();
    match poc_type {
        0 => log2_max_poc_lsb = r.ue()? + 4,
        1 => {
            delta_pic_order_always_zero = r.flag()?;
            offset_for_non_ref_pic = r.se()?;
            offset_for_top_to_bottom = r.se()?;
            let n = r.ue()?;
            if n > 255 {
                return None;
            }
            for _ in 0..n {
                offset_for_ref_frame.push(r.se()?);
            }
        }
        _ => {}
    }
    let max_num_ref_frames = r.ue()?;
    let gaps_allowed = r.flag()?;
    let width_mbs = r.ue()? + 1;
    let height_map_units = r.ue()? + 1;
    let frame_mbs_only = r.flag()?;
    let mbaff = if frame_mbs_only { false } else { r.flag()? };
    let direct_8x8_inference = r.flag()?;
    let mut crop = [0; 4];
    if r.flag()? {
        for c in crop.iter_mut() {
            *c = r.ue()?;
        }
    }
    let mut num_reorder_frames = None;
    let mut max_dec_frame_buffering = None;
    let mut colour = Colour::default();
    if r.flag()? {
        parse_vui(
            &mut r,
            &mut num_reorder_frames,
            &mut max_dec_frame_buffering,
            &mut colour,
        );
    }
    Some(Sps {
        profile_idc,
        constraint_flags,
        level_idc,
        id,
        chroma_format_idc,
        bit_depth_luma,
        bit_depth_chroma,
        scaling,
        log2_max_frame_num,
        poc_type,
        log2_max_poc_lsb,
        delta_pic_order_always_zero,
        offset_for_non_ref_pic,
        offset_for_top_to_bottom,
        offset_for_ref_frame,
        max_num_ref_frames,
        gaps_allowed,
        width_mbs,
        height_map_units,
        frame_mbs_only,
        mbaff,
        direct_8x8_inference,
        crop,
        num_reorder_frames,
        max_dec_frame_buffering,
        colour,
    })
}

fn parse_vui(
    r: &mut BitReader,
    reorder: &mut Option<u32>,
    max_dec: &mut Option<u32>,
    colour: &mut Colour,
) -> Option<()> {
    parse_vui_colour(r, colour)?;
    if r.flag()? {
        r.ue()?;
        r.ue()?;
    }
    if r.flag()? {
        r.skip(65)?;
    }
    let nal_hrd = r.flag()?;
    if nal_hrd {
        skip_hrd(r)?;
    }
    let vcl_hrd = r.flag()?;
    if vcl_hrd {
        skip_hrd(r)?;
    }
    if nal_hrd || vcl_hrd {
        r.skip(1)?;
    }
    r.skip(1)?;
    if r.flag()? {
        r.skip(1)?;
        r.ue()?;
        r.ue()?;
        r.ue()?;
        r.ue()?;
        *reorder = Some(r.ue()?);
        *max_dec = Some(r.ue()?);
    }
    Some(())
}

#[derive(Clone, Debug)]
pub struct Pps {
    pub id: u32,
    pub sps_id: u32,
    pub entropy_coding: bool,
    pub bottom_field_pic_order_present: bool,
    pub num_slice_groups: u32,
    pub num_ref_idx_default: [u32; 2],
    pub weighted_pred: bool,
    pub weighted_bipred_idc: u32,
    pub pic_init_qp: i32,
    pub pic_init_qs: i32,
    pub chroma_qp_index_offset: i32,
    pub second_chroma_qp_index_offset: i32,
    pub deblocking_filter_control_present: bool,
    pub constrained_intra_pred: bool,
    pub redundant_pic_cnt_present: bool,
    pub transform_8x8_mode: bool,
    pub scaling: Option<ScalingLists>,
}

pub fn parse_pps(nal: &[u8], sps_of: impl Fn(u32) -> Option<Sps>) -> Option<Pps> {
    let raw = unescape(nal.get(1..)?);
    let mut r = BitReader::new(&raw);
    let id = r.ue()?;
    let sps_id = r.ue()?;
    let entropy_coding = r.flag()?;
    let bottom_field_pic_order_present = r.flag()?;
    let num_slice_groups = r.ue()? + 1;
    if num_slice_groups > 1 {
        return Some(Pps {
            id,
            sps_id,
            entropy_coding,
            bottom_field_pic_order_present,
            num_slice_groups,
            num_ref_idx_default: [1, 1],
            weighted_pred: false,
            weighted_bipred_idc: 0,
            pic_init_qp: 26,
            pic_init_qs: 26,
            chroma_qp_index_offset: 0,
            second_chroma_qp_index_offset: 0,
            deblocking_filter_control_present: false,
            constrained_intra_pred: false,
            redundant_pic_cnt_present: false,
            transform_8x8_mode: false,
            scaling: None,
        });
    }
    let l0 = r.ue()? + 1;
    let l1 = r.ue()? + 1;
    let weighted_pred = r.flag()?;
    let weighted_bipred_idc = r.bits(2)?;
    let pic_init_qp = 26 + r.se()?;
    let pic_init_qs = 26 + r.se()?;
    let chroma_qp_index_offset = r.se()?;
    let deblocking_filter_control_present = r.flag()?;
    let constrained_intra_pred = r.flag()?;
    let redundant_pic_cnt_present = r.flag()?;
    let mut transform_8x8_mode = false;
    let mut scaling = None;
    let mut second = chroma_qp_index_offset;
    if r.more_rbsp_data() {
        transform_8x8_mode = r.flag()?;
        if r.flag()? {
            let chroma = sps_of(sps_id).map(|s| s.chroma_format_idc).unwrap_or(1);
            let count = 6 + if chroma != 3 { 2 } else { 6 } * usize::from(transform_8x8_mode);
            scaling = Some(parse_scaling(&mut r, count)?);
        }
        second = r.se()?;
    }
    Some(Pps {
        id,
        sps_id,
        entropy_coding,
        bottom_field_pic_order_present,
        num_slice_groups,
        num_ref_idx_default: [l0, l1],
        weighted_pred,
        weighted_bipred_idc,
        pic_init_qp,
        pic_init_qs,
        chroma_qp_index_offset,
        second_chroma_qp_index_offset: second,
        deblocking_filter_control_present,
        constrained_intra_pred,
        redundant_pic_cnt_present,
        transform_8x8_mode,
        scaling,
    })
}

pub struct Matrices {
    pub l4: [[u8; 16]; 6],
    pub l8: [[u8; 64]; 2],
}

pub fn matrices(sps: &Sps, pps: &Pps) -> Matrices {
    let sps_resolved = if sps.scaling.present {
        Some(resolve(&sps.scaling, None))
    } else {
        None
    };
    let resolved = match (&pps.scaling, &sps_resolved) {
        (Some(p), fallback) => Some(resolve(p, fallback.as_ref())),
        (None, Some(s)) => Some(Resolved { l4: s.l4, l8: s.l8 }),
        (None, None) => None,
    };
    let mut out = Matrices {
        l4: [FLAT_4X4; 6],
        l8: [FLAT_8X8; 2],
    };
    if let Some(res) = resolved {
        for i in 0..6 {
            for (k, &pos) in ZIGZAG_4X4.iter().enumerate() {
                out.l4[i][pos] = res.l4[i][k];
            }
        }
        for i in 0..2 {
            for (k, &pos) in ZIGZAG_8X8.iter().enumerate() {
                out.l8[i][pos] = res.l8[i][k];
            }
        }
    }
    out
}

#[derive(Clone, Debug, Default)]
pub struct Mmco {
    pub op: u32,
    pub a: u32,
    pub b: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Weights {
    pub luma_log2_denom: u32,
    pub chroma_log2_denom: u32,
    pub luma_flag: [bool; 2],
    pub chroma_flag: [bool; 2],
    pub luma: [[i16; 32]; 2],
    pub luma_offset: [[i16; 32]; 2],
    pub chroma: [[[i16; 2]; 32]; 2],
    pub chroma_offset: [[[i16; 2]; 32]; 2],
}

#[derive(Clone, Debug)]
pub struct SliceHeader {
    pub nal_ref_idc: u8,
    pub idr: bool,
    pub first_mb: u32,
    pub slice_type: u8,
    pub pps_id: u32,
    pub frame_num: u32,
    pub idr_pic_id: u32,
    pub poc_lsb: u32,
    pub delta_poc_bottom: i32,
    pub delta_poc: [i32; 2],
    pub redundant_pic_cnt: u32,
    pub direct_spatial_mv_pred: bool,
    pub num_ref_idx_active: [u32; 2],
    pub modifications: [Vec<(u32, u32)>; 2],
    pub weights: Option<Weights>,
    pub no_output_of_prior_pics: bool,
    pub long_term_reference: bool,
    pub adaptive_marking: bool,
    pub mmco: Vec<Mmco>,
    pub cabac_init_idc: u32,
    pub slice_qp_delta: i32,
    pub disable_deblocking_filter_idc: u32,
    pub alpha_c0_offset_div2: i32,
    pub beta_offset_div2: i32,
    pub header_bits: usize,
}

pub fn parse_slice_header(
    nal: &[u8],
    sps_of: impl Fn(u32) -> Option<Sps>,
    pps_of: impl Fn(u32) -> Option<Pps>,
) -> Result<(SliceHeader, Sps, Pps), String> {
    let header = *nal.first().ok_or("empty NAL")?;
    let nal_ref_idc = (header >> 5) & 3;
    let idr = header & 0x1f == NAL_IDR;
    let raw = unescape(&nal[1..]);
    let mut r = BitReader::new(&raw);
    let bad = || "truncated slice header".to_string();
    let first_mb = r.ue().ok_or_else(bad)?;
    let slice_type = (r.ue().ok_or_else(bad)? % 5) as u8;
    let pps_id = r.ue().ok_or_else(bad)?;
    let pps = pps_of(pps_id).ok_or("slice refers to a missing PPS")?;
    let sps = sps_of(pps.sps_id).ok_or("slice refers to a missing SPS")?;
    if slice_type > SLICE_I {
        return Err("SP and SI slices are not supported".into());
    }
    if pps.num_slice_groups > 1 {
        return Err("slice groups are not supported".into());
    }
    let frame_num = r.bits(sps.log2_max_frame_num).ok_or_else(bad)?;
    if !sps.frame_mbs_only && r.flag().ok_or_else(bad)? {
        return Err("field pictures are not supported".into());
    }
    let mut idr_pic_id = 0;
    if idr {
        idr_pic_id = r.ue().ok_or_else(bad)?;
    }
    let mut poc_lsb = 0;
    let mut delta_poc_bottom = 0;
    let mut delta_poc = [0; 2];
    if sps.poc_type == 0 {
        poc_lsb = r.bits(sps.log2_max_poc_lsb).ok_or_else(bad)?;
        if pps.bottom_field_pic_order_present {
            delta_poc_bottom = r.se().ok_or_else(bad)?;
        }
    } else if sps.poc_type == 1 && !sps.delta_pic_order_always_zero {
        delta_poc[0] = r.se().ok_or_else(bad)?;
        if pps.bottom_field_pic_order_present {
            delta_poc[1] = r.se().ok_or_else(bad)?;
        }
    }
    let mut redundant_pic_cnt = 0;
    if pps.redundant_pic_cnt_present {
        redundant_pic_cnt = r.ue().ok_or_else(bad)?;
    }
    let mut direct_spatial_mv_pred = false;
    if slice_type == SLICE_B {
        direct_spatial_mv_pred = r.flag().ok_or_else(bad)?;
    }
    let mut num_ref_idx_active = [0, 0];
    if slice_type != SLICE_I {
        num_ref_idx_active = pps.num_ref_idx_default;
        if slice_type == SLICE_P {
            num_ref_idx_active[1] = 0;
        }
        if r.flag().ok_or_else(bad)? {
            num_ref_idx_active[0] = r.ue().ok_or_else(bad)? + 1;
            if slice_type == SLICE_B {
                num_ref_idx_active[1] = r.ue().ok_or_else(bad)? + 1;
            }
        }
        if num_ref_idx_active[0] > 32 || num_ref_idx_active[1] > 32 {
            return Err("too many active references".into());
        }
    }
    let mut modifications: [Vec<(u32, u32)>; 2] = [Vec::new(), Vec::new()];
    if slice_type != SLICE_I {
        let lists = if slice_type == SLICE_B { 2 } else { 1 };
        for list in modifications.iter_mut().take(lists) {
            if r.flag().ok_or_else(bad)? {
                loop {
                    let idc = r.ue().ok_or_else(bad)?;
                    if idc == 3 {
                        break;
                    }
                    if idc > 3 || list.len() > 66 {
                        return Err("bad reference list modification".into());
                    }
                    list.push((idc, r.ue().ok_or_else(bad)?));
                }
            }
        }
    }
    let mut weights = None;
    if (pps.weighted_pred && slice_type == SLICE_P)
        || (pps.weighted_bipred_idc == 1 && slice_type == SLICE_B)
    {
        let mut w = Weights {
            luma_log2_denom: r.ue().ok_or_else(bad)?,
            ..Default::default()
        };
        if sps.chroma_format_idc != 0 {
            w.chroma_log2_denom = r.ue().ok_or_else(bad)?;
        }
        let lists = if slice_type == SLICE_B { 2 } else { 1 };
        for l in 0..lists {
            for i in 0..num_ref_idx_active[l] as usize {
                w.luma[l][i] = 1 << w.luma_log2_denom;
                w.chroma[l][i] = [1 << w.chroma_log2_denom; 2];
                if r.flag().ok_or_else(bad)? {
                    w.luma_flag[l] = true;
                    w.luma[l][i] = r.se().ok_or_else(bad)? as i16;
                    w.luma_offset[l][i] = r.se().ok_or_else(bad)? as i16;
                }
                if sps.chroma_format_idc != 0 && r.flag().ok_or_else(bad)? {
                    w.chroma_flag[l] = true;
                    for j in 0..2 {
                        w.chroma[l][i][j] = r.se().ok_or_else(bad)? as i16;
                        w.chroma_offset[l][i][j] = r.se().ok_or_else(bad)? as i16;
                    }
                }
            }
        }
        weights = Some(w);
    }
    let mut no_output_of_prior_pics = false;
    let mut long_term_reference = false;
    let mut adaptive_marking = false;
    let mut mmco = Vec::new();
    if nal_ref_idc != 0 {
        if idr {
            no_output_of_prior_pics = r.flag().ok_or_else(bad)?;
            long_term_reference = r.flag().ok_or_else(bad)?;
        } else {
            adaptive_marking = r.flag().ok_or_else(bad)?;
            if adaptive_marking {
                loop {
                    let op = r.ue().ok_or_else(bad)?;
                    if op == 0 {
                        break;
                    }
                    let mut m = Mmco {
                        op,
                        ..Default::default()
                    };
                    match op {
                        1 | 2 | 4 | 6 => m.a = r.ue().ok_or_else(bad)?,
                        3 => {
                            m.a = r.ue().ok_or_else(bad)?;
                            m.b = r.ue().ok_or_else(bad)?;
                        }
                        5 => {}
                        _ => return Err("bad memory management operation".into()),
                    }
                    mmco.push(m);
                    if mmco.len() > 66 {
                        return Err("too many memory management operations".into());
                    }
                }
            }
        }
    }
    let mut cabac_init_idc = 0;
    if pps.entropy_coding && slice_type != SLICE_I {
        cabac_init_idc = r.ue().ok_or_else(bad)?;
    }
    let slice_qp_delta = r.se().ok_or_else(bad)?;
    let mut disable_deblocking_filter_idc = 0;
    let mut alpha = 0;
    let mut beta = 0;
    if pps.deblocking_filter_control_present {
        disable_deblocking_filter_idc = r.ue().ok_or_else(bad)?;
        if disable_deblocking_filter_idc != 1 {
            alpha = r.se().ok_or_else(bad)?;
            beta = r.se().ok_or_else(bad)?;
        }
    }
    Ok((
        SliceHeader {
            nal_ref_idc,
            idr,
            first_mb,
            slice_type,
            pps_id,
            frame_num,
            idr_pic_id,
            poc_lsb,
            delta_poc_bottom,
            delta_poc,
            redundant_pic_cnt,
            direct_spatial_mv_pred,
            num_ref_idx_active,
            modifications,
            weights,
            no_output_of_prior_pics,
            long_term_reference,
            adaptive_marking,
            mmco,
            cabac_init_idc,
            slice_qp_delta,
            disable_deblocking_filter_idc,
            alpha_c0_offset_div2: alpha,
            beta_offset_div2: beta,
            header_bits: r.position(),
        },
        sps,
        pps,
    ))
}

pub fn starts_new_picture(prev: &SliceHeader, cur: &SliceHeader) -> bool {
    prev.frame_num != cur.frame_num
        || prev.pps_id != cur.pps_id
        || (prev.nal_ref_idc == 0) != (cur.nal_ref_idc == 0)
        || prev.poc_lsb != cur.poc_lsb
        || prev.delta_poc_bottom != cur.delta_poc_bottom
        || prev.delta_poc != cur.delta_poc
        || prev.idr != cur.idr
        || (prev.idr && cur.idr && prev.idr_pic_id != cur.idr_pic_id)
}
