use std::collections::VecDeque;
use std::sync::Arc;

use crate::{
    Chunk, Error, Event, FlushId, Instance, Layer, RateControl, Result, SubmitError,
    VideoEncoderConfig, VideoEncoderInput,
};

use super::bits::{escape, BitWriter};
use super::caps::*;
use super::encoder::{push_rate_control, read_coded, upload_nv12};
use super::ffi::*;
use super::hevc::{SLICE_B, SLICE_I};
use super::probe::Device;
use super::structs::*;
use super::va::{Config, Context, Surface, SurfacePool, NV12};

const OUTPUT_CAP: usize = 8;
const CODED_BUFFER_MARGIN: usize = 1 << 16;
const PACKED_SEQUENCE: u32 = 1;
const PACKED_PICTURE: u32 = 2;
const PACKED_SLICE: u32 = 3;
const PACKED_NEEDED: u32 = 0x1 | 0x2 | 0x4;
const LOG2_CTB: u32 = 6;
const LOG2_MIN_CB: u32 = 3;
const LOG2_MIN_TB: u32 = 2;
const LOG2_MAX_TB: u32 = 5;
const TH_DEPTH: u32 = 2;
const LOG2_POC_LSB: u32 = 8;
const NAL_TRAIL_R: u8 = 1;
const NAL_IDR_W_RADL: u8 = 19;

pub struct HevcEncoder {
    dev: Arc<Device>,
    cfg: VideoEncoderConfig,
    _config: Config,
    ctx: Context,
    pool: Arc<SurfacePool>,
    input: Arc<Surface>,
    reference: Option<(Arc<Surface>, i32)>,
    coded: (u32, u32),
    level_idc: u8,
    headers: Vec<u8>,
    pps: Vec<u8>,
    frames_since_idr: u32,
    intra_period: u32,
    events: VecDeque<Event<Chunk>>,
    queued: usize,
    next_flush: u64,
    failed: Option<Error>,
    closed: bool,
    qp: u32,
    sent_rate: bool,
}

pub fn level_for(width: u32, height: u32, fps: f64) -> u8 {
    let size = f64::from(width) * f64::from(height);
    let rate = size * fps;
    let table: [(u8, f64, f64); 13] = [
        (30, 36864.0, 552960.0),
        (60, 122880.0, 3686400.0),
        (63, 245760.0, 7372800.0),
        (90, 552960.0, 16588800.0),
        (93, 983040.0, 33177600.0),
        (120, 2228224.0, 66846720.0),
        (123, 2228224.0, 133693440.0),
        (150, 8912896.0, 267386880.0),
        (153, 8912896.0, 534773760.0),
        (156, 8912896.0, 1069547520.0),
        (180, 35651584.0, 1069547520.0),
        (183, 35651584.0, 2139095040.0),
        (186, 35651584.0, 4278190080.0),
    ];
    for (level, max_size, max_rate) in table {
        if size <= max_size && rate <= max_rate {
            return level;
        }
    }
    186
}

fn profile_tier_level(w: &mut BitWriter, level_idc: u8) {
    w.bits(0, 2);
    w.bit(false);
    w.bits(1, 5);
    w.bits(0x6000_0000, 32);
    w.bit(true);
    w.bit(false);
    w.bit(false);
    w.bit(true);
    w.bits(0, 32);
    w.bits(0, 12);
    w.bits(u32::from(level_idc), 8);
}

fn nal(kind: u8, writer: BitWriter) -> Vec<u8> {
    let mut out = vec![0, 0, 0, 1, kind << 1, 1];
    out.extend_from_slice(&escape(&writer.into_bytes()));
    out
}

pub fn build_vps(level_idc: u8) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.bits(0, 4);
    w.bit(true);
    w.bit(true);
    w.bits(0, 6);
    w.bits(0, 3);
    w.bit(true);
    w.bits(0xffff, 16);
    profile_tier_level(&mut w, level_idc);
    w.bit(false);
    w.ue(1);
    w.ue(0);
    w.ue(0);
    w.bits(0, 6);
    w.ue(0);
    w.bit(false);
    w.bit(false);
    w.trailing();
    nal(32, w)
}

fn align_ctb(value: u32) -> u32 {
    let ctb = 1 << LOG2_CTB;
    value.div_ceil(ctb) * ctb
}

pub fn build_sps(level_idc: u8, width: u32, height: u32) -> Vec<u8> {
    let (cw, ch) = (align_ctb(width), align_ctb(height));
    let mut w = BitWriter::new();
    w.bits(0, 4);
    w.bits(0, 3);
    w.bit(true);
    profile_tier_level(&mut w, level_idc);
    w.ue(0);
    w.ue(1);
    w.ue(cw);
    w.ue(ch);
    if cw != width || ch != height {
        w.bit(true);
        w.ue(0);
        w.ue((cw - width) / 2);
        w.ue(0);
        w.ue((ch - height) / 2);
    } else {
        w.bit(false);
    }
    w.ue(0);
    w.ue(0);
    w.ue(LOG2_POC_LSB - 4);
    w.bit(false);
    w.ue(1);
    w.ue(0);
    w.ue(0);
    w.ue(LOG2_MIN_CB - 3);
    w.ue(LOG2_CTB - LOG2_MIN_CB);
    w.ue(LOG2_MIN_TB - 2);
    w.ue(LOG2_MAX_TB - LOG2_MIN_TB);
    w.ue(TH_DEPTH);
    w.ue(TH_DEPTH);
    w.bit(false);
    w.bit(true);
    w.bit(false);
    w.bit(false);
    w.ue(1);
    w.ue(1);
    w.ue(0);
    w.ue(0);
    w.bit(true);
    w.bit(false);
    w.bit(false);
    w.bit(false);
    w.bit(false);
    w.bit(false);
    w.trailing();
    nal(33, w)
}

pub fn build_pps(qp: u32) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.ue(0);
    w.ue(0);
    w.bit(false);
    w.bit(false);
    w.bits(0, 3);
    w.bit(false);
    w.bit(false);
    w.ue(0);
    w.ue(0);
    w.se(qp as i32 - 26);
    w.bit(false);
    w.bit(false);
    w.bit(true);
    w.ue(LOG2_CTB - LOG2_MIN_CB);
    w.se(0);
    w.se(0);
    w.bit(false);
    w.bit(false);
    w.bit(false);
    w.bit(false);
    w.bit(false);
    w.bit(false);
    w.bit(false);
    w.bit(false);
    w.bit(false);
    w.bit(false);
    w.ue(0);
    w.bit(false);
    w.bit(false);
    w.trailing();
    nal(34, w)
}

pub fn slice_header(idr: bool, poc: i32) -> (Vec<u8>, u32) {
    let mut w = BitWriter::new();
    w.bit(true);
    if idr {
        w.bit(false);
    }
    w.ue(0);
    w.ue(if idr { SLICE_I } else { SLICE_B });
    if !idr {
        w.bits((poc as u32) & ((1 << LOG2_POC_LSB) - 1), LOG2_POC_LSB);
        w.bit(true);
        w.bit(false);
        w.bit(false);
    }
    if !idr {
        w.ue(0);
    }
    w.se(0);
    w.trailing();
    let kind = if idr { NAL_IDR_W_RADL } else { NAL_TRAIL_R };
    let mut out = vec![0, 0, 0, 1, kind << 1, 1];
    let bits = w.bit_length() + 48;
    out.extend_from_slice(&w.into_bytes());
    (out, bits)
}

impl HevcEncoder {
    pub fn open(dev: &Arc<Device>, cfg: VideoEncoderConfig) -> Result<Self> {
        if matches!(cfg.profile, Some(p) if p != 1) {
            return Err(Error::unsupported(
                Layer::Capability,
                "only HEVC Main is encoded through VA-API",
            ));
        }
        let entrypoint = if dev
            .entrypoints(PROFILE_HEVC_MAIN)
            .contains(&ENTRYPOINT_ENC_SLICE_LP)
        {
            ENTRYPOINT_ENC_SLICE_LP
        } else {
            ENTRYPOINT_ENC_SLICE
        };
        let rc_value = match cfg.rate_control {
            RateControl::Cbr => RC_CBR,
            RateControl::Vbr => RC_VBR,
            RateControl::ConstantQuality => RC_CQP,
        };
        let packed = dev.config_attribute(PROFILE_HEVC_MAIN, entrypoint, ATTRIB_ENC_PACKED_HEADERS);
        if packed & PACKED_NEEDED != PACKED_NEEDED {
            return Err(Error::unsupported(
                Layer::Capability,
                "the driver does not take packed HEVC headers",
            ));
        }
        let mut attribs = [
            ConfigAttrib {
                kind: ATTRIB_RT_FORMAT,
                value: RT_YUV420,
            },
            ConfigAttrib {
                kind: ATTRIB_RATE_CONTROL,
                value: rc_value,
            },
            ConfigAttrib {
                kind: ATTRIB_ENC_PACKED_HEADERS,
                value: PACKED_NEEDED,
            },
        ];
        let config = Config::new(dev, PROFILE_HEVC_MAIN, entrypoint, &mut attribs)?;
        let coded = (align_ctb(cfg.width), align_ctb(cfg.height));
        let pool = SurfacePool::new(dev, NV12, coded.0, coded.1, 4)?;
        let mut ids = pool.ids();
        let ctx = Context::new(dev, &config, coded.0, coded.1, &mut ids)?;
        let input = pool.take().expect("fresh pool");
        let fps = f64::from(cfg.frame_rate_num) / f64::from(cfg.frame_rate_den.max(1));
        let level_idc = cfg
            .level
            .map(|l| l as u8)
            .unwrap_or_else(|| level_for(cfg.width, cfg.height, fps));
        let qp = 26;
        let mut headers = build_vps(level_idc);
        headers.extend_from_slice(&build_sps(level_idc, cfg.width, cfg.height));
        Ok(HevcEncoder {
            dev: dev.clone(),
            intra_period: cfg.key_interval.unwrap_or(0),
            cfg,
            _config: config,
            ctx,
            pool,
            input,
            reference: None,
            coded,
            level_idc,
            headers,
            pps: build_pps(qp),
            frames_since_idr: 0,
            events: VecDeque::new(),
            queued: 0,
            next_flush: 1,
            failed: None,
            closed: false,
            qp,
            sent_rate: false,
        })
    }

    fn ctbs(&self) -> u32 {
        let ctb = 1 << LOG2_CTB;
        self.coded.0.div_ceil(ctb) * self.coded.1.div_ceil(ctb)
    }

    fn encode(&mut self, input: &VideoEncoderInput) -> Result<Chunk> {
        upload_nv12(
            &self.dev,
            self.input.id,
            self.cfg.width,
            self.cfg.height,
            self.coded,
            &input.frame,
        )?;
        let periodic = self.intra_period != 0 && self.frames_since_idr >= self.intra_period;
        let idr = input.key_frame || self.reference.is_none() || periodic;
        if idr {
            self.frames_since_idr = 0;
        }
        let poc = self.frames_since_idr as i32;
        let recon = self
            .pool
            .take()
            .ok_or_else(|| Error::resource_limit("no free reconstruction surface"))?;
        let previous = if idr { None } else { self.reference.clone() };
        let coded_size = (self.coded.0 * self.coded.1 * 3 / 2) as usize + CODED_BUFFER_MARGIN;
        let coded = self.ctx.empty_buffer(BUFFER_ENC_CODED, coded_size)?;
        let mut buffers: Vec<VaBufferId> = Vec::new();
        let mut result = self.render(idr, &recon, previous.as_ref(), poc, coded, &mut buffers);
        let mut data = Vec::new();
        if result.is_ok() {
            result = self
                .ctx
                .sync(recon.id)
                .and_then(|_| read_coded(&self.dev, coded, &mut data));
        }
        for b in &buffers {
            self.ctx.destroy_buffer(*b);
        }
        self.ctx.destroy_buffer(coded);
        result?;
        self.reference = Some((recon, poc));
        self.frames_since_idr += 1;
        let mut chunk = Chunk::new(data, input.frame.pts_us, idr);
        chunk.duration_us = input.frame.duration_us;
        Ok(chunk)
    }

    fn render(
        &mut self,
        idr: bool,
        recon: &Arc<Surface>,
        previous: Option<&(Arc<Surface>, i32)>,
        poc: i32,
        coded: VaBufferId,
        buffers: &mut Vec<VaBufferId>,
    ) -> Result<()> {
        if idr || !self.sent_rate {
            let mut seq: EncSequenceHevc = zeroed();
            seq.general_profile_idc = 1;
            seq.general_level_idc = self.level_idc;
            seq.intra_period = self.intra_period;
            seq.intra_idr_period = self.intra_period;
            seq.ip_period = 1;
            seq.bits_per_second = self.cfg.bitrate_bps;
            seq.pic_width_in_luma_samples = self.coded.0 as u16;
            seq.pic_height_in_luma_samples = self.coded.1 as u16;
            seq.seq_fields = 1 | (1 << 11) | (1 << 16);
            seq.log2_min_luma_coding_block_size_minus3 = (LOG2_MIN_CB - 3) as u8;
            seq.log2_diff_max_min_luma_coding_block_size = (LOG2_CTB - LOG2_MIN_CB) as u8;
            seq.log2_min_transform_block_size_minus2 = (LOG2_MIN_TB - 2) as u8;
            seq.log2_diff_max_min_transform_block_size = (LOG2_MAX_TB - LOG2_MIN_TB) as u8;
            seq.max_transform_hierarchy_depth_inter = TH_DEPTH as u8;
            seq.max_transform_hierarchy_depth_intra = TH_DEPTH as u8;
            buffers.push(self.ctx.buffer(BUFFER_ENC_SEQUENCE, &seq)?);
            push_rate_control(&self.ctx, &self.cfg, self.qp, buffers)?;
            self.sent_rate = true;
        }
        let mut pic: EncPictureHevc = zeroed();
        pic.decoded_curr_pic = PictureHevc::new(recon.id, poc, 0);
        pic.reference_frames = [PictureHevc::invalid(); 15];
        if let Some((surface, ref_poc)) = previous {
            pic.reference_frames[0] = PictureHevc::new(surface.id, *ref_poc, 0);
        }
        pic.diff_cu_qp_delta_depth = (LOG2_CTB - LOG2_MIN_CB) as u8;
        pic.coded_buf = coded;
        pic.collocated_ref_pic_index = 0xff;
        pic.pic_init_qp = self.qp as u8;
        pic.nal_unit_type = if idr { NAL_IDR_W_RADL } else { NAL_TRAIL_R };
        let coding_type = if idr { 1 } else { 3 };
        pic.pic_fields = u32::from(idr) | (coding_type << 1) | (1 << 4) | (1 << 9);
        buffers.push(self.ctx.buffer(BUFFER_ENC_PICTURE, &pic)?);

        if idr {
            let headers = self.headers.clone();
            self.push_packed(
                buffers,
                PACKED_SEQUENCE,
                &headers,
                8 * headers.len() as u32,
                true,
            )?;
            let pps = self.pps.clone();
            self.push_packed(buffers, PACKED_PICTURE, &pps, 8 * pps.len() as u32, true)?;
        }
        let (header, bits) = slice_header(idr, poc);
        self.push_packed(buffers, PACKED_SLICE, &header, bits, false)?;

        let mut slice: EncSliceHevc = zeroed();
        slice.num_ctu_in_slice = self.ctbs();
        slice.slice_type = if idr { SLICE_I } else { SLICE_B } as u8;
        slice.ref_pic_list0 = [PictureHevc::invalid(); 15];
        slice.ref_pic_list1 = [PictureHevc::invalid(); 15];
        if let Some((surface, ref_poc)) = previous {
            slice.ref_pic_list0[0] = PictureHevc::new(surface.id, *ref_poc, 0);
            slice.ref_pic_list1[0] = PictureHevc::new(surface.id, *ref_poc, 0);
        }
        slice.max_num_merge_cand = 5;
        slice.slice_fields = 1;
        buffers.push(self.ctx.buffer(BUFFER_ENC_SLICE, &slice)?);
        self.ctx.picture(self.input.id, buffers)
    }

    fn push_packed(
        &self,
        buffers: &mut Vec<VaBufferId>,
        kind: u32,
        data: &[u8],
        bit_length: u32,
        escaped: bool,
    ) -> Result<()> {
        let param = PackedHeaderParameter {
            kind,
            bit_length,
            has_emulation_bytes: u8::from(escaped),
            reserved: [0; PADDING_LOW],
        };
        buffers.push(
            self.ctx
                .buffer(BUFFER_ENC_PACKED_HEADER_PARAMETER, &param)?,
        );
        buffers.push(self.ctx.buffer_slice(BUFFER_ENC_PACKED_HEADER_DATA, data)?);
        Ok(())
    }
}

impl Instance for HevcEncoder {
    type Input = VideoEncoderInput;
    type Output = Chunk;

    fn submit(
        &mut self,
        input: VideoEncoderInput,
    ) -> std::result::Result<(), SubmitError<VideoEncoderInput>> {
        if self.closed {
            return Err(SubmitError::Failed(
                Error::invalid_state("the encoder is closed"),
                input,
            ));
        }
        if let Some(e) = &self.failed {
            return Err(SubmitError::Failed(e.clone(), input));
        }
        if self.queued >= OUTPUT_CAP {
            return Err(SubmitError::Full(input));
        }
        match self.encode(&input) {
            Ok(chunk) => {
                self.events.push_back(Event::Output(chunk));
                self.queued += 1;
                Ok(())
            }
            Err(e) if e.layer == Layer::Api || e.layer == Layer::Backend => {
                Err(SubmitError::Failed(e, input))
            }
            Err(e) => {
                self.failed = Some(e.clone());
                self.events.push_back(Event::Error(e));
                Ok(())
            }
        }
    }

    fn poll(&mut self) -> Option<Event<Chunk>> {
        if self.closed {
            return None;
        }
        let event = self.events.pop_front()?;
        if matches!(event, Event::Output(_)) {
            self.queued = self.queued.saturating_sub(1);
        }
        Some(event)
    }

    fn flush(&mut self) -> Result<FlushId> {
        if self.closed {
            return Err(Error::invalid_state("the encoder is closed"));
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
            return Err(Error::invalid_state("the encoder is closed"));
        }
        self.events.clear();
        self.queued = 0;
        self.failed = None;
        self.reference = None;
        self.frames_since_idr = 0;
        Ok(())
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.events.clear();
        self.reference = None;
    }
}

impl Drop for HevcEncoder {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vaapi::hevc::{nal_type, parse_pps, parse_slice_header, parse_sps};

    #[test]
    fn sps_display_size_matches_the_requested_picture() {
        for (width, height) in [
            (16u32, 16u32),
            (192, 160),
            (330, 250),
            (336, 256),
            (384, 384),
            (1920, 1080),
            (1280, 720),
        ] {
            let sps_nal = build_sps(93, width, height);
            let sps = parse_sps(&sps_nal[4..]).unwrap();
            assert_eq!(
                sps.display_size(),
                (width, height),
                "sps {width}x{height} codes {}x{}",
                sps.width,
                sps.height
            );
            assert_eq!(sps.width, align_ctb(width));
            assert_eq!(sps.height, align_ctb(height));
            let ctb = 1 << LOG2_CTB;
            assert_eq!(sps.width % ctb, 0);
            assert_eq!(sps.height % ctb, 0);
            let crop_right = sps.conf_win[1];
            let crop_bottom = sps.conf_win[3];
            assert_eq!(sps.width - 2 * crop_right, width);
            assert_eq!(sps.height - 2 * crop_bottom, height);
        }
    }

    #[test]
    fn written_headers_parse_back() {
        let sps_nal = build_sps(93, 330, 250);
        let pps_nal = build_pps(30);
        let sps = parse_sps(&sps_nal[4..]).unwrap();
        let pps = parse_pps(&pps_nal[4..]).unwrap();
        assert_eq!(sps.display_size(), (330, 250));
        assert_eq!(sps.ctb_log2(), LOG2_CTB);
        assert_eq!(sps.st_rps.len(), 1);
        assert!(sps.amp);
        assert_eq!(pps.init_qp, 30);
        assert!(pps.cu_qp_delta);
        assert_eq!(pps.diff_cu_qp_delta_depth, LOG2_CTB - LOG2_MIN_CB);
        for (idr, poc) in [(true, 0), (false, 3)] {
            let (header, bits) = slice_header(idr, poc);
            assert_eq!(bits as usize, header.len() * 8);
            let (sh, _, _) = parse_slice_header(
                &header[4..],
                |_| Some(sps.clone()),
                |_| Some(pps.clone()),
                None,
            )
            .unwrap_or_else(|e| panic!("idr {idr}: {e}"));
            assert_eq!(nal_type(&header[4..]), if idr { 19 } else { 1 });
            assert_eq!(sh.poc_lsb, if idr { 0 } else { 3 });
            assert_eq!(sh.num_pic_total_curr(), u32::from(!idr));
        }
        assert_eq!(nal_type(&build_vps(93)[4..]), 32);
    }
}
