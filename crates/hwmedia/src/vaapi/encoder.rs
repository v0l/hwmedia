use std::collections::VecDeque;
use std::sync::Arc;

use crate::{
    Chunk, Error, Event, FlushId, FrameData, Instance, Layer, PixelFormat, RateControl, Result,
    SubmitError, VideoEncoderConfig, VideoEncoderInput, VideoFrame,
};

use super::bits::{escape, BitWriter};
use super::caps::*;
use super::ffi::*;
use super::probe::Device;
use super::structs::*;
use super::va::{align16, check, Config, Context, MappedImage, Surface, SurfacePool, NV12};

const OUTPUT_CAP: usize = 8;
const CODED_BUFFER_MARGIN: usize = 1 << 16;

const SLICE_TYPE_P: u8 = 0;
const SLICE_TYPE_I: u8 = 2;
const PACKED_SEQUENCE: u32 = 1;
const PACKED_PICTURE: u32 = 2;
const PACKED_SLICE: u32 = 3;

pub struct H264Encoder {
    dev: Arc<Device>,
    cfg: VideoEncoderConfig,
    _config: Config,
    ctx: Context,
    pool: Arc<SurfacePool>,
    input: Arc<Surface>,
    recon: [Option<Arc<Surface>>; 2],
    current: usize,
    level_idc: u8,
    sps: Vec<u8>,
    pps: Vec<u8>,
    frame_num: u32,
    idr_count: u32,
    frames_since_idr: u32,
    intra_period: u32,
    has_reference: bool,
    events: VecDeque<Event<Chunk>>,
    queued: usize,
    next_flush: u64,
    failed: Option<Error>,
    closed: bool,
    packed_headers: bool,
    qp: u32,
    sent_rate: bool,
}

pub fn encode_profile(profile: Option<u32>) -> (i32, u8) {
    match profile {
        Some(66) => (PROFILE_H264_CONSTRAINED_BASELINE, 66),
        Some(77) => (PROFILE_H264_MAIN, 77),
        _ => (PROFILE_H264_HIGH, 100),
    }
}

fn level_for(width: u32, height: u32, fps: f64, bitrate: u32) -> u8 {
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

pub fn build_sps(
    profile_idc: u8,
    level_idc: u8,
    width: u32,
    height: u32,
    fps: Option<(u32, u32)>,
) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.bits(profile_idc as u32, 8);
    let constraints = if profile_idc == 66 { 0xC0 } else { 0 };
    w.bits(constraints, 8);
    w.bits(level_idc as u32, 8);
    w.ue(0);
    if profile_idc >= 100 {
        w.ue(1);
        w.ue(0);
        w.ue(0);
        w.bit(false);
        w.bit(false);
    }
    w.ue(4);
    w.ue(0);
    w.ue(4);
    w.ue(1);
    w.bit(false);
    w.ue(width.div_ceil(16) - 1);
    w.ue(height.div_ceil(16) - 1);
    w.bit(true);
    w.bit(true);
    let crop_right = (align16(width) - width) / 2;
    let crop_bottom = (align16(height) - height) / 2;
    if crop_right != 0 || crop_bottom != 0 {
        w.bit(true);
        w.ue(0);
        w.ue(crop_right);
        w.ue(0);
        w.ue(crop_bottom);
    } else {
        w.bit(false);
    }
    match fps {
        Some((num, den)) => {
            w.bit(true);
            w.bit(false);
            w.bit(false);
            w.bit(false);
            w.bit(false);
            w.bit(true);
            w.bits(den, 32);
            w.bits(num * 2, 32);
            w.bit(true);
            w.bit(false);
            w.bit(false);
            w.bit(false);
            w.bit(true);
            w.bit(true);
            w.ue(0);
            w.ue(0);
            w.ue(16);
            w.ue(16);
            w.ue(0);
            w.ue(1);
        }
        None => w.bit(false),
    }
    w.trailing();
    nal(0x67, w)
}

pub fn build_pps(qp: u32) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.ue(0);
    w.ue(0);
    w.bit(false);
    w.bit(false);
    w.ue(0);
    w.ue(0);
    w.ue(0);
    w.bit(false);
    w.bits(0, 2);
    w.se(qp as i32 - 26);
    w.se(0);
    w.se(0);
    w.bit(true);
    w.bit(false);
    w.bit(false);
    w.trailing();
    nal(0x68, w)
}

fn nal(header: u8, writer: BitWriter) -> Vec<u8> {
    let mut out = vec![0, 0, 0, 1, header];
    out.extend_from_slice(&escape(&writer.into_bytes()));
    out
}

impl H264Encoder {
    pub fn open(dev: &Arc<Device>, cfg: VideoEncoderConfig) -> Result<Self> {
        let (va_profile, profile_idc) = encode_profile(cfg.profile);
        let entrypoint = if dev
            .entrypoints(va_profile)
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
        let packed = dev.config_attribute(va_profile, entrypoint, ATTRIB_ENC_PACKED_HEADERS);
        let want = PACKED_ALL_NEEDED;
        if packed & want != want {
            return Err(Error::unsupported(
                Layer::Capability,
                "the driver does not take packed H.264 headers",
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
                value: want,
            },
        ];
        let config = Config::new(dev, va_profile, entrypoint, &mut attribs)?;
        let coded_w = align16(cfg.width);
        let coded_h = align16(cfg.height);
        let pool = SurfacePool::new(dev, NV12, coded_w, coded_h, 4)?;
        let mut ids = pool.ids();
        let ctx = Context::new(dev, &config, coded_w, coded_h, &mut ids)?;
        let input = pool.take().expect("fresh pool");
        let fps = f64::from(cfg.frame_rate_num) / f64::from(cfg.frame_rate_den);
        let level_idc = cfg
            .level
            .map(|l| l as u8)
            .unwrap_or_else(|| level_for(cfg.width, cfg.height, fps, cfg.bitrate_bps));
        let qp = 26;
        let sps = build_sps(
            profile_idc,
            level_idc,
            cfg.width,
            cfg.height,
            Some((cfg.frame_rate_num, cfg.frame_rate_den)),
        );
        let pps = build_pps(qp);
        Ok(H264Encoder {
            dev: dev.clone(),
            intra_period: cfg.key_interval.unwrap_or(0),
            cfg,
            _config: config,
            ctx,
            pool,
            input,
            recon: [None, None],
            current: 0,
            level_idc,
            sps,
            pps,
            frame_num: 0,
            idr_count: 0,
            frames_since_idr: 0,
            has_reference: false,
            events: VecDeque::new(),
            queued: 0,
            next_flush: 1,
            failed: None,
            closed: false,
            packed_headers: true,
            qp,
            sent_rate: false,
        })
    }

    fn upload(&self, frame: &VideoFrame) -> Result<()> {
        upload_nv12(
            &self.dev,
            self.input.id,
            self.cfg.width,
            self.cfg.height,
            (align16(self.cfg.width), align16(self.cfg.height)),
            frame,
        )
    }
}

pub fn upload_nv12(
    dev: &Arc<Device>,
    target: VaSurfaceId,
    width: u32,
    height: u32,
    coded: (u32, u32),
    frame: &VideoFrame,
) -> Result<()> {
    {
        let FrameData::Cpu { format, planes } = &frame.data else {
            return Err(Error::unsupported(
                Layer::Backend,
                "the VA-API encoder takes CPU NV12 frames only",
            ));
        };
        if *format != PixelFormat::Nv12 {
            return Err(Error::unsupported(
                Layer::Backend,
                "the VA-API encoder takes NV12 frames only",
            ));
        }
        if frame.width != width || frame.height != height {
            return Err(Error::invalid_config(format!(
                "frame is {}x{} but the encoder is {}x{}",
                frame.width, frame.height, width, height
            )));
        }
        let (w, h) = (frame.width as usize, frame.height as usize);
        let chroma_w = w.div_ceil(2) * 2;
        let chroma_h = h.div_ceil(2);
        let (luma, luma_stride, chroma, chroma_stride) = match planes.as_slice() {
            [one] => {
                let stride = one.stride;
                let split = stride * h;
                if one.data.len() < split + stride * chroma_h {
                    return Err(Error::invalid_config("NV12 plane is too small"));
                }
                (&one.data[..split], stride, &one.data[split..], stride)
            }
            [y, uv] => (&y.data[..], y.stride, &uv.data[..], uv.stride),
            _ => return Err(Error::invalid_config("NV12 needs one or two planes")),
        };
        if luma.len() < luma_stride * h || chroma.len() < chroma_stride * chroma_h {
            return Err(Error::invalid_config("NV12 plane is too small"));
        }
        let (coded_w, coded_h) = (coded.0 as usize, coded.1 as usize);
        let mut image = MappedImage::create(dev, NV12, coded_w as u32, coded_h as u32)?;
        let pitch = image.image.pitches[0] as usize;
        let uv_pitch = image.image.pitches[1] as usize;
        let uv_offset = image.image.offsets[1] as usize;
        {
            let out = image.bytes_mut();
            for row in 0..coded_h {
                let src_row = row.min(h - 1);
                let src = &luma[src_row * luma_stride..src_row * luma_stride + w];
                let dst = &mut out[row * pitch..row * pitch + coded_w];
                dst[..w].copy_from_slice(src);
                for px in dst[w..].iter_mut() {
                    *px = src[w - 1];
                }
            }
            for row in 0..coded_h / 2 {
                let src_row = row.min(chroma_h - 1);
                let src = &chroma[src_row * chroma_stride..src_row * chroma_stride + chroma_w];
                let dst =
                    &mut out[uv_offset + row * uv_pitch..uv_offset + row * uv_pitch + coded_w];
                let copy = chroma_w.min(coded_w);
                dst[..copy].copy_from_slice(&src[..copy]);
                for pair in 0..(coded_w - copy) / 2 {
                    dst[copy + pair * 2] = src[chroma_w - 2];
                    dst[copy + pair * 2 + 1] = src[chroma_w - 1];
                }
            }
        }
        let status = unsafe {
            (dev.va.put_image)(
                dev.display,
                target,
                image.image.image_id,
                0,
                0,
                coded_w as u32,
                coded_h as u32,
                0,
                0,
                coded_w as u32,
                coded_h as u32,
            )
        };
        check(dev, status, "vaPutImage")
    }
}

impl H264Encoder {
    fn encode(&mut self, input: &VideoEncoderInput) -> Result<Chunk> {
        self.upload(&input.frame)?;
        let force_key = input.key_frame || !self.has_reference;
        let periodic = self.intra_period != 0 && self.frames_since_idr >= self.intra_period;
        let idr = force_key || periodic;
        if idr {
            if self.idr_count > 0 {
                self.idr_count = (self.idr_count + 1) & 0xffff;
            } else {
                self.idr_count = 1;
            }
            self.frame_num = 0;
            self.frames_since_idr = 0;
        }
        let recon = self
            .pool
            .take()
            .ok_or_else(|| Error::resource_limit("no free reconstruction surface"))?;
        let previous = self.recon[self.current].clone();
        let poc = (2 * self.frames_since_idr) as i32;
        let mb_w = align16(self.cfg.width) / 16;
        let mb_h = align16(self.cfg.height) / 16;
        let coded_size = (mb_w * mb_h * 384) as usize + CODED_BUFFER_MARGIN;
        let coded = self.ctx.empty_buffer(BUFFER_ENC_CODED, coded_size)?;
        let mut buffers: Vec<VaBufferId> = Vec::new();
        let mut result = self.render(
            idr,
            &recon,
            previous.as_ref(),
            poc,
            coded,
            mb_w * mb_h,
            &mut buffers,
        );
        let mut data = Vec::new();
        if result.is_ok() {
            result = self
                .ctx
                .sync(recon.id)
                .and_then(|_| self.read_coded(coded, &mut data));
        }
        for b in &buffers {
            self.ctx.destroy_buffer(*b);
        }
        self.ctx.destroy_buffer(coded);
        result?;
        let mut out = Vec::new();
        out.extend_from_slice(&data);
        let next = 1 - self.current;
        self.recon[next] = Some(recon);
        self.current = next;
        self.has_reference = true;
        self.frame_num = (self.frame_num + 1) & 0xff;
        self.frames_since_idr += 1;
        let mut chunk = Chunk::new(out, input.frame.pts_us, idr);
        chunk.duration_us = input.frame.duration_us;
        Ok(chunk)
    }

    #[allow(clippy::too_many_arguments)]
    fn render(
        &mut self,
        idr: bool,
        recon: &Arc<Surface>,
        previous: Option<&Arc<Surface>>,
        poc: i32,
        coded: VaBufferId,
        mbs: u32,
        buffers: &mut Vec<VaBufferId>,
    ) -> Result<()> {
        let width_mbs = align16(self.cfg.width) / 16;
        let height_mbs = align16(self.cfg.height) / 16;
        let ctx = &self.ctx;
        if idr || !self.sent_rate {
            let mut seq: EncSequenceH264 = zeroed();
            seq.seq_parameter_set_id = 0;
            seq.level_idc = self.level_idc;
            seq.intra_period = self.intra_period;
            seq.intra_idr_period = self.intra_period;
            seq.ip_period = 1;
            seq.bits_per_second = self.cfg.bitrate_bps;
            seq.max_num_ref_frames = 1;
            seq.picture_width_in_mbs = width_mbs as u16;
            seq.picture_height_in_mbs = height_mbs as u16;
            seq.seq_fields = 1 | (1 << 2) | (1 << 5) | (4 << 6) | (4 << 12);
            let crop_right = (align16(self.cfg.width) - self.cfg.width) / 2;
            let crop_bottom = (align16(self.cfg.height) - self.cfg.height) / 2;
            if crop_right != 0 || crop_bottom != 0 {
                seq.frame_cropping_flag = 1;
                seq.frame_crop_right_offset = crop_right;
                seq.frame_crop_bottom_offset = crop_bottom;
            }
            seq.vui_parameters_present_flag = 1;
            seq.vui_fields = 1 << 1;
            seq.num_units_in_tick = self.cfg.frame_rate_den;
            seq.time_scale = self.cfg.frame_rate_num * 2;
            buffers.push(ctx.buffer(BUFFER_ENC_SEQUENCE, &seq)?);
            self.push_rate_control(buffers)?;
            self.sent_rate = true;
        }
        let ctx = &self.ctx;
        let mut pic: EncPictureH264 = zeroed();
        pic.curr_pic = PictureH264::new(recon.id, self.frame_num, PICTURE_H264_SHORT_TERM, poc);
        pic.reference_frames = [PictureH264::invalid(); 16];
        if let (false, Some(prev)) = (idr, previous) {
            let prev_frame_num = self.frame_num.wrapping_sub(1) & 0xff;
            let prev_poc = poc - 2;
            pic.reference_frames[0] =
                PictureH264::new(prev.id, prev_frame_num, PICTURE_H264_SHORT_TERM, prev_poc);
        }
        pic.coded_buf = coded;
        pic.pic_parameter_set_id = 0;
        pic.seq_parameter_set_id = 0;
        pic.frame_num = self.frame_num as u16;
        pic.pic_init_qp = self.qp as u8;
        pic.pic_fields = u32::from(idr) | (1 << 1) | (1 << 9);
        buffers.push(ctx.buffer(BUFFER_ENC_PICTURE, &pic)?);

        if self.packed_headers {
            if idr {
                self.push_packed(
                    buffers,
                    PACKED_SEQUENCE,
                    &self.sps.clone(),
                    8 * self.sps.len() as u32,
                    true,
                )?;
                self.push_packed(
                    buffers,
                    PACKED_PICTURE,
                    &self.pps.clone(),
                    8 * self.pps.len() as u32,
                    true,
                )?;
            }
            let (header, bits) = self.slice_header(idr, poc);
            self.push_packed(buffers, PACKED_SLICE, &header, bits, false)?;
        }

        let mut slice: EncSliceH264 = zeroed();
        slice.macroblock_address = 0;
        slice.num_macroblocks = mbs;
        slice.macroblock_info = VA_INVALID_ID;
        slice.slice_type = if idr { SLICE_TYPE_I } else { SLICE_TYPE_P };
        slice.pic_parameter_set_id = 0;
        slice.idr_pic_id = (self.idr_count & 0xffff) as u16;
        slice.pic_order_cnt_lsb = (poc & 0xff) as u16;
        slice.ref_pic_list0 = [PictureH264::invalid(); 32];
        slice.ref_pic_list1 = [PictureH264::invalid(); 32];
        if let (false, Some(prev)) = (idr, previous) {
            let prev_frame_num = self.frame_num.wrapping_sub(1) & 0xff;
            slice.ref_pic_list0[0] =
                PictureH264::new(prev.id, prev_frame_num, PICTURE_H264_SHORT_TERM, poc - 2);
        }
        slice.disable_deblocking_filter_idc = 0;
        buffers.push(ctx.buffer(BUFFER_ENC_SLICE, &slice)?);
        ctx.picture(self.input.id, buffers)
    }

    fn push_rate_control(&self, buffers: &mut Vec<VaBufferId>) -> Result<()> {
        push_rate_control(&self.ctx, &self.cfg, self.qp, buffers)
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

    fn slice_header(&self, idr: bool, poc: i32) -> (Vec<u8>, u32) {
        let mut w = BitWriter::new();
        w.ue(0);
        w.ue(if idr { 7 } else { 5 });
        w.ue(0);
        w.bits(self.frame_num, 8);
        if idr {
            w.ue(self.idr_count & 0xffff);
        }
        w.bits((poc & 0xff) as u32, 8);
        if !idr {
            w.bit(false);
            w.bit(false);
        }
        if idr {
            w.bit(false);
            w.bit(false);
        } else {
            w.bit(false);
        }
        w.se(0);
        w.ue(0);
        w.se(0);
        w.se(0);
        let header = if idr { 0x65 } else { 0x61 };
        let mut out = vec![0, 0, 0, 1, header];
        let bits = w.bit_length() + 40;
        out.extend_from_slice(&w.into_bytes());
        (out, bits)
    }

    fn read_coded(&self, coded: VaBufferId, out: &mut Vec<u8>) -> Result<()> {
        read_coded(&self.dev, coded, out)
    }
}

pub fn push_rate_control(
    ctx: &Context,
    cfg: &VideoEncoderConfig,
    qp: u32,
    buffers: &mut Vec<VaBufferId>,
) -> Result<()> {
    let mut rc: MiscRateControl = zeroed();
    rc.bits_per_second = cfg.bitrate_bps;
    rc.target_percentage = match cfg.rate_control {
        RateControl::Vbr => 66,
        _ => 100,
    };
    rc.window_size = 1000;
    rc.initial_qp = qp;
    rc.min_qp = 10;
    rc.max_qp = 51;
    let bytes = misc_buffer(MISC_RATE_CONTROL, &rc);
    buffers.push(ctx.buffer_slice(BUFFER_ENC_MISC, &bytes)?);
    let fr = MiscFrameRate {
        framerate: cfg.frame_rate_num | (cfg.frame_rate_den << 16),
        flags: 0,
        reserved: [0; PADDING_LOW],
    };
    let bytes = misc_buffer(MISC_FRAME_RATE, &fr);
    buffers.push(ctx.buffer_slice(BUFFER_ENC_MISC, &bytes)?);
    let hrd = MiscHrd {
        initial_buffer_fullness: cfg.bitrate_bps,
        buffer_size: cfg.bitrate_bps * 2,
        reserved: [0; PADDING_LOW],
    };
    let bytes = misc_buffer(MISC_HRD, &hrd);
    buffers.push(ctx.buffer_slice(BUFFER_ENC_MISC, &bytes)?);
    Ok(())
}

pub fn read_coded(dev: &Device, coded: VaBufferId, out: &mut Vec<u8>) -> Result<()> {
    {
        let mut ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let status = unsafe { (dev.va.map_buffer)(dev.display, coded, &mut ptr) };
        check(dev, status, "vaMapBuffer coded")?;
        let mut segment = ptr as *const CodedSegment;
        while !segment.is_null() {
            let s = unsafe { &*segment };
            let bytes = unsafe { std::slice::from_raw_parts(s.buf as *const u8, s.size as usize) };
            out.extend_from_slice(bytes);
            segment = s.next as *const CodedSegment;
        }
        unsafe { (dev.va.unmap_buffer)(dev.display, coded) };
        Ok(())
    }
}

const PACKED_ALL_NEEDED: u32 = 0x1 | 0x2 | 0x4;

impl Instance for H264Encoder {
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
        self.has_reference = false;
        self.recon = [None, None];
        self.frame_num = 0;
        self.frames_since_idr = 0;
        Ok(())
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.events.clear();
        self.recon = [None, None];
    }
}

impl Drop for H264Encoder {
    fn drop(&mut self) {
        self.close();
    }
}
