use std::collections::{HashMap, VecDeque};
use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::Arc;

use crate::{
    Chunk, ColorSpace, DmaBufPlane, Error, Event, FlushId, FrameData, Instance, Layer, Matrix,
    NativeFrame, NativeKind, OutputFormat, OutputPreference, Packaging, PixelFormat, Plane, Range,
    Result, SideData, SubmitError, VideoDecoderConfig, VideoFrame,
};

use super::bits::{split_annex_b, split_length_prefixed};
use super::ffi::*;
use super::h264::*;
use super::probe::Device;
use super::structs::*;
use super::va::{align16, check, Config, Context, MappedImage, Surface, SurfacePool, NV12};

const OUTPUT_CAP: usize = 8;
const SPARE_SURFACES: usize = OUTPUT_CAP + 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Marking {
    Unused,
    Short,
    Long(u32),
}

struct DpbFrame {
    surface: Arc<Surface>,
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

#[derive(Clone, Copy)]
struct RefEntry {
    surface: u32,
    pic_num: i32,
    poc: i32,
    long: Option<u32>,
    frame_num: u32,
}

struct DmaOwner {
    _surface: Arc<Surface>,
    _fds: Vec<OwnedFd>,
}

pub struct H264Decoder {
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
    prev_poc_msb: i32,
    prev_poc_lsb: i32,
    prev_frame_num: u32,
    prev_frame_num_offset: i32,
    max_long_idx: Option<u32>,
    reorder: usize,
    dpb_size: usize,
    display: (u32, u32),
    color: ColorSpace,
}

impl H264Decoder {
    pub fn open(dev: &Arc<Device>, cfg: VideoDecoderConfig) -> Result<Self> {
        if let OutputPreference::Cpu(format) = cfg.output {
            if format != PixelFormat::Nv12 {
                return Err(Error::unsupported(
                    Layer::Backend,
                    "the VA-API decoder gives CPU frames as NV12 only",
                ));
            }
        }
        let mut attribs = [ConfigAttrib {
            kind: ATTRIB_RT_FORMAT,
            value: 1,
        }];
        let profile = decode_profile(cfg.profile);
        let config = Config::new(dev, profile, 1, &mut attribs)?;
        let mut decoder = H264Decoder {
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
            prev_poc_msb: 0,
            prev_poc_lsb: 0,
            prev_frame_num: 0,
            prev_frame_num_offset: 0,
            max_long_idx: None,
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
                }
            }
            Some(NAL_PPS) => {
                let known = self.sps.clone();
                if let Some(pps) = parse_pps(nal, |id| known.get(&id).cloned()) {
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

    fn ensure_context(&mut self, sps: &Sps) -> Result<()> {
        let (w, h) = sps.coded_size();
        let key = (w, h, sps.dpb_frames());
        if self.active == Some(key) {
            return Ok(());
        }
        if (sps.chroma_format_idc != 1) || sps.bit_depth_luma != 8 || sps.bit_depth_chroma != 8 {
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
        self.ctx = None;
        self.pool = None;
        let count = sps.dpb_frames() as usize + 1 + SPARE_SURFACES;
        let pool = SurfacePool::new(&self.dev, NV12, w, h, count)?;
        let mut ids = pool.ids();
        let mut ctx = Context::new(&self.dev, &self.config, w, h, &mut ids)?;
        ctx.deadline = self.cfg.sync_timeout.unwrap_or(ctx.deadline);
        self.ctx = Some(ctx);
        self.pool = Some(pool);
        self.active = Some(key);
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

    fn ref_entries(&self) -> Vec<RefEntry> {
        self.dpb
            .iter()
            .filter_map(|f| match f.marking {
                Marking::Unused => None,
                Marking::Short => Some(RefEntry {
                    surface: f.surface.id,
                    pic_num: f.wrap,
                    poc: f.poc,
                    long: None,
                    frame_num: f.frame_num,
                }),
                Marking::Long(idx) => Some(RefEntry {
                    surface: f.surface.id,
                    pic_num: idx as i32,
                    poc: f.poc,
                    long: Some(idx),
                    frame_num: idx,
                }),
            })
            .collect()
    }

    fn ref_lists(&self, sh: &SliceHeader, sps: &Sps, cur_poc: i32) -> [Vec<Option<RefEntry>>; 2] {
        let entries = self.ref_entries();
        let mut short: Vec<RefEntry> = entries
            .iter()
            .filter(|e| e.long.is_none())
            .copied()
            .collect();
        let mut long: Vec<RefEntry> = entries
            .iter()
            .filter(|e| e.long.is_some())
            .copied()
            .collect();
        long.sort_by_key(|e| e.pic_num);
        let mut lists: [Vec<RefEntry>; 2] = [Vec::new(), Vec::new()];
        if sh.slice_type == SLICE_P {
            short.sort_by_key(|e| std::cmp::Reverse(e.pic_num));
            lists[0] = short.iter().chain(long.iter()).copied().collect();
        } else if sh.slice_type == SLICE_B {
            let mut before: Vec<RefEntry> =
                short.iter().filter(|e| e.poc < cur_poc).copied().collect();
            let mut after: Vec<RefEntry> =
                short.iter().filter(|e| e.poc >= cur_poc).copied().collect();
            before.sort_by_key(|e| std::cmp::Reverse(e.poc));
            after.sort_by_key(|e| e.poc);
            lists[0] = before
                .iter()
                .chain(after.iter())
                .chain(long.iter())
                .copied()
                .collect();
            lists[1] = after
                .iter()
                .chain(before.iter())
                .chain(long.iter())
                .copied()
                .collect();
            if lists[1].len() > 1
                && lists[0].iter().map(|e| e.surface).collect::<Vec<_>>()
                    == lists[1].iter().map(|e| e.surface).collect::<Vec<_>>()
            {
                lists[1].swap(0, 1);
            }
        }
        let max_pic_num = sps.max_frame_num() as i32;
        let cur_pic_num = sh.frame_num as i32;
        let mut out: [Vec<Option<RefEntry>>; 2] = [Vec::new(), Vec::new()];
        for l in 0..2 {
            let active = sh.num_ref_idx_active[l] as usize;
            let mut list: Vec<Option<RefEntry>> = lists[l].iter().copied().map(Some).collect();
            list.truncate(active.max(1));
            while list.len() < active + 1 {
                list.push(None);
            }
            let mut pred = cur_pic_num;
            let mut index = 0usize;
            for &(idc, value) in &sh.modifications[l] {
                let target = if idc < 2 {
                    let diff = value as i32 + 1;
                    if idc == 0 {
                        pred -= diff;
                        if pred < 0 {
                            pred += max_pic_num;
                        }
                    } else {
                        pred += diff;
                        if pred >= max_pic_num {
                            pred -= max_pic_num;
                        }
                    }
                    let pic_num = if pred > cur_pic_num {
                        pred - max_pic_num
                    } else {
                        pred
                    };
                    entries
                        .iter()
                        .find(|e| e.long.is_none() && e.pic_num == pic_num)
                        .copied()
                } else {
                    entries.iter().find(|e| e.long == Some(value)).copied()
                };
                let Some(target) = target else { continue };
                if index >= list.len() {
                    break;
                }
                list.insert(index, Some(target));
                index += 1;
                let mut k = index;
                while k < list.len() {
                    let same = list[k]
                        .map(|e| e.surface == target.surface)
                        .unwrap_or(false);
                    if same {
                        list.remove(k);
                        break;
                    }
                    k += 1;
                }
            }
            list.truncate(active);
            out[l] = list;
        }
        out
    }

    fn decode_picture(
        &mut self,
        slices: &[(SliceHeader, &[u8])],
        sps: &Sps,
        pps: &Pps,
        chunk: &Chunk,
    ) -> Result<()> {
        let first = &slices[0].0;
        self.ensure_context(sps)?;
        if first.idr {
            if first.no_output_of_prior_pics {
                for f in &mut self.dpb {
                    f.waiting = false;
                }
            }
            self.bump_all();
            self.dpb.clear();
            self.max_long_idx = None;
        } else if self.dpb.is_empty() && self.need_key_recovery() {
            return Err(Error::invalid_state(
                "the stream has no decodable start: no IDR picture before a delta picture",
            ));
        }
        self.reorder = sps.reorder_depth(self.cfg.low_latency) as usize;
        let poc = self.frame_poc(sps, first);
        self.update_wraps(first.frame_num, sps.max_frame_num());
        let pool = self.pool.clone().expect("context exists");
        let surface = pool
            .take()
            .ok_or_else(|| Error::resource_limit("no free decode surface"))?;

        let mut buffers: Vec<VaBufferId> = Vec::new();
        let result = self.render(slices, sps, pps, poc, &surface, &mut buffers);
        let ctx = self.ctx.as_ref().expect("context exists");
        for b in &buffers {
            ctx.destroy_buffer(*b);
        }
        result?;

        let max_frame_num = sps.max_frame_num();
        let mut marking = Marking::Unused;
        let mut cur_frame_num = first.frame_num;
        let mut cur_poc = poc;
        if first.nal_ref_idc != 0 {
            marking = Marking::Short;
            if first.idr {
                if first.long_term_reference {
                    marking = Marking::Long(0);
                    self.max_long_idx = Some(0);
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
                            self.max_long_idx = m.a.checked_sub(1);
                            for f in &mut self.dpb {
                                if let Marking::Long(i) = f.marking {
                                    if m.a == 0 || i > m.a - 1 {
                                        f.marking = Marking::Unused;
                                    }
                                }
                            }
                        }
                        5 => {
                            cleared = true;
                            self.max_long_idx = None;
                        }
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
        let _ = max_frame_num;
        self.dpb
            .retain(|f| f.marking != Marking::Unused || f.waiting);
        self.dpb.push(DpbFrame {
            surface,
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

    fn need_key_recovery(&self) -> bool {
        self.active.is_some()
            && self.dpb.is_empty()
            && self.prev_frame_num == 0
            && !self.has_decoded()
    }

    fn has_decoded(&self) -> bool {
        self.queued_outputs > 0 || !self.dpb.is_empty()
    }

    fn render(
        &self,
        slices: &[(SliceHeader, &[u8])],
        sps: &Sps,
        pps: &Pps,
        poc: i32,
        surface: &Arc<Surface>,
        buffers: &mut Vec<VaBufferId>,
    ) -> Result<()> {
        let ctx = self.ctx.as_ref().expect("context exists");
        let first = &slices[0].0;
        let mut pic: PictureParameterH264 = zeroed();
        pic.curr_pic = PictureH264::new(surface.id, first.frame_num, 0, poc);
        pic.reference_frames = [PictureH264::invalid(); 16];
        for (i, e) in self.ref_entries().iter().take(16).enumerate() {
            let flags = if e.long.is_some() {
                PICTURE_H264_LONG_TERM
            } else {
                PICTURE_H264_SHORT_TERM
            };
            let frame = self
                .dpb
                .iter()
                .find(|f| f.surface.id == e.surface)
                .expect("reference is in the dpb");
            let idx = e.long.unwrap_or(e.frame_num);
            pic.reference_frames[i] = PictureH264::new(e.surface, idx, flags, frame.poc);
        }
        pic.picture_width_in_mbs_minus1 = (sps.width_mbs - 1) as u16;
        pic.picture_height_in_mbs_minus1 = (sps.height_mbs() - 1) as u16;
        pic.num_ref_frames = sps.max_num_ref_frames as u8;
        let min_bipred = u32::from(sps.level_idc >= 31);
        pic.seq_fields = (sps.chroma_format_idc & 3)
            | (u32::from(sps.gaps_allowed) << 3)
            | (u32::from(sps.frame_mbs_only) << 4)
            | (u32::from(sps.mbaff) << 5)
            | (u32::from(sps.direct_8x8_inference) << 6)
            | (min_bipred << 7)
            | ((sps.log2_max_frame_num - 4) << 8)
            | (sps.poc_type << 12)
            | (sps.log2_max_poc_lsb.saturating_sub(4) << 14)
            | (u32::from(sps.delta_pic_order_always_zero) << 18);
        pic.pic_init_qp_minus26 = (pps.pic_init_qp - 26) as i8;
        pic.pic_init_qs_minus26 = (pps.pic_init_qs - 26) as i8;
        pic.chroma_qp_index_offset = pps.chroma_qp_index_offset as i8;
        pic.second_chroma_qp_index_offset = pps.second_chroma_qp_index_offset as i8;
        pic.pic_fields = u32::from(pps.entropy_coding)
            | (u32::from(pps.weighted_pred) << 1)
            | (pps.weighted_bipred_idc << 2)
            | (u32::from(pps.transform_8x8_mode) << 4)
            | (u32::from(pps.constrained_intra_pred) << 6)
            | (u32::from(pps.bottom_field_pic_order_present) << 7)
            | (u32::from(pps.deblocking_filter_control_present) << 8)
            | (u32::from(pps.redundant_pic_cnt_present) << 9)
            | (u32::from(first.nal_ref_idc != 0) << 10);
        pic.frame_num = first.frame_num as u16;
        buffers.push(ctx.buffer(BUFFER_PICTURE_PARAMETER, &pic)?);

        let m = matrices(sps, pps);
        let iq = IqMatrixH264 {
            scaling_list_4x4: m.l4,
            scaling_list_8x8: m.l8,
            reserved: [0; PADDING_LOW],
        };
        buffers.push(ctx.buffer(BUFFER_IQ_MATRIX, &iq)?);

        for (sh, nal) in slices {
            let lists = self.ref_lists(sh, sps, poc);
            let mut sp: SliceParameterH264 = zeroed();
            sp.slice_data_size = nal.len() as u32;
            sp.slice_data_offset = 0;
            sp.slice_data_flag = 0;
            sp.slice_data_bit_offset = (sh.header_bits + 8) as u16;
            sp.first_mb_in_slice = sh.first_mb as u16;
            sp.slice_type = sh.slice_type;
            sp.direct_spatial_mv_pred_flag = u8::from(sh.direct_spatial_mv_pred);
            sp.num_ref_idx_l0_active_minus1 = sh.num_ref_idx_active[0].saturating_sub(1) as u8;
            sp.num_ref_idx_l1_active_minus1 = sh.num_ref_idx_active[1].saturating_sub(1) as u8;
            sp.cabac_init_idc = sh.cabac_init_idc as u8;
            sp.slice_qp_delta = sh.slice_qp_delta as i8;
            sp.disable_deblocking_filter_idc = sh.disable_deblocking_filter_idc as u8;
            sp.slice_alpha_c0_offset_div2 = sh.alpha_c0_offset_div2 as i8;
            sp.slice_beta_offset_div2 = sh.beta_offset_div2 as i8;
            sp.ref_pic_list0 = [PictureH264::invalid(); 32];
            sp.ref_pic_list1 = [PictureH264::invalid(); 32];
            for (l, target) in [&mut sp.ref_pic_list0, &mut sp.ref_pic_list1]
                .into_iter()
                .enumerate()
            {
                for (i, entry) in lists[l].iter().take(32).enumerate() {
                    if let Some(e) = entry {
                        let flags = if e.long.is_some() {
                            PICTURE_H264_LONG_TERM
                        } else {
                            PICTURE_H264_SHORT_TERM
                        };
                        let idx = e.long.unwrap_or(e.frame_num);
                        target[i] = PictureH264::new(e.surface, idx, flags, e.poc);
                    }
                }
            }
            if let Some(w) = &sh.weights {
                sp.luma_log2_weight_denom = w.luma_log2_denom as u8;
                sp.chroma_log2_weight_denom = w.chroma_log2_denom as u8;
                sp.luma_weight_l0_flag = u8::from(w.luma_flag[0]);
                sp.luma_weight_l0 = w.luma[0];
                sp.luma_offset_l0 = w.luma_offset[0];
                sp.chroma_weight_l0_flag = u8::from(w.chroma_flag[0]);
                sp.chroma_weight_l0 = w.chroma[0];
                sp.chroma_offset_l0 = w.chroma_offset[0];
                sp.luma_weight_l1_flag = u8::from(w.luma_flag[1]);
                sp.luma_weight_l1 = w.luma[1];
                sp.luma_offset_l1 = w.luma_offset[1];
                sp.chroma_weight_l1_flag = u8::from(w.chroma_flag[1]);
                sp.chroma_weight_l1 = w.chroma[1];
                sp.chroma_offset_l1 = w.chroma_offset[1];
            }
            buffers.push(ctx.buffer(BUFFER_SLICE_PARAMETER, &sp)?);
            buffers.push(ctx.buffer_slice(BUFFER_SLICE_DATA, nal)?);
        }
        ctx.picture(surface.id, buffers)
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
        let surface = frame.surface.clone();
        let (pts, duration, size, color) = (frame.pts, frame.duration, frame.size, frame.color);
        if frame.marking == Marking::Unused {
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

pub fn read_back(dev: &Arc<Device>, surface: &Arc<Surface>, size: (u32, u32)) -> Result<FrameData> {
    {
        let coded_w = surface.pool.width;
        let coded_h = surface.pool.height;
        let format = surface.pool.format;
        let image = MappedImage::create(dev, format, coded_w, coded_h)?;
        let status = unsafe {
            (dev.va.get_image)(
                dev.display,
                surface.id,
                0,
                0,
                coded_w,
                coded_h,
                image.image.image_id,
            )
        };
        check(dev, status, "vaGetImage")?;
        let bytes = image.bytes();
        let (w, h) = (size.0 as usize, size.1 as usize);
        let pitch = image.image.pitches[0] as usize;
        let uv_pitch = image.image.pitches[1] as usize;
        let uv_offset = image.image.offsets[1] as usize;
        let line = w * format.bytes_per_sample;
        let mut out = Vec::with_capacity(line * h * 3 / 2);
        for row in 0..h {
            out.extend_from_slice(&bytes[row * pitch..row * pitch + line]);
        }
        let chroma_w = w.div_ceil(2) * 2 * format.bytes_per_sample;
        for row in 0..h.div_ceil(2) {
            let start = uv_offset + row * uv_pitch;
            out.extend_from_slice(&bytes[start..start + chroma_w]);
        }
        Ok(FrameData::Cpu {
            format: format.pixel,
            planes: vec![Plane {
                data: out,
                stride: line,
            }],
        })
    }
}

fn decode_profile(profile: Option<u32>) -> i32 {
    match profile {
        Some(66) => super::caps::PROFILE_H264_CONSTRAINED_BASELINE,
        Some(77) => super::caps::PROFILE_H264_MAIN,
        _ => super::caps::PROFILE_H264_HIGH,
    }
}

pub fn export_dma(dev: &Arc<Device>, surface: &Arc<Surface>) -> Result<NativeFrame> {
    let mut desc: DrmPrimeDescriptor = unsafe { std::mem::zeroed() };
    let mut status = export_surface(dev, surface, EXPORT_COMPOSED_LAYERS, &mut desc);
    if status != VA_STATUS_SUCCESS {
        desc = unsafe { std::mem::zeroed() };
        status = export_surface(dev, surface, EXPORT_SEPARATE_LAYERS, &mut desc);
    }
    check(dev, status, "vaExportSurfaceHandle")?;
    let objects = desc.num_objects as usize;
    let fds: Vec<OwnedFd> = (0..objects)
        .map(|i| unsafe { OwnedFd::from_raw_fd(desc.objects[i].fd) })
        .collect();
    let first = desc.layers[0];
    let modifier = desc.objects[first.object_index[0] as usize].modifier;
    let planes = (0..desc.num_layers as usize)
        .flat_map(|l| {
            let layer = desc.layers[l];
            (0..layer.num_planes as usize).map(move |p| (layer, p))
        })
        .map(|(layer, p)| DmaBufPlane {
            fd: raw_fd(&fds[layer.object_index[p] as usize]),
            offset: layer.offset[p],
            stride: layer.pitch[p],
        })
        .collect();
    Ok(NativeFrame {
        kind: NativeKind::DmaBuf,
        handle: surface.id as usize,
        drm_fourcc: desc.fourcc,
        drm_modifier: modifier,
        device: Some(dev.identity.clone()),
        dma_planes: planes,
        owner: Some(Arc::new(DmaOwner {
            _surface: surface.clone(),
            _fds: fds,
        })),
    })
}

fn export_surface(
    dev: &Arc<Device>,
    surface: &Arc<Surface>,
    layout: u32,
    desc: &mut DrmPrimeDescriptor,
) -> i32 {
    unsafe {
        (dev.va.export_surface)(
            dev.display,
            surface.id,
            EXPORT_MEM_TYPE_DRM_PRIME_2,
            EXPORT_READ_ONLY | layout,
            desc as *mut DrmPrimeDescriptor as *mut std::ffi::c_void,
        )
    }
}

fn raw_fd(fd: &OwnedFd) -> i32 {
    std::os::fd::AsRawFd::as_raw_fd(fd)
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
        self.prev_poc_msb = 0;
        self.prev_poc_lsb = 0;
        self.prev_frame_num = 0;
        self.prev_frame_num_offset = 0;
        self.max_long_idx = None;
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

impl Drop for H264Decoder {
    fn drop(&mut self) {
        self.close();
    }
}

#[allow(dead_code)]
fn aligned(value: u32) -> u32 {
    align16(value)
}
