use super::bits::{unescape, BitReader};
use super::colour::{parse_vui_colour, Colour};

pub const NAL_RASL_R: u8 = 9;
pub const NAL_BLA_W_LP: u8 = 16;
pub const NAL_IDR_W_RADL: u8 = 19;
pub const NAL_IDR_N_LP: u8 = 20;
pub const NAL_VPS: u8 = 32;
pub const NAL_SPS: u8 = 33;
pub const NAL_PPS: u8 = 34;

pub const SLICE_B: u32 = 0;
pub const SLICE_P: u32 = 1;
pub const SLICE_I: u32 = 2;

const DEFAULT_INTRA: [u8; 64] = [
    16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 17, 16, 17, 16, 17, 18, 17, 18, 18, 17, 18, 21, 19, 20,
    21, 20, 19, 21, 24, 22, 22, 24, 24, 22, 22, 24, 25, 25, 27, 30, 27, 25, 25, 29, 31, 35, 35, 31,
    29, 36, 41, 44, 41, 36, 47, 54, 54, 47, 65, 70, 65, 88, 88, 115,
];
const DEFAULT_INTER: [u8; 64] = [
    16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 17, 17, 17, 17, 17, 18, 18, 18, 18, 18, 18, 20, 20, 20,
    20, 20, 20, 20, 24, 24, 24, 24, 24, 24, 24, 24, 25, 25, 25, 25, 25, 25, 25, 28, 28, 28, 28, 28,
    28, 33, 33, 33, 33, 33, 41, 41, 41, 41, 54, 54, 54, 71, 71, 91,
];

pub fn nal_type(nal: &[u8]) -> u8 {
    (nal[0] >> 1) & 0x3f
}

pub fn is_irap(kind: u8) -> bool {
    (NAL_BLA_W_LP..=23).contains(&kind)
}

pub fn is_idr(kind: u8) -> bool {
    kind == NAL_IDR_W_RADL || kind == NAL_IDR_N_LP
}

pub fn is_rasl(kind: u8) -> bool {
    kind == 8 || kind == NAL_RASL_R
}

pub fn is_sub_layer_non_ref(kind: u8) -> bool {
    kind <= 14 && kind.is_multiple_of(2)
}

fn ceil_log2(v: u32) -> u32 {
    if v <= 1 {
        0
    } else {
        32 - (v - 1).leading_zeros()
    }
}

#[derive(Clone, Debug)]
pub struct ScalingList {
    pub l4: [[u8; 16]; 6],
    pub l8: [[u8; 64]; 6],
    pub l16: [[u8; 64]; 6],
    pub l32: [[u8; 64]; 2],
    pub dc16: [u8; 6],
    pub dc32: [u8; 2],
}

impl ScalingList {
    pub fn default_lists() -> Self {
        let pick = |m: usize| if m < 3 { DEFAULT_INTRA } else { DEFAULT_INTER };
        Self {
            l4: [[16; 16]; 6],
            l8: std::array::from_fn(pick),
            l16: std::array::from_fn(pick),
            l32: [DEFAULT_INTRA, DEFAULT_INTER],
            dc16: [16; 6],
            dc32: [16; 2],
        }
    }

    fn get(&self, size: usize, m: usize) -> (Vec<u8>, u8) {
        match size {
            0 => (self.l4[m].to_vec(), 16),
            1 => (self.l8[m].to_vec(), 16),
            2 => (self.l16[m].to_vec(), self.dc16[m]),
            _ => (self.l32[m / 3].to_vec(), self.dc32[m / 3]),
        }
    }

    fn set(&mut self, size: usize, m: usize, list: &[u8], dc: u8) {
        match size {
            0 => self.l4[m].copy_from_slice(list),
            1 => self.l8[m].copy_from_slice(list),
            2 => {
                self.l16[m].copy_from_slice(list);
                self.dc16[m] = dc;
            }
            _ => {
                self.l32[m / 3].copy_from_slice(list);
                self.dc32[m / 3] = dc;
            }
        }
    }
}

pub fn diagonal_scan(size: usize) -> Vec<usize> {
    let mut out = Vec::with_capacity(size * size);
    let (mut x, mut y) = (0i32, 0i32);
    while out.len() < size * size {
        while y >= 0 {
            if (x as usize) < size && (y as usize) < size {
                out.push(y as usize * size + x as usize);
            }
            y -= 1;
            x += 1;
        }
        y = x;
        x = 0;
    }
    out
}

fn to_raster<const N: usize>(coded: &[u8; N], scan: &[usize]) -> [u8; N] {
    let mut out = [0u8; N];
    for (k, &pos) in scan.iter().enumerate() {
        out[pos] = coded[k];
    }
    out
}

impl ScalingList {
    pub fn raster(&self) -> ScalingList {
        let s4 = diagonal_scan(4);
        let s8 = diagonal_scan(8);
        ScalingList {
            l4: self.l4.map(|l| to_raster(&l, &s4)),
            l8: self.l8.map(|l| to_raster(&l, &s8)),
            l16: self.l16.map(|l| to_raster(&l, &s8)),
            l32: self.l32.map(|l| to_raster(&l, &s8)),
            dc16: self.dc16,
            dc32: self.dc32,
        }
    }
}

fn parse_scaling_list(r: &mut BitReader) -> Option<ScalingList> {
    let mut out = ScalingList::default_lists();
    let defaults = ScalingList::default_lists();
    for size in 0..4 {
        let step = if size == 3 { 3 } else { 1 };
        let mut m = 0;
        while m < 6 {
            if !r.flag()? {
                let delta = r.ue()? as usize * step;
                if delta > m {
                    return None;
                }
                let (list, dc) = if delta == 0 {
                    defaults.get(size, m)
                } else {
                    out.get(size, m - delta)
                };
                out.set(size, m, &list, dc);
            } else {
                let count = if size == 0 { 16 } else { 64 };
                let mut next = 8i32;
                let mut dc = 16u8;
                if size > 1 {
                    next = r.se()? + 8;
                    dc = next as u8;
                }
                let mut list = vec![0u8; count];
                for slot in list.iter_mut() {
                    next = (next + r.se()? + 256) % 256;
                    *slot = next as u8;
                }
                out.set(size, m, &list, dc);
            }
            m += step;
        }
    }
    Some(out)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShortTermRps {
    pub negative: Vec<(i32, bool)>,
    pub positive: Vec<(i32, bool)>,
}

impl ShortTermRps {
    fn count(&self) -> usize {
        self.negative.len() + self.positive.len()
    }
}

pub fn parse_st_rps(r: &mut BitReader, idx: usize, sets: &[ShortTermRps]) -> Option<ShortTermRps> {
    let inter = idx != 0 && r.flag()?;
    if inter {
        let delta_idx = if idx == sets.len() {
            r.ue()? as usize + 1
        } else {
            1
        };
        let reference = sets.get(idx.checked_sub(delta_idx)?)?;
        let sign = r.flag()?;
        let abs = r.ue()? as i32 + 1;
        let delta_rps = if sign { -abs } else { abs };
        let n = reference.count();
        let mut used = vec![false; n + 1];
        let mut use_delta = vec![true; n + 1];
        for j in 0..=n {
            used[j] = r.flag()?;
            if !used[j] {
                use_delta[j] = r.flag()?;
            }
        }
        let neg_r = reference.negative.len();
        let mut out = ShortTermRps::default();
        for j in (0..reference.positive.len()).rev() {
            let d = reference.positive[j].0 + delta_rps;
            if d < 0 && use_delta[neg_r + j] {
                out.negative.push((d, used[neg_r + j]));
            }
        }
        if delta_rps < 0 && use_delta[n] {
            out.negative.push((delta_rps, used[n]));
        }
        for j in 0..neg_r {
            let d = reference.negative[j].0 + delta_rps;
            if d < 0 && use_delta[j] {
                out.negative.push((d, used[j]));
            }
        }
        for j in (0..neg_r).rev() {
            let d = reference.negative[j].0 + delta_rps;
            if d > 0 && use_delta[j] {
                out.positive.push((d, used[j]));
            }
        }
        if delta_rps > 0 && use_delta[n] {
            out.positive.push((delta_rps, used[n]));
        }
        for j in 0..reference.positive.len() {
            let d = reference.positive[j].0 + delta_rps;
            if d > 0 && use_delta[neg_r + j] {
                out.positive.push((d, used[neg_r + j]));
            }
        }
        if out.count() > 16 {
            return None;
        }
        Some(out)
    } else {
        let neg = r.ue()?;
        let pos = r.ue()?;
        if neg > 16 || pos > 16 || neg + pos > 16 {
            return None;
        }
        let mut out = ShortTermRps::default();
        let mut poc = 0;
        for _ in 0..neg {
            poc -= r.ue()? as i32 + 1;
            out.negative.push((poc, r.flag()?));
        }
        poc = 0;
        for _ in 0..pos {
            poc += r.ue()? as i32 + 1;
            out.positive.push((poc, r.flag()?));
        }
        Some(out)
    }
}

#[derive(Clone, Debug)]
pub struct Sps {
    pub id: u32,
    #[cfg_attr(not(feature = "wgpu"), allow(dead_code))]
    pub vps_id: u32,
    pub profile_idc: u8,
    pub max_sub_layers_minus1: u32,
    pub chroma_format_idc: u32,
    pub separate_colour_plane: bool,
    pub width: u32,
    pub height: u32,
    pub conf_win: [u32; 4],
    pub bit_depth_luma: u32,
    pub bit_depth_chroma: u32,
    pub log2_max_poc_lsb: u32,
    pub max_dec_pic_buffering: u32,
    pub max_num_reorder: u32,
    pub max_latency_increase_plus1: u32,
    pub log2_min_cb: u32,
    pub log2_diff_max_min_cb: u32,
    pub log2_min_tb: u32,
    pub log2_diff_max_min_tb: u32,
    pub max_th_depth_inter: u32,
    pub max_th_depth_intra: u32,
    pub scaling_list_enabled: bool,
    pub scaling: Option<ScalingList>,
    pub amp: bool,
    pub sao: bool,
    pub pcm: bool,
    pub pcm_bit_depth_luma: u32,
    pub pcm_bit_depth_chroma: u32,
    pub log2_min_pcm_cb: u32,
    pub log2_diff_max_min_pcm_cb: u32,
    pub pcm_loop_filter_disabled: bool,
    pub st_rps: Vec<ShortTermRps>,
    pub long_term_present: bool,
    pub lt_ref_pics: Vec<(u32, bool)>,
    pub temporal_mvp: bool,
    pub strong_intra_smoothing: bool,
    pub colour: Colour,
    pub range_flags: u32,
}

impl Sps {
    pub fn ctb_log2(&self) -> u32 {
        self.log2_min_cb + self.log2_diff_max_min_cb
    }

    pub fn ctbs(&self) -> (u32, u32) {
        let ctb = 1 << self.ctb_log2();
        (self.width.div_ceil(ctb), self.height.div_ceil(ctb))
    }

    pub fn chroma_array_type(&self) -> u32 {
        if self.separate_colour_plane {
            0
        } else {
            self.chroma_format_idc
        }
    }

    pub fn display_origin(&self) -> (u32, u32) {
        let (sx, sy) = match self.chroma_format_idc {
            1 => (2, 2),
            2 => (2, 1),
            _ => (1, 1),
        };
        (sx * self.conf_win[0], sy * self.conf_win[2])
    }

    pub fn display_size(&self) -> (u32, u32) {
        let (sx, sy) = match self.chroma_format_idc {
            1 => (2, 2),
            2 => (2, 1),
            _ => (1, 1),
        };
        (
            self.width
                .saturating_sub(sx * (self.conf_win[0] + self.conf_win[1])),
            self.height
                .saturating_sub(sy * (self.conf_win[2] + self.conf_win[3])),
        )
    }
}

fn skip_profile_tier_level(r: &mut BitReader, max_sub_layers_minus1: u32) -> Option<u8> {
    r.skip(3)?;
    let profile_idc = r.bits(5)? as u8;
    r.skip(32 + 4 + 43 + 1 + 8)?;
    let mut present = Vec::new();
    for _ in 0..max_sub_layers_minus1 {
        present.push((r.flag()?, r.flag()?));
    }
    if max_sub_layers_minus1 > 0 {
        for _ in max_sub_layers_minus1..8 {
            r.skip(2)?;
        }
    }
    for (profile, level) in present {
        if profile {
            r.skip(88)?;
        }
        if level {
            r.skip(8)?;
        }
    }
    Some(profile_idc)
}

pub fn parse_sps(nal: &[u8]) -> Option<Sps> {
    let raw = unescape(nal.get(2..)?);
    let mut r = BitReader::new(&raw);
    let vps_id = r.bits(4)?;
    let max_sub_layers_minus1 = r.bits(3)?;
    r.skip(1)?;
    let profile_idc = skip_profile_tier_level(&mut r, max_sub_layers_minus1)?;
    let id = r.ue()?;
    let chroma_format_idc = r.ue()?;
    let separate_colour_plane = chroma_format_idc == 3 && r.flag()?;
    let width = r.ue()?;
    let height = r.ue()?;
    let mut conf_win = [0; 4];
    if r.flag()? {
        for c in conf_win.iter_mut() {
            *c = r.ue()?;
        }
    }
    let bit_depth_luma = r.ue()? + 8;
    let bit_depth_chroma = r.ue()? + 8;
    let log2_max_poc_lsb = r.ue()? + 4;
    if log2_max_poc_lsb > 16 {
        return None;
    }
    let all_layers = r.flag()?;
    let first = if all_layers { 0 } else { max_sub_layers_minus1 };
    let mut ordering = (1, 0, 0);
    for _ in first..=max_sub_layers_minus1 {
        ordering = (r.ue()? + 1, r.ue()?, r.ue()?);
    }
    let log2_min_cb = r.ue()? + 3;
    let log2_diff_max_min_cb = r.ue()?;
    let log2_min_tb = r.ue()? + 2;
    let log2_diff_max_min_tb = r.ue()?;
    let max_th_depth_inter = r.ue()?;
    let max_th_depth_intra = r.ue()?;
    let scaling_list_enabled = r.flag()?;
    let mut scaling = None;
    if scaling_list_enabled {
        scaling = Some(if r.flag()? {
            parse_scaling_list(&mut r)?
        } else {
            ScalingList::default_lists()
        });
    }
    let amp = r.flag()?;
    let sao = r.flag()?;
    let pcm = r.flag()?;
    let (mut pbl, mut pbc, mut lmin, mut ldiff, mut pcm_lf) = (0, 0, 0, 0, false);
    if pcm {
        pbl = r.bits(4)? + 1;
        pbc = r.bits(4)? + 1;
        lmin = r.ue()? + 3;
        ldiff = r.ue()?;
        pcm_lf = r.flag()?;
    }
    let num_sets = r.ue()? as usize;
    if num_sets > 64 {
        return None;
    }
    let mut st_rps = Vec::with_capacity(num_sets);
    for i in 0..num_sets {
        let set = parse_st_rps(&mut r, i, &st_rps)?;
        st_rps.push(set);
    }
    let long_term_present = r.flag()?;
    let mut lt_ref_pics = Vec::new();
    if long_term_present {
        let n = r.ue()?;
        if n > 32 {
            return None;
        }
        for _ in 0..n {
            lt_ref_pics.push((r.bits(log2_max_poc_lsb)?, r.flag()?));
        }
    }
    let temporal_mvp = r.flag()?;
    let strong_intra_smoothing = r.flag()?;
    let mut colour = Colour::default();
    let vui = r.flag()?;
    let vui_read = vui && parse_vui_colour(&mut r, &mut colour).is_some();
    let range_flags = if profile_idc != 4 {
        0
    } else if vui && !vui_read {
        return None;
    } else {
        parse_sps_range(&mut r, vui, max_sub_layers_minus1)?
    };
    Some(Sps {
        id,
        vps_id,
        profile_idc,
        max_sub_layers_minus1,
        chroma_format_idc,
        separate_colour_plane,
        width,
        height,
        conf_win,
        bit_depth_luma,
        bit_depth_chroma,
        log2_max_poc_lsb,
        max_dec_pic_buffering: ordering.0,
        max_num_reorder: ordering.1,
        max_latency_increase_plus1: ordering.2,
        log2_min_cb,
        log2_diff_max_min_cb,
        log2_min_tb,
        log2_diff_max_min_tb,
        max_th_depth_inter,
        max_th_depth_intra,
        scaling_list_enabled,
        scaling,
        amp,
        sao,
        pcm,
        pcm_bit_depth_luma: pbl,
        pcm_bit_depth_chroma: pbc,
        log2_min_pcm_cb: lmin,
        log2_diff_max_min_pcm_cb: ldiff,
        pcm_loop_filter_disabled: pcm_lf,
        st_rps,
        long_term_present,
        lt_ref_pics,
        temporal_mvp,
        strong_intra_smoothing,
        colour,
        range_flags,
    })
}

fn parse_sps_range(r: &mut BitReader, vui: bool, max_sub_layers_minus1: u32) -> Option<u32> {
    if vui {
        skip_vui_tail(r, max_sub_layers_minus1)?;
    }
    if !r.flag()? {
        return Some(0);
    }
    let range = r.flag()?;
    r.skip(7)?;
    let mut flags = 0;
    if range {
        for bit in 0..9 {
            flags |= u32::from(r.flag()?) << bit;
        }
    }
    Some(flags)
}

fn skip_vui_tail(r: &mut BitReader, max_sub_layers_minus1: u32) -> Option<()> {
    if r.flag()? {
        r.ue()?;
        r.ue()?;
    }
    r.skip(3)?;
    if r.flag()? {
        for _ in 0..4 {
            r.ue()?;
        }
    }
    if r.flag()? {
        r.skip(32)?;
        r.skip(32)?;
        if r.flag()? {
            r.ue()?;
        }
        if r.flag()? {
            skip_hrd(r, max_sub_layers_minus1)?;
        }
    }
    if r.flag()? {
        r.skip(3)?;
        for _ in 0..5 {
            r.ue()?;
        }
    }
    Some(())
}

fn skip_hrd(r: &mut BitReader, max_sub_layers_minus1: u32) -> Option<()> {
    let nal = r.flag()?;
    let vcl = r.flag()?;
    let mut sub_pic = false;
    if nal || vcl {
        sub_pic = r.flag()?;
        if sub_pic {
            r.skip(19)?;
        }
        r.skip(8)?;
        if sub_pic {
            r.skip(4)?;
        }
        r.skip(15)?;
    }
    for _ in 0..=max_sub_layers_minus1 {
        let fixed = r.flag()? || r.flag()?;
        let mut low_delay = false;
        if fixed {
            r.ue()?;
        } else {
            low_delay = r.flag()?;
        }
        let count = if low_delay { 0 } else { r.ue()? };
        if count > 31 {
            return None;
        }
        for _ in 0..u32::from(nal) + u32::from(vcl) {
            for _ in 0..=count {
                r.ue()?;
                r.ue()?;
                if sub_pic {
                    r.ue()?;
                    r.ue()?;
                }
                r.skip(1)?;
            }
        }
    }
    Some(())
}

#[derive(Clone, Debug, Default)]
pub struct PpsRange {
    pub log2_max_transform_skip_minus2: u32,
    pub cross_component_prediction: bool,
    pub chroma_qp_offset_list_enabled: bool,
    pub diff_cu_chroma_qp_offset_depth: u32,
    pub chroma_qp_offset_list_len_minus1: u32,
    pub cb_qp_offsets: [i8; 6],
    pub cr_qp_offsets: [i8; 6],
    pub log2_sao_offset_scale_luma: u32,
    pub log2_sao_offset_scale_chroma: u32,
}

fn parse_pps_range(r: &mut BitReader, transform_skip: bool) -> Option<PpsRange> {
    let mut range = PpsRange::default();
    if !r.flag().unwrap_or(false) {
        return Some(range);
    }
    let present = r.flag()?;
    r.skip(7)?;
    if !present {
        return Some(range);
    }
    if transform_skip {
        range.log2_max_transform_skip_minus2 = r.ue()?;
    }
    range.cross_component_prediction = r.flag()?;
    range.chroma_qp_offset_list_enabled = r.flag()?;
    if range.chroma_qp_offset_list_enabled {
        range.diff_cu_chroma_qp_offset_depth = r.ue()?;
        range.chroma_qp_offset_list_len_minus1 = r.ue()?;
        if range.chroma_qp_offset_list_len_minus1 > 5 {
            return None;
        }
        for i in 0..=range.chroma_qp_offset_list_len_minus1 as usize {
            range.cb_qp_offsets[i] = r.se()? as i8;
            range.cr_qp_offsets[i] = r.se()? as i8;
        }
    }
    range.log2_sao_offset_scale_luma = r.ue()?;
    range.log2_sao_offset_scale_chroma = r.ue()?;
    Some(range)
}

#[derive(Clone, Debug)]
pub struct Pps {
    pub range: PpsRange,
    pub id: u32,
    pub sps_id: u32,
    pub dependent_slice_segments: bool,
    pub output_flag_present: bool,
    pub num_extra_slice_header_bits: u32,
    pub sign_data_hiding: bool,
    pub cabac_init_present: bool,
    pub num_ref_idx_default: [u32; 2],
    pub init_qp: i32,
    pub constrained_intra_pred: bool,
    pub transform_skip: bool,
    pub cu_qp_delta: bool,
    pub diff_cu_qp_delta_depth: u32,
    pub cb_qp_offset: i32,
    pub cr_qp_offset: i32,
    pub slice_chroma_qp_offsets_present: bool,
    pub weighted_pred: bool,
    pub weighted_bipred: bool,
    pub transquant_bypass: bool,
    pub tiles: bool,
    pub entropy_coding_sync: bool,
    pub tile_columns: u32,
    pub tile_rows: u32,
    pub uniform_spacing: bool,
    pub column_widths: Vec<u32>,
    pub row_heights: Vec<u32>,
    pub loop_filter_across_tiles: bool,
    pub loop_filter_across_slices: bool,
    pub deblocking_override_enabled: bool,
    pub deblocking_disabled: bool,
    pub beta_offset_div2: i32,
    pub tc_offset_div2: i32,
    pub scaling: Option<ScalingList>,
    pub lists_modification_present: bool,
    pub log2_parallel_merge_level: u32,
    pub slice_header_extension_present: bool,
    pub deblocking_control_present: bool,
}

impl Pps {
    pub fn tile_sizes(&self, sps: &Sps) -> (Vec<u32>, Vec<u32>) {
        let (wc, hc) = sps.ctbs();
        let split = |n: u32, total: u32, explicit: &[u32]| -> Vec<u32> {
            if self.uniform_spacing {
                (0..n)
                    .map(|i| ((i + 1) * total) / n - (i * total) / n)
                    .collect()
            } else {
                let mut out = explicit.to_vec();
                let used: u32 = out.iter().sum();
                out.push(total.saturating_sub(used));
                out
            }
        };
        (
            split(self.tile_columns, wc, &self.column_widths),
            split(self.tile_rows, hc, &self.row_heights),
        )
    }
}

pub fn parse_pps(nal: &[u8]) -> Option<Pps> {
    let raw = unescape(nal.get(2..)?);
    let mut r = BitReader::new(&raw);
    let id = r.ue()?;
    let sps_id = r.ue()?;
    let dependent_slice_segments = r.flag()?;
    let output_flag_present = r.flag()?;
    let num_extra_slice_header_bits = r.bits(3)?;
    let sign_data_hiding = r.flag()?;
    let cabac_init_present = r.flag()?;
    let l0 = r.ue()? + 1;
    let l1 = r.ue()? + 1;
    let init_qp = 26 + r.se()?;
    let constrained_intra_pred = r.flag()?;
    let transform_skip = r.flag()?;
    let cu_qp_delta = r.flag()?;
    let diff_cu_qp_delta_depth = if cu_qp_delta { r.ue()? } else { 0 };
    let cb_qp_offset = r.se()?;
    let cr_qp_offset = r.se()?;
    let slice_chroma_qp_offsets_present = r.flag()?;
    let weighted_pred = r.flag()?;
    let weighted_bipred = r.flag()?;
    let transquant_bypass = r.flag()?;
    let tiles = r.flag()?;
    let entropy_coding_sync = r.flag()?;
    let (mut tile_columns, mut tile_rows, mut uniform_spacing) = (1, 1, true);
    let mut column_widths = Vec::new();
    let mut row_heights = Vec::new();
    let mut loop_filter_across_tiles = true;
    if tiles {
        tile_columns = r.ue()? + 1;
        tile_rows = r.ue()? + 1;
        if tile_columns > 20 || tile_rows > 22 {
            return None;
        }
        uniform_spacing = r.flag()?;
        if !uniform_spacing {
            for _ in 1..tile_columns {
                column_widths.push(r.ue()? + 1);
            }
            for _ in 1..tile_rows {
                row_heights.push(r.ue()? + 1);
            }
        }
        loop_filter_across_tiles = r.flag()?;
    }
    let loop_filter_across_slices = r.flag()?;
    let (mut deblocking_override_enabled, mut deblocking_disabled) = (false, false);
    let (mut beta_offset_div2, mut tc_offset_div2) = (0, 0);
    let deblocking_control_present = r.flag()?;
    if deblocking_control_present {
        deblocking_override_enabled = r.flag()?;
        deblocking_disabled = r.flag()?;
        if !deblocking_disabled {
            beta_offset_div2 = r.se()?;
            tc_offset_div2 = r.se()?;
        }
    }
    let scaling = if r.flag()? {
        Some(parse_scaling_list(&mut r)?)
    } else {
        None
    };
    let lists_modification_present = r.flag()?;
    let log2_parallel_merge_level = r.ue()? + 2;
    let slice_header_extension_present = r.flag()?;
    let range = parse_pps_range(&mut r, transform_skip)?;
    Some(Pps {
        range,
        id,
        sps_id,
        dependent_slice_segments,
        output_flag_present,
        num_extra_slice_header_bits,
        sign_data_hiding,
        cabac_init_present,
        num_ref_idx_default: [l0, l1],
        init_qp,
        constrained_intra_pred,
        transform_skip,
        cu_qp_delta,
        diff_cu_qp_delta_depth,
        cb_qp_offset,
        cr_qp_offset,
        slice_chroma_qp_offsets_present,
        weighted_pred,
        weighted_bipred,
        transquant_bypass,
        tiles,
        entropy_coding_sync,
        tile_columns,
        tile_rows,
        uniform_spacing,
        column_widths,
        row_heights,
        loop_filter_across_tiles,
        loop_filter_across_slices,
        deblocking_override_enabled,
        deblocking_disabled,
        beta_offset_div2,
        tc_offset_div2,
        scaling,
        lists_modification_present,
        log2_parallel_merge_level,
        slice_header_extension_present,
        deblocking_control_present,
    })
}

#[derive(Clone, Debug, Default)]
pub struct Weights {
    pub luma_log2_denom: u32,
    pub delta_chroma_log2_denom: i32,
    pub delta_luma: [[i8; 15]; 2],
    pub luma_offset: [[i8; 15]; 2],
    pub delta_chroma: [[[i8; 2]; 15]; 2],
    pub chroma_offset: [[[i8; 2]; 15]; 2],
    pub delta_chroma_offset: [[[i16; 2]; 15]; 2],
}

#[derive(Clone, Debug, Default)]
pub struct LongTermEntry {
    pub poc: i32,
    pub msb_present: bool,
    pub used: bool,
}

#[derive(Clone, Debug, Default)]
pub struct SliceHeader {
    pub nal_type: u8,
    pub temporal_id: u8,
    pub first_slice: bool,
    pub no_output_of_prior_pics: bool,
    pub pps_id: u32,
    pub dependent: bool,
    pub address: u32,
    pub slice_type: u32,
    pub pic_output: bool,
    pub colour_plane_id: u32,
    pub poc_lsb: u32,
    pub st_rps: ShortTermRps,
    pub st_rps_bits: u32,
    pub long_term: Vec<LongTermEntry>,
    pub temporal_mvp: bool,
    pub sao_luma: bool,
    pub sao_chroma: bool,
    pub num_ref_idx_active: [u32; 2],
    pub list_entries: [Option<Vec<u32>>; 2],
    pub mvd_l1_zero: bool,
    pub cabac_init: bool,
    pub collocated_from_l0: bool,
    pub collocated_ref_idx: u32,
    pub weights: Option<Weights>,
    pub five_minus_max_merge_cand: u32,
    pub qp_delta: i32,
    pub cb_qp_offset: i32,
    pub cr_qp_offset: i32,
    pub cu_chroma_qp_offset_enabled: bool,
    pub deblocking_disabled: bool,
    pub beta_offset_div2: i32,
    pub tc_offset_div2: i32,
    pub loop_filter_across_slices: bool,
    pub num_entry_points: u32,
    pub data_byte_offset: u32,
    pub emulation_bytes: u32,
}

impl SliceHeader {
    pub fn num_pic_total_curr(&self) -> u32 {
        let st = self
            .st_rps
            .negative
            .iter()
            .chain(self.st_rps.positive.iter())
            .filter(|(_, u)| *u)
            .count();
        let lt = self.long_term.iter().filter(|e| e.used).count();
        (st + lt) as u32
    }
}

fn parse_weights(r: &mut BitReader, sps: &Sps, sh: &SliceHeader) -> Option<Weights> {
    let mut w = Weights {
        luma_log2_denom: r.ue()?,
        ..Default::default()
    };
    let chroma = sps.chroma_array_type() != 0;
    if chroma {
        w.delta_chroma_log2_denom = r.se()?;
    }
    let chroma_denom = w.luma_log2_denom as i32 + w.delta_chroma_log2_denom;
    if !(0..=7).contains(&chroma_denom) || w.luma_log2_denom > 7 {
        return None;
    }
    let lists = if sh.slice_type == SLICE_B { 2 } else { 1 };
    for l in 0..lists {
        let n = sh.num_ref_idx_active[l] as usize;
        let mut luma_flags = [false; 15];
        let mut chroma_flags = [false; 15];
        for f in luma_flags.iter_mut().take(n) {
            *f = r.flag()?;
        }
        if chroma {
            for f in chroma_flags.iter_mut().take(n) {
                *f = r.flag()?;
            }
        }
        for i in 0..n {
            if luma_flags[i] {
                w.delta_luma[l][i] = r.se()? as i8;
                w.luma_offset[l][i] = r.se()?.clamp(-128, 127) as i8;
            }
            if chroma_flags[i] {
                for j in 0..2 {
                    let dw = r.se()?;
                    let doff = r.se()?;
                    let weight = (1 << chroma_denom) + dw;
                    let off = (128 + doff - ((128 * weight) >> chroma_denom)).clamp(-128, 127);
                    w.delta_chroma[l][i][j] = dw as i8;
                    w.chroma_offset[l][i][j] = off as i8;
                    w.delta_chroma_offset[l][i][j] = doff as i16;
                }
            }
        }
    }
    Some(w)
}

fn escaped_offset(nal: &[u8], rbsp_bytes: usize) -> (usize, usize) {
    let mut zeros = 0;
    let mut kept = 0;
    let mut removed = 0;
    let mut i = 2;
    while i < nal.len() && kept < rbsp_bytes {
        let byte = nal[i];
        i += 1;
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            removed += 1;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        kept += 1;
    }
    (i, removed)
}

pub fn parse_slice_header(
    nal: &[u8],
    sps_of: impl Fn(u32) -> Option<Sps>,
    pps_of: impl Fn(u32) -> Option<Pps>,
    previous: Option<&SliceHeader>,
) -> Result<(SliceHeader, Sps, Pps), String> {
    if nal.len() < 3 {
        return Err("short slice NAL".into());
    }
    let kind = nal_type(nal);
    let temporal_id = (nal[1] & 7).saturating_sub(1);
    let raw = unescape(&nal[2..]);
    let mut r = BitReader::new(&raw);
    let bad = || "truncated slice header".to_string();
    let first_slice = r.flag().ok_or_else(bad)?;
    let mut no_output_of_prior_pics = false;
    if is_irap(kind) {
        no_output_of_prior_pics = r.flag().ok_or_else(bad)?;
    }
    let pps_id = r.ue().ok_or_else(bad)?;
    let pps = pps_of(pps_id).ok_or("slice refers to a missing PPS")?;
    let sps = sps_of(pps.sps_id).ok_or("slice refers to a missing SPS")?;
    let mut dependent = false;
    let mut address = 0;
    if !first_slice {
        if pps.dependent_slice_segments {
            dependent = r.flag().ok_or_else(bad)?;
        }
        let (w, h) = sps.ctbs();
        address = r.bits(ceil_log2(w * h)).ok_or_else(bad)?;
    }
    let mut sh = if dependent {
        let prev = previous.ok_or("dependent slice segment without an independent one")?;
        let mut sh = prev.clone();
        sh.first_slice = false;
        sh
    } else {
        SliceHeader {
            pic_output: true,
            collocated_from_l0: true,
            ..Default::default()
        }
    };
    sh.nal_type = kind;
    sh.temporal_id = temporal_id;
    sh.first_slice = first_slice;
    sh.no_output_of_prior_pics = no_output_of_prior_pics;
    sh.pps_id = pps_id;
    sh.dependent = dependent;
    sh.address = address;
    if !dependent {
        r.skip(pps.num_extra_slice_header_bits as usize)
            .ok_or_else(bad)?;
        sh.slice_type = r.ue().ok_or_else(bad)?;
        if sh.slice_type > SLICE_I {
            return Err("bad slice type".into());
        }
        if pps.output_flag_present {
            sh.pic_output = r.flag().ok_or_else(bad)?;
        }
        if sps.separate_colour_plane {
            sh.colour_plane_id = r.bits(2).ok_or_else(bad)?;
        }
        if !is_idr(kind) {
            sh.poc_lsb = r.bits(sps.log2_max_poc_lsb).ok_or_else(bad)?;
            let from_sps = r.flag().ok_or_else(bad)?;
            if !from_sps {
                let start = r.position();
                sh.st_rps = parse_st_rps(&mut r, sps.st_rps.len(), &sps.st_rps)
                    .ok_or("bad short term reference picture set")?;
                sh.st_rps_bits = (r.position() - start) as u32;
            } else {
                let idx = if sps.st_rps.len() > 1 {
                    r.bits(ceil_log2(sps.st_rps.len() as u32)).ok_or_else(bad)? as usize
                } else {
                    0
                };
                sh.st_rps = sps
                    .st_rps
                    .get(idx)
                    .cloned()
                    .ok_or("short term reference picture set index out of range")?;
            }
            if sps.long_term_present {
                let num_sps = if sps.lt_ref_pics.is_empty() {
                    0
                } else {
                    r.ue().ok_or_else(bad)?
                };
                let num_pics = r.ue().ok_or_else(bad)?;
                if num_sps + num_pics > 32 {
                    return Err("too many long term pictures".into());
                }
                let mut msb_cycle = 0u32;
                for i in 0..(num_sps + num_pics) {
                    let (lsb, used) = if i < num_sps {
                        let idx = if sps.lt_ref_pics.len() > 1 {
                            r.bits(ceil_log2(sps.lt_ref_pics.len() as u32))
                                .ok_or_else(bad)? as usize
                        } else {
                            0
                        };
                        *sps.lt_ref_pics.get(idx).ok_or("bad long term index")?
                    } else {
                        (
                            r.bits(sps.log2_max_poc_lsb).ok_or_else(bad)?,
                            r.flag().ok_or_else(bad)?,
                        )
                    };
                    let msb_present = r.flag().ok_or_else(bad)?;
                    if i == 0 || i == num_sps {
                        msb_cycle = 0;
                    }
                    let mut poc = lsb as i32;
                    if msb_present {
                        msb_cycle += r.ue().ok_or_else(bad)?;
                        let max_lsb = 1i32 << sps.log2_max_poc_lsb;
                        poc = -(msb_cycle as i32) * max_lsb - (sh.poc_lsb as i32 - lsb as i32);
                    }
                    sh.long_term.push(LongTermEntry {
                        poc,
                        msb_present,
                        used,
                    });
                }
            }
            if sps.temporal_mvp {
                sh.temporal_mvp = r.flag().ok_or_else(bad)?;
            }
        }
        if sps.sao {
            sh.sao_luma = r.flag().ok_or_else(bad)?;
            if sps.chroma_array_type() != 0 {
                sh.sao_chroma = r.flag().ok_or_else(bad)?;
            }
        }
        if sh.slice_type != SLICE_I {
            sh.num_ref_idx_active = pps.num_ref_idx_default;
            if r.flag().ok_or_else(bad)? {
                sh.num_ref_idx_active[0] = r.ue().ok_or_else(bad)? + 1;
                if sh.slice_type == SLICE_B {
                    sh.num_ref_idx_active[1] = r.ue().ok_or_else(bad)? + 1;
                }
            }
            if sh.slice_type != SLICE_B {
                sh.num_ref_idx_active[1] = 0;
            }
            if sh.num_ref_idx_active[0] > 15 || sh.num_ref_idx_active[1] > 15 {
                return Err("too many active references".into());
            }
            let total = sh.num_pic_total_curr();
            if pps.lists_modification_present && total > 1 {
                let bits = ceil_log2(total);
                let lists = if sh.slice_type == SLICE_B { 2 } else { 1 };
                for l in 0..lists {
                    if r.flag().ok_or_else(bad)? {
                        let mut entries = Vec::new();
                        for _ in 0..sh.num_ref_idx_active[l] {
                            entries.push(r.bits(bits).ok_or_else(bad)?);
                        }
                        sh.list_entries[l] = Some(entries);
                    }
                }
            }
            if sh.slice_type == SLICE_B {
                sh.mvd_l1_zero = r.flag().ok_or_else(bad)?;
            }
            if pps.cabac_init_present {
                sh.cabac_init = r.flag().ok_or_else(bad)?;
            }
            if sh.temporal_mvp {
                if sh.slice_type == SLICE_B {
                    sh.collocated_from_l0 = r.flag().ok_or_else(bad)?;
                }
                let n = sh.num_ref_idx_active[usize::from(!sh.collocated_from_l0)];
                if n > 1 {
                    sh.collocated_ref_idx = r.ue().ok_or_else(bad)?;
                }
            }
            if (pps.weighted_pred && sh.slice_type == SLICE_P)
                || (pps.weighted_bipred && sh.slice_type == SLICE_B)
            {
                sh.weights =
                    Some(parse_weights(&mut r, &sps, &sh).ok_or("bad prediction weight table")?);
            }
            sh.five_minus_max_merge_cand = r.ue().ok_or_else(bad)?;
        }
        sh.qp_delta = r.se().ok_or_else(bad)?;
        if pps.slice_chroma_qp_offsets_present {
            sh.cb_qp_offset = r.se().ok_or_else(bad)?;
            sh.cr_qp_offset = r.se().ok_or_else(bad)?;
        }
        if pps.range.chroma_qp_offset_list_enabled {
            sh.cu_chroma_qp_offset_enabled = r.flag().ok_or_else(bad)?;
        }
        let override_flag = pps.deblocking_override_enabled && r.flag().ok_or_else(bad)?;
        sh.deblocking_disabled = pps.deblocking_disabled;
        sh.beta_offset_div2 = pps.beta_offset_div2;
        sh.tc_offset_div2 = pps.tc_offset_div2;
        if override_flag {
            sh.deblocking_disabled = r.flag().ok_or_else(bad)?;
            if !sh.deblocking_disabled {
                sh.beta_offset_div2 = r.se().ok_or_else(bad)?;
                sh.tc_offset_div2 = r.se().ok_or_else(bad)?;
            }
        }
        sh.loop_filter_across_slices = pps.loop_filter_across_slices;
        if pps.loop_filter_across_slices
            && (sh.sao_luma || sh.sao_chroma || !sh.deblocking_disabled)
        {
            sh.loop_filter_across_slices = r.flag().ok_or_else(bad)?;
        }
    }
    sh.num_entry_points = 0;
    if pps.tiles || pps.entropy_coding_sync {
        sh.num_entry_points = r.ue().ok_or_else(bad)?;
        if sh.num_entry_points > 440 {
            return Err("too many entry points".into());
        }
        if sh.num_entry_points > 0 {
            let len = r.ue().ok_or_else(bad)? + 1;
            if len > 32 {
                return Err("bad entry point offset length".into());
            }
            r.skip((len * sh.num_entry_points) as usize)
                .ok_or_else(bad)?;
        }
    }
    if pps.slice_header_extension_present {
        let len = r.ue().ok_or_else(bad)?;
        r.skip(len as usize * 8).ok_or_else(bad)?;
    }
    if r.bit().ok_or_else(bad)? != 1 {
        return Err("bad slice header alignment".into());
    }
    let rbsp_bytes = r.position().div_ceil(8);
    let (_, removed) = escaped_offset(nal, rbsp_bytes);
    sh.data_byte_offset = 2 + rbsp_bytes as u32;
    sh.emulation_bytes = removed as u32;
    Ok((sh, sps, pps))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::bits::split_annex_b;
    use std::collections::HashMap;

    const STREAM: &[u8] = include_bytes!("../../tests/fixtures/hevc_b.h265");

    #[test]
    fn diagonal_scan_matches_the_spec() {
        assert_eq!(
            diagonal_scan(4),
            vec![0, 4, 1, 8, 5, 2, 12, 9, 6, 3, 13, 10, 7, 14, 11, 15]
        );
    }

    #[test]
    fn inter_rps_derives_from_the_previous_set() {
        let base = ShortTermRps {
            negative: vec![(-1, true), (-3, true)],
            positive: vec![(2, true)],
        };
        let mut w = crate::parse::bits::BitWriter::new();
        w.bit(true);
        w.ue(0);
        w.bit(true);
        w.ue(0);
        for _ in 0..4 {
            w.bit(true);
        }
        w.trailing();
        let bytes = w.into_bytes();
        let mut r = BitReader::new(&bytes);
        let set = parse_st_rps(&mut r, 1, std::slice::from_ref(&base)).unwrap();
        assert_eq!(set.negative, vec![(-1, true), (-2, true), (-4, true)]);
        assert_eq!(set.positive, vec![(1, true)]);
    }

    #[test]
    fn fixture_headers_parse() {
        let mut sps = HashMap::new();
        let mut pps = HashMap::new();
        let mut slices = 0;
        let mut b_slices = 0;
        let mut prev: Option<SliceHeader> = None;
        for nal in split_annex_b(STREAM) {
            match nal_type(nal) {
                NAL_SPS => {
                    let s = parse_sps(nal).unwrap();
                    sps.insert(s.id, s);
                }
                NAL_PPS => {
                    let p = parse_pps(nal).unwrap();
                    pps.insert(p.id, p);
                }
                0..=21 => {
                    let (sh, s, _) = parse_slice_header(
                        nal,
                        |id| sps.get(&id).cloned(),
                        |id| pps.get(&id).cloned(),
                        prev.as_ref(),
                    )
                    .unwrap();
                    assert!((sh.data_byte_offset as usize) < nal.len());
                    assert!(sh.num_pic_total_curr() <= s.max_dec_pic_buffering);
                    slices += 1;
                    b_slices += usize::from(sh.slice_type == SLICE_B);
                    prev = Some(sh);
                }
                _ => {}
            }
        }
        let s = sps.values().next().unwrap();
        assert_eq!(s.chroma_format_idc, 1);
        assert_eq!(s.bit_depth_luma, 8);
        let (w, h) = s.display_size();
        assert_eq!(slices * (w * h * 3 / 2) as usize, 2_764_800);
        assert!(b_slices > 0);
    }
}
