use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Instant;

use crate::parse::bits::split_annex_b;
use crate::parse::colour::Colour;
use crate::parse::{h264, hevc};
use crate::picture_size::{H264_SPS, HEVC_SPS};
use crate::{
    Chunk, ColorSpace, Error, Event, FlushId, FrameData, Instance, Layer, OutputFormat,
    OutputPreference, Packaging, PixelFormat, Plane, Result, SubmitError, VideoDecoderConfig,
    VideoFrame,
};

use crate::v4l2::device::{Device, Mapped, EAGAIN, EPIPE};
use crate::v4l2::lease::{dma_frame, DmaExport, Pool};
use crate::v4l2::probe::h264_profile_of_menu;
use crate::v4l2::sys::*;
use crate::v4l2::watchdog::Watchdog;

const DRM_FORMAT_MOD_LINEAR: u64 = 0;
pub(super) const OUTPUT_BUFFERS: u32 = 4;
const OUTPUT_BUFFER_BYTES: u32 = 2 * 1024 * 1024;
const EXTRA_CAPTURE_BUFFERS: u32 = 4;
const ALWAYS_SENDS_SOURCE_CHANGE: &str = "bcm2835-codec";
const PLACEHOLDER_SIZE: (u32, u32) = (32, 32);

struct OutputBuffer {
    map: Mapped,
    free: bool,
}

struct CaptureBuffer {
    maps: Vec<Mapped>,
    leased: bool,
}

#[derive(Clone, Copy)]
struct CaptureLayout {
    format: u32,
    planes: usize,
    stride: [u32; 2],
    padded_height: u32,
    crop: Rect,
}

pub struct V4l2Decoder {
    dev: Device,
    path: String,
    config: VideoDecoderConfig,
    pixel_format: u32,
    outputs: Vec<OutputBuffer>,
    captures: Vec<CaptureBuffer>,
    layout: Option<CaptureLayout>,
    events: VecDeque<Event<VideoFrame>>,
    next_flush: u64,
    flushing: Option<FlushId>,
    need_key: bool,
    need_more_sent: bool,
    queued: usize,
    failed: Option<Error>,
    closed: bool,
    capture_on: bool,
    output_on: bool,
    native: bool,
    pool: Arc<Pool>,
    limits: Limits,
    base_color: ColorSpace,
    color: ColorSpace,
    announced: Option<(u32, u32, ColorSpace)>,
    watchdog: Watchdog,
}

fn pixel_format_of(codec: &crate::Codec) -> Option<u32> {
    use crate::Codec;
    match codec {
        Codec::H264 => Some(PIX_H264),
        Codec::Hevc => Some(PIX_HEVC),
        Codec::Vp8 => Some(PIX_VP8),
        Codec::Vp9 => Some(PIX_VP9),
        Codec::Av1 => Some(PIX_AV1),
        _ => None,
    }
}

impl V4l2Decoder {
    pub fn open(path: &str, cfg: &VideoDecoderConfig) -> Result<Self> {
        if let OutputPreference::Cpu(format) = cfg.output {
            if format != PixelFormat::Nv12 {
                return Err(Error::unsupported(
                    Layer::Backend,
                    "the V4L2 decoder gives CPU frames as NV12 only",
                ));
            }
        }
        if cfg.packaging != Packaging::AnnexB {
            return Err(Error::unsupported(
                Layer::Backend,
                "the V4L2 decoder takes Annex B input only",
            ));
        }
        let pixel_format = pixel_format_of(&cfg.codec).ok_or_else(|| {
            Error::unsupported(Layer::Backend, format!("no V4L2 format for {}", cfg.codec))
        })?;
        let dev = Device::open(path)?;
        let mut h264_profiles: Vec<u32> = dev
            .menu_items(CID_H264_PROFILE)
            .into_iter()
            .filter_map(h264_profile_of_menu)
            .collect();
        h264_profiles.dedup();
        let limits = Limits {
            max_size: dev.size_range(pixel_format).1,
            h264_profiles,
        };
        let mut me = Self {
            native: cfg.output == OutputPreference::Native,
            pool: Pool::new(0),
            limits,
            base_color: cfg.color,
            color: cfg.color,
            announced: None,
            watchdog: Watchdog::new(Instant::now()),
            dev,
            path: path.to_string(),
            config: cfg.clone(),
            pixel_format,
            outputs: Vec::new(),
            captures: Vec::new(),
            layout: None,
            events: VecDeque::new(),
            next_flush: 1,
            flushing: None,
            need_key: true,
            need_more_sent: false,
            queued: 0,
            failed: None,
            closed: false,
            capture_on: false,
            output_on: false,
        };
        let wait_for_source_change = me.dev.driver_name() == ALWAYS_SENDS_SOURCE_CHANGE;
        let (width, height) = if wait_for_source_change {
            PLACEHOLDER_SIZE
        } else {
            (cfg.width, cfg.height)
        };
        me.setup_output(width, height)?;
        if !wait_for_source_change && me.setup_capture().is_err() {
            me.captures.clear();
            me.capture_on = false;
            me.layout = None;
            me.events.clear();
        }
        Ok(me)
    }

    fn setup_output(&mut self, width: u32, height: u32) -> Result<()> {
        let mut fmt: Format = zeroed();
        fmt.kind = BUF_TYPE_OUTPUT_MPLANE;
        unsafe {
            fmt.fmt.pix_mp.width = width;
            fmt.fmt.pix_mp.height = height;
            fmt.fmt.pix_mp.pixelformat = self.pixel_format;
            fmt.fmt.pix_mp.num_planes = 1;
            fmt.fmt.pix_mp.plane_fmt[0].sizeimage = OUTPUT_BUFFER_BYTES;
        }
        self.dev
            .check("VIDIOC_S_FMT (output)", VIDIOC_S_FMT, &mut fmt)?;
        let granted = unsafe { fmt.fmt.pix_mp.pixelformat };
        if granted != self.pixel_format {
            return Err(self.dev.unsupported("did not accept the requested codec"));
        }
        let size = unsafe { fmt.fmt.pix_mp.plane_fmt[0].sizeimage }.max(OUTPUT_BUFFER_BYTES);
        let _ = size;
        for kind in [EVENT_SOURCE_CHANGE, EVENT_EOS] {
            let mut sub: SubscribeEvent = zeroed();
            sub.kind = kind;
            self.dev
                .check("VIDIOC_SUBSCRIBE_EVENT", VIDIOC_SUBSCRIBE_EVENT, &mut sub)?;
        }
        let mut req: RequestBuffers = zeroed();
        req.count = OUTPUT_BUFFERS;
        req.kind = BUF_TYPE_OUTPUT_MPLANE;
        req.memory = MEMORY_MMAP;
        self.dev
            .check("VIDIOC_REQBUFS (output)", VIDIOC_REQBUFS, &mut req)?;
        for index in 0..req.count {
            let mut planes = [zeroed::<BufPlane>(); MAX_PLANES];
            let mut buf: Buffer = zeroed();
            buf.index = index;
            buf.kind = BUF_TYPE_OUTPUT_MPLANE;
            buf.memory = MEMORY_MMAP;
            buf.length = 1;
            buf.m.planes = planes.as_mut_ptr();
            self.dev
                .check("VIDIOC_QUERYBUF (output)", VIDIOC_QUERYBUF, &mut buf)?;
            let map = Mapped::new(
                &self.dev,
                unsafe { planes[0].m.mem_offset },
                planes[0].length as usize,
            )?;
            self.outputs.push(OutputBuffer { map, free: true });
        }
        let mut kind = BUF_TYPE_OUTPUT_MPLANE as i32;
        self.dev
            .check("VIDIOC_STREAMON (output)", VIDIOC_STREAMON, &mut kind)?;
        self.output_on = true;
        Ok(())
    }

    fn setup_capture(&mut self) -> Result<()> {
        let mut fmt: Format = zeroed();
        fmt.kind = BUF_TYPE_CAPTURE_MPLANE;
        self.dev
            .check("VIDIOC_G_FMT (capture)", VIDIOC_G_FMT, &mut fmt)?;
        let mut chosen = false;
        for wanted in CAPTURE_FORMAT_ORDER {
            fmt.fmt.pix_mp.pixelformat = wanted;
            if self.dev.call(VIDIOC_S_FMT, &mut fmt).is_ok()
                && unsafe { fmt.fmt.pix_mp.pixelformat } == wanted
            {
                chosen = true;
                break;
            }
        }
        if !chosen {
            return Err(self
                .dev
                .unsupported("accepts neither NM12 nor NV12 for its frames"));
        }
        self.dev
            .check("VIDIOC_G_FMT (capture)", VIDIOC_G_FMT, &mut fmt)?;
        let pix = unsafe { fmt.fmt.pix_mp };
        let format = pix.pixelformat;
        let planes = usize::from(pix.num_planes);
        if (format != PIX_NV12 && format != PIX_NM12) || planes == 0 || planes > 2 {
            return Err(self.dev.unsupported(&format!(
                "gives frames as {:?} with {planes} planes, NV12 is needed",
                format.to_le_bytes().map(|b| b as char)
            )));
        }
        let width = pix.width;
        let height = pix.height;
        if std::env::var_os("HWMEDIA_V4L2_TRACE").is_some() {
            let (bpl0, size0) = (pix.plane_fmt[0].bytesperline, pix.plane_fmt[0].sizeimage);
            let (bpl1, size1) = (pix.plane_fmt[1].bytesperline, pix.plane_fmt[1].sizeimage);
            eprintln!(
                "capture layout format {:?} planes {planes} {width}x{height} bpl0 {bpl0} size0 {size0} bpl1 {bpl1} size1 {size1}",
                format.to_le_bytes().map(|b| b as char)
            );
        }
        let stride = [pix.plane_fmt[0].bytesperline, pix.plane_fmt[1].bytesperline];
        let sizeimage0 = pix.plane_fmt[0].sizeimage;
        let padded_height = if planes == 2 {
            sizeimage0 / stride[0].max(1)
        } else {
            (sizeimage0 / stride[0].max(1)) * 2 / 3
        }
        .max(height);
        let mut sel: Selection = zeroed();
        sel.kind = BUF_TYPE_CAPTURE_MPLANE;
        sel.target = SEL_TGT_COMPOSE;
        let crop = if self.dev.call(VIDIOC_G_SELECTION, &mut sel).is_ok()
            && sel.r.width > 0
            && sel.r.height > 0
        {
            sel.r
        } else {
            Rect {
                left: 0,
                top: 0,
                width,
                height,
            }
        };
        let mut ctrl = Control {
            id: CID_MIN_BUFFERS_FOR_CAPTURE,
            value: 0,
        };
        let min = if self.dev.call(VIDIOC_G_CTRL, &mut ctrl).is_ok() && ctrl.value > 0 {
            ctrl.value as u32
        } else {
            4
        };
        let mut req: RequestBuffers = zeroed();
        req.count = min + EXTRA_CAPTURE_BUFFERS;
        req.kind = BUF_TYPE_CAPTURE_MPLANE;
        req.memory = MEMORY_MMAP;
        self.dev
            .check("VIDIOC_REQBUFS (capture)", VIDIOC_REQBUFS, &mut req)?;
        self.captures.clear();
        for index in 0..req.count {
            let mut plane_info = [zeroed::<BufPlane>(); MAX_PLANES];
            let mut buf: Buffer = zeroed();
            buf.index = index;
            buf.kind = BUF_TYPE_CAPTURE_MPLANE;
            buf.memory = MEMORY_MMAP;
            buf.length = planes as u32;
            buf.m.planes = plane_info.as_mut_ptr();
            self.dev
                .check("VIDIOC_QUERYBUF (capture)", VIDIOC_QUERYBUF, &mut buf)?;
            let mut maps = Vec::new();
            for p in plane_info.iter().take(planes) {
                maps.push(Mapped::new(
                    &self.dev,
                    unsafe { p.m.mem_offset },
                    p.length as usize,
                )?);
            }
            self.captures.push(CaptureBuffer {
                maps,
                leased: false,
            });
        }
        self.pool = Pool::new(0);
        for index in 0..self.captures.len() as u32 {
            self.queue_capture(index)?;
        }
        let mut kind = BUF_TYPE_CAPTURE_MPLANE as i32;
        self.dev
            .check("VIDIOC_STREAMON (capture)", VIDIOC_STREAMON, &mut kind)?;
        self.capture_on = true;
        self.layout = Some(CaptureLayout {
            format,
            planes,
            stride,
            padded_height,
            crop,
        });
        self.announced = None;
        Ok(())
    }

    fn queue_capture(&self, index: u32) -> Result<()> {
        let planes_len = self.captures[index as usize].maps.len();
        let mut planes = [zeroed::<BufPlane>(); MAX_PLANES];
        let mut buf: Buffer = zeroed();
        buf.index = index;
        buf.kind = BUF_TYPE_CAPTURE_MPLANE;
        buf.memory = MEMORY_MMAP;
        buf.length = planes_len as u32;
        buf.m.planes = planes.as_mut_ptr();
        self.dev
            .check("VIDIOC_QBUF (capture)", VIDIOC_QBUF, &mut buf)
    }

    fn requeue_released(&mut self) {
        for index in self.pool.drain() {
            self.captures[index].leased = false;
            if self.capture_on {
                if let Err(e) = self.queue_capture(index as u32) {
                    self.fail(e);
                    return;
                }
            }
        }
    }

    fn announce(&mut self, width: u32, height: u32) {
        let format = (width, height, self.color);
        if self.announced != Some(format) {
            self.announced = Some(format);
            self.events
                .push_back(Event::FormatChanged(OutputFormat::Video {
                    width,
                    height,
                    color: self.color,
                }));
        }
    }

    fn export_frame(&mut self, index: usize, layout: &CaptureLayout) -> Result<FrameData> {
        if layout.crop.left != 0 || layout.crop.top != 0 {
            return Err(Error::unsupported(
                Layer::Backend,
                format!(
                    "the picture is cropped at {},{} and a DMABuf frame carries no crop origin, ask for CPU frames",
                    layout.crop.left, layout.crop.top
                ),
            ));
        }
        let exports = dma_layout(layout)
            .into_iter()
            .map(|(plane, offset, stride)| {
                Ok(DmaExport {
                    fd: self.dev.export_capture(index as u32, plane)?,
                    offset,
                    stride,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        self.captures[index].leased = true;
        Ok(dma_frame(
            crate::sand::DRM_FORMAT_NV12,
            DRM_FORMAT_MOD_LINEAR,
            exports,
            self.pool.lease(index),
        ))
    }

    fn fail(&mut self, error: Error) {
        self.failed = Some(error.clone());
        self.events.push_back(Event::Error(error));
    }

    fn drain_events(&mut self) {
        loop {
            let mut ev: crate::v4l2::sys::Event = zeroed();
            if self.dev.call(VIDIOC_DQEVENT, &mut ev).is_err() {
                return;
            }
            let reload = ev.kind == EVENT_SOURCE_CHANGE
                && unsafe { ev.u.src_change } & EVENT_SRC_CH_RESOLUTION != 0;
            if reload {
                if let Err(e) = self.reconfigure_capture() {
                    self.fail(e);
                    return;
                }
            }
        }
    }

    fn reconfigure_capture(&mut self) -> Result<()> {
        if self.capture_on {
            self.take_hidden_frames();
            let mut kind = BUF_TYPE_CAPTURE_MPLANE as i32;
            self.dev
                .check("VIDIOC_STREAMOFF (capture)", VIDIOC_STREAMOFF, &mut kind)?;
            self.capture_on = false;
            self.captures.clear();
            let mut req: RequestBuffers = zeroed();
            req.count = 0;
            req.kind = BUF_TYPE_CAPTURE_MPLANE;
            req.memory = MEMORY_MMAP;
            self.dev
                .check("VIDIOC_REQBUFS (capture release)", VIDIOC_REQBUFS, &mut req)?;
        }
        self.setup_capture()
    }

    fn take_hidden_frames(&mut self) {
        let mut cmd: DecoderCmd = zeroed();
        cmd.cmd = DEC_CMD_START;
        if self.dev.call(VIDIOC_DECODER_CMD, &mut cmd).is_err() {
            return;
        }
        while self.failed.is_none() && self.take_frame() {}
    }

    fn take_frame(&mut self) -> bool {
        let Some(layout) = self.layout else {
            return false;
        };
        if !self.capture_on {
            return false;
        }
        let mut planes = [zeroed::<BufPlane>(); MAX_PLANES];
        let mut buf: Buffer = zeroed();
        buf.kind = BUF_TYPE_CAPTURE_MPLANE;
        buf.memory = MEMORY_MMAP;
        buf.length = layout.planes as u32;
        buf.m.planes = planes.as_mut_ptr();
        match self.dev.call(VIDIOC_DQBUF, &mut buf) {
            Ok(()) => {}
            Err(e) if e == EAGAIN || e == EPIPE => return false,
            Err(e) => {
                let err = self.dev.fail("VIDIOC_DQBUF (capture)", e);
                self.fail(err);
                return false;
            }
        }
        let used = u64::from(planes[0].bytesused) + u64::from(planes[1].bytesused);
        let last = buf.flags & BUF_FLAG_LAST != 0;
        let errored = buf.flags & BUF_FLAG_ERROR != 0;
        let index = buf.index as usize;
        if used > 0 && !errored {
            self.watchdog.picture(Instant::now());
            self.announce(layout.crop.width, layout.crop.height);
            let data = if self.native {
                match self.export_frame(index, &layout) {
                    Ok(data) => data,
                    Err(e) => {
                        self.fail(e);
                        return false;
                    }
                }
            } else {
                copy_nv12(&self.captures[index], &layout)
            };
            self.events.push_back(Event::Output(VideoFrame {
                width: layout.crop.width,
                height: layout.crop.height,
                pts_us: pts_of(&buf.timestamp),
                duration_us: None,
                color: self.color,
                hdr: None,
                data,
            }));
        }
        if !self.captures[index].leased {
            if let Err(e) = self.queue_capture(buf.index) {
                if !last {
                    self.fail(e);
                }
            }
        }
        if last {
            self.finish_flush();
        }
        true
    }

    fn finish_flush(&mut self) {
        let Some(id) = self.flushing.take() else {
            return;
        };
        let mut cmd: DecoderCmd = zeroed();
        cmd.cmd = DEC_CMD_START;
        if let Err(e) = self.dev.call(VIDIOC_DECODER_CMD, &mut cmd) {
            let err = self.dev.fail("VIDIOC_DECODER_CMD (start)", e);
            self.fail(err);
            return;
        }
        self.events.push_back(Event::Flushed(id));
    }

    fn reclaim_outputs(&mut self) {
        loop {
            let mut planes = [zeroed::<BufPlane>(); MAX_PLANES];
            let mut buf: Buffer = zeroed();
            buf.kind = BUF_TYPE_OUTPUT_MPLANE;
            buf.memory = MEMORY_MMAP;
            buf.length = 1;
            buf.m.planes = planes.as_mut_ptr();
            if self.dev.call(VIDIOC_DQBUF, &mut buf).is_err() {
                return;
            }
            if let Some(o) = self.outputs.get_mut(buf.index as usize) {
                o.free = true;
                self.queued = self.queued.saturating_sub(1);
                self.watchdog.consumed(Instant::now());
            }
        }
    }
}

const CAPTURE_FORMAT_ORDER: [u32; 2] = [PIX_NM12, PIX_NV12];

fn dma_layout(l: &CaptureLayout) -> [(u32, u32, u32); 2] {
    if l.planes == 2 {
        [(0, 0, l.stride[0]), (1, 0, l.stride[1])]
    } else {
        [
            (0, 0, l.stride[0]),
            (0, l.stride[0] * l.padded_height, l.stride[0]),
        ]
    }
}

#[derive(Default)]
struct Limits {
    max_size: (u32, u32),
    h264_profiles: Vec<u32>,
}

fn check_h264_profile(sps: &h264::Sps, listed: &[u32]) -> Result<()> {
    let conforms = |profile: u8, flag: u8| {
        sps.constraint_flags & flag != 0 && listed.contains(&u32::from(profile))
    };
    if listed.is_empty()
        || listed.contains(&u32::from(sps.profile_idc))
        || conforms(66, 0x80)
        || conforms(77, 0x40)
    {
        return Ok(());
    }
    Err(Error::unsupported(
        Layer::Backend,
        format!(
            "the stream is H.264 profile {}, the V4L2 decoder lists {listed:?}",
            sps.profile_idc
        ),
    ))
}

fn check_parameter_sets(
    pixel_format: u32,
    annex_b: &[u8],
    limits: &Limits,
) -> Result<Option<Colour>> {
    let mut colour = None;
    for nal in split_annex_b(annex_b) {
        let Some(&header) = nal.first() else {
            continue;
        };
        let mut h264_sps = None;
        let layout = if pixel_format == PIX_H264 && header & 0x1f == H264_SPS {
            h264_sps = h264::parse_sps(nal);
            h264_sps.as_ref().map(|s| {
                (
                    s.chroma_format_idc,
                    s.bit_depth_luma,
                    s.bit_depth_chroma,
                    s.display_size(),
                    s.colour,
                )
            })
        } else if pixel_format == PIX_HEVC && hevc::nal_type(nal) == HEVC_SPS {
            hevc::parse_sps(nal).map(|s| {
                (
                    s.chroma_format_idc,
                    s.bit_depth_luma,
                    s.bit_depth_chroma,
                    s.display_size(),
                    s.colour,
                )
            })
        } else {
            None
        };
        if let Some((chroma, luma_bits, chroma_bits, (width, height), found)) = layout {
            let (max_width, max_height) = limits.max_size;
            if (max_width > 0 && width > max_width) || (max_height > 0 && height > max_height) {
                return Err(Error::unsupported(
                    Layer::Backend,
                    format!(
                        "the stream is {width}x{height}, the V4L2 decoder takes at most {max_width}x{max_height}"
                    ),
                ));
            }
            colour = Some(found);
            if let Some(sps) = &h264_sps {
                check_h264_profile(sps, &limits.h264_profiles)?;
            }
            if chroma > 1 || luma_bits != 8 || chroma_bits != 8 {
                return Err(Error::unsupported(
                    Layer::Backend,
                    format!(
                        "the V4L2 decoder takes 8 bit 4:2:0 only, the stream is {luma_bits} bit with chroma format {chroma}"
                    ),
                ));
            }
        }
    }
    Ok(colour)
}

fn copy_nv12(buffer: &CaptureBuffer, l: &CaptureLayout) -> FrameData {
    let y_map = buffer.maps[0].bytes();
    let uv_map = buffer.maps.get(1).map(Mapped::bytes);
    copy_nv12_from(y_map, uv_map, l)
}

fn copy_nv12_from(y_map: &[u8], uv_plane: Option<&[u8]>, l: &CaptureLayout) -> FrameData {
    let w = l.crop.width as usize;
    let h = l.crop.height as usize;
    let left = l.crop.left.max(0) as usize;
    let top = l.crop.top.max(0) as usize;
    let mut out = Vec::with_capacity(w * h * 3 / 2);
    let y_stride = l.stride[0] as usize;
    for row in 0..h {
        let start = (top + row) * y_stride + left;
        out.extend_from_slice(&y_map[start..start + w]);
    }
    let (uv_map, uv_stride, uv_base) = match uv_plane {
        Some(plane) if l.planes == 2 => (plane, l.stride[1] as usize, 0usize),
        _ => (y_map, y_stride, y_stride * l.padded_height as usize),
    };
    let chroma_w = w.div_ceil(2) * 2;
    for row in 0..h.div_ceil(2) {
        let start = uv_base + (top / 2 + row) * uv_stride + (left & !1);
        out.extend_from_slice(&uv_map[start..start + chroma_w]);
    }
    let _ = l.format;
    FrameData::Cpu {
        format: PixelFormat::Nv12,
        planes: vec![Plane {
            data: out,
            stride: w,
        }],
    }
}

impl Instance for V4l2Decoder {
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
        if self.need_key && !input.key {
            return Err(SubmitError::Failed(
                Error::invalid_state("the first input after open or reset must be a key chunk"),
                input,
            ));
        }
        if input.key {
            match check_parameter_sets(self.pixel_format, &input.data, &self.limits) {
                Ok(Some(colour)) => self.color = colour.color_over(self.base_color),
                Ok(None) => {}
                Err(e) => return Err(SubmitError::Failed(e, input)),
            }
        }
        self.reclaim_outputs();
        let Some(index) = self.outputs.iter().position(|o| o.free) else {
            return Err(SubmitError::Full(input));
        };
        let capacity = self.outputs[index].map.len();
        if input.data.len() > capacity {
            return Err(SubmitError::Failed(
                Error::invalid_config(format!(
                    "a chunk of {} bytes does not fit the {capacity} byte decoder buffer",
                    input.data.len()
                )),
                input,
            ));
        }
        self.outputs[index].map.bytes_mut()[..input.data.len()].copy_from_slice(&input.data);
        let mut planes = [zeroed::<BufPlane>(); MAX_PLANES];
        planes[0].bytesused = input.data.len() as u32;
        planes[0].length = capacity as u32;
        let mut buf: Buffer = zeroed();
        buf.index = index as u32;
        buf.kind = BUF_TYPE_OUTPUT_MPLANE;
        buf.memory = MEMORY_MMAP;
        buf.length = 1;
        buf.timestamp = timeval_of(input.pts_us);
        buf.m.planes = planes.as_mut_ptr();
        if let Err(e) = self.dev.call(VIDIOC_QBUF, &mut buf) {
            let err = self.dev.fail("VIDIOC_QBUF (output)", e);
            return Err(SubmitError::Failed(err, input));
        }
        self.outputs[index].free = false;
        self.queued += 1;
        self.watchdog.moved(Instant::now());
        self.need_key = false;
        self.need_more_sent = false;
        Ok(())
    }

    fn poll(&mut self) -> Option<Event<VideoFrame>> {
        if self.closed {
            return None;
        }
        if self.events.is_empty() && self.failed.is_none() {
            self.drain_events();
            self.requeue_released();
            self.reclaim_outputs();
            while self.failed.is_none() && self.events.len() < 8 && self.take_frame() {}
            let now = Instant::now();
            let held = self.captures.iter().filter(|c| c.leased).count();
            if held >= EXTRA_CAPTURE_BUFFERS as usize {
                self.watchdog.picture(now);
            }
            if self.events.is_empty() && self.failed.is_none() {
                let waiting = self.queued >= self.outputs.len() || self.flushing.is_some();
                if let Some(why) = self.watchdog.verdict(now, waiting) {
                    self.fail(Error::unsupported(
                        Layer::Backend,
                        format!("the V4L2 decoder cannot decode this stream, it {why}"),
                    ));
                }
            }
            if self.events.is_empty()
                && self.failed.is_none()
                && self.flushing.is_none()
                && !self.need_more_sent
                && self.queued < self.outputs.len()
            {
                self.need_more_sent = true;
                self.events.push_back(Event::NeedMoreInput);
            }
        }
        self.events.pop_front()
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
        let mut cmd: DecoderCmd = zeroed();
        cmd.cmd = DEC_CMD_STOP;
        self.dev
            .check("VIDIOC_DECODER_CMD (stop)", VIDIOC_DECODER_CMD, &mut cmd)?;
        self.flushing = Some(id);
        self.watchdog.moved(Instant::now());
        Ok(id)
    }

    fn reset(&mut self) -> Result<()> {
        if self.closed {
            return Err(Error::invalid_state("the decoder is closed"));
        }
        self.release();
        let next_flush = self.next_flush;
        match Self::open(&self.path, &self.config) {
            Ok(fresh) => {
                *self = fresh;
                self.next_flush = next_flush;
                Ok(())
            }
            Err(e) => {
                self.failed = Some(e.clone());
                Err(e)
            }
        }
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.release();
    }
}

impl V4l2Decoder {
    fn release(&mut self) {
        for (on, kind) in [
            (self.output_on, BUF_TYPE_OUTPUT_MPLANE),
            (self.capture_on, BUF_TYPE_CAPTURE_MPLANE),
        ] {
            if on {
                let mut k = kind as i32;
                let _ = self.dev.call(VIDIOC_STREAMOFF, &mut k);
            }
        }
        self.output_on = false;
        self.capture_on = false;
        self.events.clear();
        self.outputs.clear();
        self.captures.clear();
        self.layout = None;
    }
}

impl Drop for V4l2Decoder {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tv_layout() -> CaptureLayout {
        CaptureLayout {
            format: PIX_NM12,
            planes: 2,
            stride: [640, 640],
            padded_height: 368,
            crop: Rect {
                left: 0,
                top: 0,
                width: 640,
                height: 360,
            },
        }
    }

    fn pattern(rows: usize, salt: u8) -> Vec<u8> {
        (0..rows * 640)
            .map(|i| ((i / 640) as u8).wrapping_mul(7) ^ (i as u8) ^ salt)
            .collect()
    }

    const H264_8_BIT: &[u8] = &[
        0x67, 0x42, 0xc0, 0x1e, 0xd9, 0x00, 0xa0, 0x2f, 0xb0, 0x11, 0x00, 0x00, 0x03, 0x00, 0x01,
        0x00, 0x00, 0x03, 0x00, 0x32, 0x0f, 0x16, 0x2e, 0x48,
    ];
    const H264_10_BIT: &[u8] = &[
        0x67, 0x6e, 0x00, 0x1e, 0xa6, 0xcd, 0x94, 0x0a, 0x02, 0xff, 0x97, 0x01, 0x10, 0x00, 0x00,
        0x03, 0x00, 0x10, 0x00, 0x00, 0x03, 0x03, 0x20, 0xf1, 0x62, 0xd9, 0x60,
    ];
    const H264_444: &[u8] = &[
        0x67, 0xf4, 0x00, 0x1e, 0x91, 0x9b, 0x28, 0x14, 0x05, 0xff, 0x13, 0x80, 0x88, 0x00, 0x00,
        0x03, 0x00, 0x08, 0x00, 0x00, 0x03, 0x01, 0x90, 0x78, 0xb1, 0x6c, 0xb0,
    ];
    const HEVC_8_BIT: &[u8] = &[
        0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00,
        0x03, 0x00, 0x3f, 0xa0, 0x05, 0x02, 0x01, 0x69, 0x65, 0x95, 0x9a, 0x49, 0x32, 0xbc, 0x05,
        0xa0, 0x20, 0x00, 0x00, 0x03, 0x00, 0x20, 0x00, 0x00, 0x03, 0x03, 0x21,
    ];
    const HEVC_10_BIT: &[u8] = &[
        0x42, 0x01, 0x01, 0x02, 0x20, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00,
        0x03, 0x00, 0x5d, 0xa0, 0x02, 0x80, 0x80, 0x2d, 0x13, 0x65, 0x95, 0x9a, 0x49, 0x32, 0xbc,
        0x05, 0xa0, 0x20, 0x00, 0x00, 0x03, 0x00, 0x20, 0x00, 0x00, 0x03, 0x03, 0x21,
    ];

    #[test]
    fn a_stream_that_cannot_come_out_as_8_bit_420_is_refused_as_unsupported() {
        for (format, set, supported) in [
            (PIX_H264, H264_8_BIT, true),
            (PIX_H264, H264_10_BIT, false),
            (PIX_H264, H264_444, false),
            (PIX_HEVC, HEVC_8_BIT, true),
            (PIX_HEVC, HEVC_10_BIT, false),
        ] {
            let unit = [&[0, 0, 0, 1][..], set].concat();
            let got = check_parameter_sets(format, &unit, &Limits::default());
            if supported {
                assert!(got.is_ok(), "{got:?}");
            } else {
                assert!(
                    matches!(&got, Err(e) if e.kind == crate::ErrorKind::Unsupported),
                    "{got:?}"
                );
            }
        }
    }

    #[test]
    fn a_stream_larger_than_the_node_takes_is_refused_from_its_sps() {
        for (format, set) in [(PIX_H264, H264_8_BIT), (PIX_HEVC, HEVC_8_BIT)] {
            let unit = [&[0, 0, 0, 1][..], set].concat();
            let small = Limits {
                max_size: (32, 32),
                ..Limits::default()
            };
            let got = check_parameter_sets(format, &unit, &small);
            assert!(
                matches!(&got, Err(e) if e.kind == crate::ErrorKind::Unsupported),
                "{got:?}"
            );
            assert!(check_parameter_sets(format, &unit, &Limits::default())
                .unwrap()
                .is_some());
        }
    }

    #[test]
    fn a_single_plane_dmabuf_puts_chroma_after_the_padded_rows_of_the_same_buffer() {
        let mut layout = tv_layout();
        assert_eq!(dma_layout(&layout), [(0, 0, 640), (1, 0, 640)]);
        layout.planes = 1;
        assert_eq!(dma_layout(&layout), [(0, 0, 640), (0, 640 * 368, 640)]);
    }

    #[test]
    fn an_h264_profile_the_node_does_not_list_is_refused_unless_the_stream_declares_one_it_does() {
        let mut sps = h264::parse_sps(H264_8_BIT).unwrap();
        for (profile, flags, taken) in [
            (66, 0, true),
            (100, 0, true),
            (244, 0, false),
            (88, 0, false),
            (88, 0x80, true),
            (88, 0x40, true),
        ] {
            sps.profile_idc = profile;
            sps.constraint_flags = flags;
            let got = check_h264_profile(&sps, &[66, 77, 100]);
            assert_eq!(got.is_ok(), taken, "{profile} {flags:#x}");
        }
        assert!(check_h264_profile(&sps, &[]).is_ok());
    }

    #[test]
    fn two_plane_tv_buffer_copies_luma_and_chroma_exactly() {
        let mut luma = pattern(360, 1);
        luma.resize(368 * 640, 0x51);
        let chroma = pattern(180, 2);
        let mut chroma_plane = chroma.clone();
        chroma_plane.resize(184 * 640, 0);
        let FrameData::Cpu { planes, .. } =
            copy_nv12_from(&luma, Some(&chroma_plane), &tv_layout())
        else {
            panic!("cpu frame expected");
        };
        let data = &planes[0].data;
        assert_eq!(data.len(), 640 * 360 * 3 / 2);
        assert_eq!(&data[..640 * 360], &luma[..640 * 360]);
        assert_eq!(&data[640 * 360..], &chroma[..]);
    }

    #[test]
    fn single_plane_chroma_starts_after_the_padded_luma_rows() {
        let mut layout = tv_layout();
        layout.format = PIX_NV12;
        layout.planes = 1;
        let mut buffer = pattern(360, 1);
        buffer.resize(368 * 640, 0x51);
        let chroma = pattern(180, 2);
        buffer.extend_from_slice(&chroma);
        buffer.resize(552 * 640, 0);
        let FrameData::Cpu { planes, .. } = copy_nv12_from(&buffer, None, &layout) else {
            panic!("cpu frame expected");
        };
        assert_eq!(&planes[0].data[640 * 360..], &chroma[..]);
    }

    #[test]
    fn two_plane_format_is_tried_before_single_plane() {
        assert_eq!(CAPTURE_FORMAT_ORDER, [PIX_NM12, PIX_NV12]);
    }
}
