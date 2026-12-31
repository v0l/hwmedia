use std::collections::VecDeque;
use std::time::Instant;

use crate::frame::{semi_planar, SemiPlanar};
use crate::parse::h264::level_for;
use crate::{
    Chunk, Codec, ColorSpace, Error, Event, FlushId, FrameData, Instance, Layer, Matrix, Packaging,
    PixelFormat, Primaries, Range, RateControl, Result, SubmitError, Transfer, VideoEncoderConfig,
    VideoEncoderInput,
};

use super::decoder::OUTPUT_BUFFERS;
use super::device::{Device, Mapped, EAGAIN, EPIPE};
use super::probe::{h264_level_idc_of_menu, h264_profile_of_menu, rate_control_of_menu};
use super::sys::*;
use super::watchdog::Watchdog;

struct Pending {
    sequence: i64,
    pts_us: i64,
    duration_us: Option<i64>,
}

#[derive(Clone, Copy)]
struct RawLayout {
    stride: usize,
    padded_height: usize,
    size: usize,
}

pub struct V4l2Encoder {
    dev: Device,
    path: String,
    config: VideoEncoderConfig,
    layout: RawLayout,
    inputs: Vec<Mapped>,
    free: Vec<bool>,
    outputs: Vec<Mapped>,
    pending: VecDeque<Pending>,
    events: VecDeque<Event<Chunk>>,
    next_sequence: i64,
    next_flush: u64,
    flushing: Option<FlushId>,
    need_more_sent: bool,
    failed: Option<Error>,
    closed: bool,
    watchdog: Watchdog,
}

impl V4l2Encoder {
    pub fn open(path: &str, config: &VideoEncoderConfig) -> Result<Self> {
        if config.codec != Codec::H264 {
            return Err(Error::unsupported(
                Layer::Backend,
                format!("the V4L2 encoder makes H.264 only, not {}", config.codec),
            ));
        }
        if config.packaging != Packaging::AnnexB {
            return Err(Error::unsupported(
                Layer::Backend,
                "the V4L2 encoder gives Annex B output only",
            ));
        }
        if !config.width.is_multiple_of(2) || !config.height.is_multiple_of(2) {
            return Err(Error::unsupported(
                Layer::Capability,
                format!(
                    "{}x{} has an odd side, 4:2:0 H.264 needs even sides",
                    config.width, config.height
                ),
            ));
        }
        let dev = Device::open(path)?;
        let profiles = match config.profile {
            Some(profile) => vec![profile],
            None => {
                let mut listed: Vec<u32> = dev
                    .menu_items(CID_H264_PROFILE)
                    .into_iter()
                    .filter_map(h264_profile_of_menu)
                    .collect();
                listed.sort_unstable_by(|a, b| b.cmp(a));
                listed.dedup();
                listed
            }
        };
        let mut refusal = dev.unsupported("lists no H.264 profile");
        for profile in profiles {
            let config = VideoEncoderConfig {
                profile: Some(profile),
                ..config.clone()
            };
            let me = Self::prepare(path, &config)?;
            match me
                .dev
                .stream_on(BUF_TYPE_OUTPUT_MPLANE)
                .and_then(|()| me.dev.stream_on(BUF_TYPE_CAPTURE_MPLANE))
            {
                Ok(()) => return Ok(me),
                Err(e) => {
                    refusal = Error::unsupported(
                        Layer::Backend,
                        format!(
                            "the device does not start H.264 profile {profile} with {:?} rate control: {}",
                            config.rate_control, e.message
                        ),
                    );
                }
            }
        }
        Err(refusal)
    }

    fn prepare(path: &str, config: &VideoEncoderConfig) -> Result<Self> {
        let dev = Device::open(path)?;
        let layout = set_formats(&dev, config)?;
        set_frame_rate(&dev, config)?;
        set_controls(&dev, config)?;
        let inputs: Vec<Mapped> = dev
            .map_buffers(BUF_TYPE_OUTPUT_MPLANE, OUTPUT_BUFFERS, 1)?
            .into_iter()
            .flatten()
            .collect();
        if inputs.iter().any(|m| m.len() < layout.size) {
            return Err(dev.unsupported("gave frame buffers smaller than its own format"));
        }
        let outputs: Vec<Mapped> = dev
            .map_buffers(BUF_TYPE_CAPTURE_MPLANE, inputs.len() as u32, 1)?
            .into_iter()
            .flatten()
            .collect();
        let me = Self {
            free: vec![true; inputs.len()],
            dev,
            path: path.to_string(),
            config: config.clone(),
            layout,
            inputs,
            outputs,
            pending: VecDeque::new(),
            events: VecDeque::new(),
            next_sequence: 0,
            next_flush: 1,
            flushing: None,
            need_more_sent: true,
            failed: None,
            closed: false,
            watchdog: Watchdog::new(Instant::now()),
        };
        for index in 0..me.outputs.len() {
            me.queue_output(index)?;
        }
        Ok(me)
    }

    fn queue_output(&self, index: usize) -> Result<()> {
        let mut planes = [zeroed::<BufPlane>()];
        planes[0].length = self.outputs[index].len() as u32;
        self.dev
            .queue_buffer(BUF_TYPE_CAPTURE_MPLANE, index as u32, &mut planes, zeroed())
            .map_err(|e| self.dev.fail("VIDIOC_QBUF (coded)", e))
    }

    fn fail(&mut self, error: Error) {
        self.failed = Some(error.clone());
        self.events.push_back(Event::Error(error));
    }

    fn reclaim_inputs(&mut self) {
        while let Ok((buf, _)) = self.dev.dequeue_buffer(BUF_TYPE_OUTPUT_MPLANE, 1) {
            if let Some(free) = self.free.get_mut(buf.index as usize) {
                *free = true;
            }
        }
    }

    fn take_chunk(&mut self) -> bool {
        let (buf, planes) = match self.dev.dequeue_buffer(BUF_TYPE_CAPTURE_MPLANE, 1) {
            Ok(got) => got,
            Err(e) if e == EAGAIN || e == EPIPE => return false,
            Err(e) => {
                let err = self.dev.fail("VIDIOC_DQBUF (coded)", e);
                self.fail(err);
                return false;
            }
        };
        let index = buf.index as usize;
        let used = planes[0].bytesused as usize;
        if buf.flags & BUF_FLAG_ERROR != 0 {
            let err = Error::resource_limit(format!(
                "{} gave a broken coded buffer of {used} bytes",
                self.path
            ));
            self.fail(err);
            return false;
        }
        if used > 0 {
            let sequence = pts_of(&buf.timestamp);
            while let Some(frame) = self.pending.pop_front() {
                if frame.sequence != sequence {
                    continue;
                }
                let data = self.outputs[index].bytes()[..used].to_vec();
                let key = buf.flags & BUF_FLAG_KEYFRAME != 0;
                let mut chunk = Chunk::new(data, frame.pts_us, key);
                chunk.duration_us = frame.duration_us;
                self.events.push_back(Event::Output(chunk));
                break;
            }
            self.watchdog.moved(Instant::now());
        }
        if let Err(e) = self.queue_output(index) {
            self.fail(e);
        }
        true
    }

    fn drain(&mut self) {
        self.reclaim_inputs();
        while self.failed.is_none() && self.take_chunk() {}
        if self.pending.is_empty() {
            if let Some(id) = self.flushing.take() {
                self.events.push_back(Event::Flushed(id));
            }
        }
    }

    fn release(&mut self) {
        for kind in [BUF_TYPE_OUTPUT_MPLANE, BUF_TYPE_CAPTURE_MPLANE] {
            let mut k = kind as i32;
            let _ = self.dev.call(VIDIOC_STREAMOFF, &mut k);
        }
        self.events.clear();
        self.pending.clear();
        self.inputs.clear();
        self.outputs.clear();
        self.free.clear();
    }

    fn check_frame<'a>(&self, input: &'a VideoEncoderInput) -> Result<SemiPlanar<'a>> {
        let frame = &input.frame;
        let FrameData::Cpu {
            format: PixelFormat::Nv12,
            planes,
        } = &frame.data
        else {
            return Err(Error::unsupported(
                Layer::Backend,
                "the V4L2 encoder takes CPU NV12 frames only",
            ));
        };
        let (width, height) = (self.config.width, self.config.height);
        if frame.width != width || frame.height != height {
            return Err(Error::invalid_config(format!(
                "frame is {}x{} but the encoder is {width}x{height}",
                frame.width, frame.height
            )));
        }
        let planes = semi_planar(planes, height as usize)?;
        let row = (width as usize).div_ceil(2) * 2;
        if planes.luma_stride < row || planes.chroma_stride < row {
            return Err(Error::invalid_config("a frame plane is too small"));
        }
        Ok(planes)
    }
}

impl Instance for V4l2Encoder {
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
        let planes = match self.check_frame(&input) {
            Ok(planes) => planes,
            Err(e) => return Err(SubmitError::Failed(e, input)),
        };
        self.reclaim_inputs();
        let key_must_wait = input.key_frame && !self.pending.is_empty();
        let Some(index) = self
            .free
            .iter()
            .position(|f| *f)
            .filter(|_| !key_must_wait && self.flushing.is_none())
        else {
            return Err(SubmitError::Full(input));
        };
        copy_nv12(
            self.inputs[index].bytes_mut(),
            self.layout,
            (self.config.width as usize, self.config.height as usize),
            &planes,
        );
        if input.key_frame {
            if let Err(e) = self.dev.set_control(CID_FORCE_KEY_FRAME, 1) {
                return Err(SubmitError::Failed(e, input));
            }
        }
        let mut plane = [zeroed::<BufPlane>()];
        plane[0].bytesused = self.layout.size as u32;
        plane[0].length = self.inputs[index].len() as u32;
        let sequence = self.next_sequence;
        if let Err(e) = self.dev.queue_buffer(
            BUF_TYPE_OUTPUT_MPLANE,
            index as u32,
            &mut plane,
            timeval_of(sequence),
        ) {
            let err = self.dev.fail("VIDIOC_QBUF (frame)", e);
            return Err(SubmitError::Failed(err, input));
        }
        self.free[index] = false;
        self.next_sequence += 1;
        self.pending.push_back(Pending {
            sequence,
            pts_us: input.frame.pts_us,
            duration_us: input.frame.duration_us,
        });
        self.watchdog.moved(Instant::now());
        self.need_more_sent = false;
        Ok(())
    }

    fn poll(&mut self) -> Option<Event<Chunk>> {
        if self.closed {
            return None;
        }
        if self.events.is_empty() && self.failed.is_none() {
            self.drain();
            if self.events.is_empty() && self.failed.is_none() {
                if let Some(why) = self
                    .watchdog
                    .verdict(Instant::now(), !self.pending.is_empty())
                {
                    let path = &self.path;
                    let err = Error::resource_limit(format!("the V4L2 encoder {path} {why}"));
                    self.fail(err);
                } else if !self.need_more_sent && self.free.iter().any(|f| *f) {
                    self.need_more_sent = true;
                    self.events.push_back(Event::NeedMoreInput);
                }
            }
        }
        self.events.pop_front()
    }

    fn flush(&mut self) -> Result<FlushId> {
        if self.closed {
            return Err(Error::invalid_state("the encoder is closed"));
        }
        if let Some(e) = &self.failed {
            return Err(e.clone());
        }
        if self.flushing.is_some() {
            return Err(Error::invalid_state("a flush is already in progress"));
        }
        let id = FlushId(self.next_flush);
        self.next_flush += 1;
        self.flushing = Some(id);
        self.watchdog.moved(Instant::now());
        Ok(id)
    }

    fn reset(&mut self) -> Result<()> {
        if self.closed {
            return Err(Error::invalid_state("the encoder is closed"));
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

impl Drop for V4l2Encoder {
    fn drop(&mut self) {
        self.close();
    }
}

fn v4l2_colour(color: ColorSpace) -> (u32, u8, u8, u8) {
    let colorspace = match color.primaries {
        Primaries::Bt709 => 3,
        Primaries::Bt2020 => 10,
        Primaries::DisplayP3 => 12,
        Primaries::Unspecified => match color.matrix {
            Matrix::Bt601 => 1,
            Matrix::Bt709 => 3,
            Matrix::Bt2020 => 10,
            _ => 0,
        },
    };
    let matrix = match color.matrix {
        Matrix::Bt601 => 1,
        Matrix::Bt709 => 2,
        Matrix::Bt2020 => 6,
        _ => 0,
    };
    let range = match color.range {
        Range::Full => 1,
        Range::Limited => 2,
        Range::Unspecified => 0,
    };
    let transfer = match color.transfer {
        Transfer::Bt709 => 1,
        Transfer::Srgb => 2,
        Transfer::Pq => 7,
        _ => 0,
    };
    (colorspace, matrix, range, transfer)
}

fn set_formats(dev: &Device, config: &VideoEncoderConfig) -> Result<RawLayout> {
    let (width, height) = (config.width, config.height);
    let mut coded: Format = zeroed();
    coded.kind = BUF_TYPE_CAPTURE_MPLANE;
    coded.fmt.pix_mp.width = width;
    coded.fmt.pix_mp.height = height;
    coded.fmt.pix_mp.pixelformat = PIX_H264;
    coded.fmt.pix_mp.num_planes = 1;
    unsafe {
        coded.fmt.pix_mp.plane_fmt[0].sizeimage = width.saturating_mul(height) / 2 * 3;
    }
    dev.check("VIDIOC_S_FMT (coded)", VIDIOC_S_FMT, &mut coded)?;
    if unsafe { coded.fmt.pix_mp.pixelformat } != PIX_H264 {
        return Err(dev.unsupported("did not accept H.264 output"));
    }
    let mut raw: Format = zeroed();
    raw.kind = BUF_TYPE_OUTPUT_MPLANE;
    let (colorspace, matrix, range, transfer) = v4l2_colour(config.color);
    raw.fmt.pix_mp.width = width;
    raw.fmt.pix_mp.height = height;
    raw.fmt.pix_mp.pixelformat = PIX_NV12;
    raw.fmt.pix_mp.num_planes = 1;
    raw.fmt.pix_mp.colorspace = colorspace;
    raw.fmt.pix_mp.ycbcr_enc = matrix;
    raw.fmt.pix_mp.quantization = range;
    raw.fmt.pix_mp.xfer_func = transfer;
    dev.check("VIDIOC_S_FMT (frames)", VIDIOC_S_FMT, &mut raw)?;
    let pix = unsafe { raw.fmt.pix_mp };
    let granted = (pix.width, pix.height);
    if pix.pixelformat != PIX_NV12 || granted != (width, height) {
        return Err(Error::unsupported(
            Layer::Capability,
            format!(
                "{width}x{height} NV12 cannot be encoded, the device offers {}x{}",
                granted.0, granted.1
            ),
        ));
    }
    let stride = pix.plane_fmt[0].bytesperline as usize;
    let size = pix.plane_fmt[0].sizeimage as usize;
    let padded_height = size / 3 * 2 / stride.max(1);
    if stride < width as usize || padded_height < height as usize {
        return Err(dev.unsupported("gave a frame layout smaller than the picture"));
    }
    Ok(RawLayout {
        stride,
        padded_height,
        size,
    })
}

fn set_frame_rate(dev: &Device, config: &VideoEncoderConfig) -> Result<()> {
    let mut parm: StreamParm = zeroed();
    parm.kind = BUF_TYPE_OUTPUT_MPLANE;
    parm.parm[2] = config.frame_rate_den;
    parm.parm[3] = config.frame_rate_num;
    dev.check("VIDIOC_S_PARM", VIDIOC_S_PARM, &mut parm)
}

fn set_controls(dev: &Device, config: &VideoEncoderConfig) -> Result<()> {
    let refused = |what: String| Error::unsupported(Layer::Capability, what);
    let mode = dev
        .menu_items(CID_BITRATE_MODE)
        .into_iter()
        .find(|m| rate_control_of_menu(*m) == Some(config.rate_control));
    let Some(mode) = mode else {
        let rc: RateControl = config.rate_control;
        return Err(refused(format!("{rc:?} rate control is not offered")));
    };
    dev.set_control(CID_BITRATE_MODE, mode as i32)?;
    let Some((min, max)) = dev.control_range(CID_BITRATE) else {
        return Err(dev.unsupported("has no bitrate control"));
    };
    let bitrate = i64::from(config.bitrate_bps);
    if bitrate < min || bitrate > max {
        return Err(refused(format!(
            "bitrate {bitrate} is outside {min} to {max}"
        )));
    }
    dev.set_control(CID_BITRATE, bitrate as i32)?;
    if let Some(profile) = config.profile {
        let index = dev
            .menu_items(CID_H264_PROFILE)
            .into_iter()
            .rfind(|m| h264_profile_of_menu(*m) == Some(profile));
        let Some(index) = index else {
            return Err(refused(format!("H.264 profile {profile} is not offered")));
        };
        dev.set_control(CID_H264_PROFILE, index as i32)?;
    }
    let fps = f64::from(config.frame_rate_num) / f64::from(config.frame_rate_den);
    let level = config.level.unwrap_or_else(|| {
        u32::from(level_for(
            config.width,
            config.height,
            fps,
            config.bitrate_bps,
        ))
    });
    let index = dev
        .menu_items(CID_H264_LEVEL)
        .into_iter()
        .find(|m| h264_level_idc_of_menu(*m) == Some(level));
    let Some(index) = index else {
        return Err(refused(format!("H.264 level {level} is not offered")));
    };
    dev.set_control(CID_H264_LEVEL, index as i32)?;
    let period = config.key_interval.unwrap_or(0).min(i32::MAX as u32) as i32;
    dev.set_control(CID_H264_I_PERIOD, period)?;
    if dev.control_range(CID_REPEAT_SEQUENCE_HEADER).is_some() {
        dev.set_control(CID_REPEAT_SEQUENCE_HEADER, 1)?;
    }
    Ok(())
}

fn copy_nv12(out: &mut [u8], layout: RawLayout, size: (usize, usize), from: &SemiPlanar) {
    let (width, height) = size;
    let row = width.div_ceil(2) * 2;
    let chroma_at = layout.stride * layout.padded_height;
    let planes = [
        (0, from.luma, from.luma_stride, width, height),
        (
            chroma_at,
            from.chroma,
            from.chroma_stride,
            row,
            height.div_ceil(2),
        ),
    ];
    for (start, data, stride, len, rows) in planes {
        for y in 0..rows {
            let at = start + y * layout.stride;
            out[at..at + len].copy_from_slice(&data[y * stride..y * stride + len]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chroma_is_written_after_the_padded_luma_rows() {
        let layout = RawLayout {
            stride: 8,
            padded_height: 4,
            size: 48,
        };
        let luma = [1u8; 8];
        let chroma = [2u8; 4];
        let from = SemiPlanar {
            luma: &luma,
            luma_stride: 4,
            chroma: &chroma,
            chroma_stride: 4,
        };
        let mut out = [0u8; 48];
        copy_nv12(&mut out, layout, (4, 2), &from);
        assert_eq!(out[..4], [1; 4]);
        assert_eq!(out[8..12], [1; 4]);
        assert_eq!(out[32..36], [2; 4]);
        assert_eq!(out.iter().filter(|b| **b != 0).count(), 12);
    }
}
