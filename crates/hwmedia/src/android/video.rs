use crate::{
    Chunk, Codec as MediaCodec, Error, FrameData, Layer, OutputFormat, OutputPreference, Packaging,
    PixelFormat, Plane, RateControl, SideData, VideoDecoderConfig, VideoEncoderConfig,
    VideoEncoderInput, VideoFrame,
};

use crate::android::engine::{Adapter, Piece};
use crate::android::ffi::{Format, OutputInfo, FLAG_CONFIG, FLAG_KEY};
use crate::android::formats::{color_of, mime, COLOR_PLANAR, COLOR_SEMI_PLANAR};
use crate::android::nal::{
    split_annex_b, split_length_prefixed, to_annex_b, to_length_prefixed, Family,
};
use crate::android::native::Reader;

fn family(codec: &MediaCodec) -> Option<Family> {
    match codec {
        MediaCodec::H264 => Some(Family::H264),
        MediaCodec::Hevc => Some(Family::Hevc),
        _ => None,
    }
}

fn start_code(set: &[u8]) -> Vec<u8> {
    if set.starts_with(&[0, 0, 1]) || set.starts_with(&[0, 0, 0, 1]) {
        set.to_vec()
    } else {
        let mut out = vec![0, 0, 0, 1];
        out.extend_from_slice(set);
        out
    }
}

pub(crate) fn decoder_format(config: &VideoDecoderConfig) -> crate::Result<Format> {
    let mime = mime(&config.codec)
        .ok_or_else(|| Error::unsupported(Layer::Backend, "codec has no MediaCodec type"))?;
    let mut f = Format::new()?;
    f.set_str("mime", mime);
    f.set_i32("width", config.width as i32);
    f.set_i32("height", config.height as i32);
    if config.low_latency {
        f.set_i32("low-latency", 1);
    }
    for side in &config.side_data {
        match side {
            SideData::ParameterSets(sets) => {
                let joined: Vec<u8> = sets.iter().flat_map(|s| start_code(s)).collect();
                f.set_buffer("csd-0", &joined);
            }
            SideData::SequenceHeader(header) => f.set_buffer("csd-0", header),
            _ => {}
        }
    }
    Ok(f)
}

pub(crate) struct VideoDecoderAdapter {
    family: Option<Family>,
    packaging: Packaging,
    output: OutputPreference,
    width: u32,
    height: u32,
    reader: Option<Reader>,
}

impl VideoDecoderAdapter {
    pub(crate) fn new(config: &VideoDecoderConfig) -> crate::Result<Self> {
        let reader = match config.output {
            OutputPreference::Native => Some(Reader::new(config.width, config.height)?),
            _ => None,
        };
        Ok(Self {
            family: family(&config.codec),
            packaging: config.packaging,
            output: config.output,
            width: config.width,
            height: config.height,
            reader,
        })
    }
}

impl Adapter for VideoDecoderAdapter {
    type In = Chunk;
    type Out = VideoFrame;

    fn pieces(&mut self, input: Chunk) -> crate::Result<Vec<Piece>> {
        let data = if self.family.is_some() && self.packaging == Packaging::LengthPrefixed {
            let nals = split_length_prefixed(&input.data, 4)
                .ok_or_else(|| Error::invalid_config("malformed length prefixed chunk"))?;
            to_annex_b(&nals)
        } else {
            input.data
        };
        Ok(vec![Piece {
            data,
            pts_us: input.pts_us,
            flags: 0,
            key_request: false,
            split: None,
        }])
    }

    fn take_output(
        &mut self,
        data: &[u8],
        info: &OutputInfo,
        format: &Format,
    ) -> crate::Result<Option<VideoFrame>> {
        if let Some(reader) = self.reader.as_mut() {
            let (w, h) = crop_size(format, self.width, self.height);
            return Ok(Some(VideoFrame {
                width: w as u32,
                height: h as u32,
                pts_us: info.pts_us,
                duration_us: None,
                color: color_of(format),
                hdr: None,
                data: reader.next_frame()?,
            }));
        }
        let (native, planes, width, height) = read_planes(data, format, self.width, self.height)?;
        let (format_out, planes) = match self.output {
            OutputPreference::Cpu(want) if want != native => {
                (want, convert(native, want, &planes, width, height)?)
            }
            _ => (native, planes),
        };
        Ok(Some(VideoFrame {
            width: width as u32,
            height: height as u32,
            pts_us: info.pts_us,
            duration_us: None,
            color: color_of(format),
            hdr: None,
            data: FrameData::Cpu {
                format: format_out,
                planes,
            },
        }))
    }

    fn format_event(&mut self, format: &Format) -> Option<OutputFormat> {
        let (w, h) = crop_size(format, self.width, self.height);
        Some(OutputFormat::Video {
            width: w as u32,
            height: h as u32,
            color: color_of(format),
        })
    }

    fn wants_data(&self) -> bool {
        self.reader.is_none()
    }

    fn render(&self) -> bool {
        self.reader.is_some()
    }

    fn window(&self) -> *mut ndk_sys::ANativeWindow {
        self.reader
            .as_ref()
            .map_or(std::ptr::null_mut(), Reader::window)
    }

    fn started(&mut self, _codec: &mut crate::android::ffi::Codec) {
        if let Some(reader) = self.reader.as_mut() {
            reader.drop_pending();
        }
    }
}

fn crop_size(format: &Format, width: u32, height: u32) -> (usize, usize) {
    let w = match (format.i32("crop-left"), format.i32("crop-right")) {
        (Some(l), Some(r)) if r >= l => (r - l + 1) as usize,
        _ => format.i32("width").unwrap_or(width as i32) as usize,
    };
    let h = match (format.i32("crop-top"), format.i32("crop-bottom")) {
        (Some(t), Some(b)) if b >= t => (b - t + 1) as usize,
        _ => format.i32("height").unwrap_or(height as i32) as usize,
    };
    (w, h)
}

fn take_rows(
    data: &[u8],
    offset: usize,
    stride: usize,
    row_bytes: usize,
    rows: usize,
) -> crate::Result<Plane> {
    let mut out = Vec::with_capacity(row_bytes * rows);
    for row in 0..rows {
        let from = offset + row * stride;
        let line = data
            .get(from..from + row_bytes)
            .ok_or_else(|| Error::platform(0, "decoder output is smaller than its format"))?;
        out.extend_from_slice(line);
    }
    Ok(Plane {
        data: out,
        stride: row_bytes,
    })
}

fn read_planes(
    data: &[u8],
    format: &Format,
    width: u32,
    height: u32,
) -> crate::Result<(PixelFormat, Vec<Plane>, usize, usize)> {
    let (w, h) = crop_size(format, width, height);
    let stride = format.i32("stride").map_or(w, |s| s as usize).max(w);
    let slice = format.i32("slice-height").map_or(h, |s| s as usize).max(h);
    let chroma_rows = h.div_ceil(2);
    let chroma_w = w.div_ceil(2);
    match format.i32("color-format") {
        Some(COLOR_SEMI_PLANAR) => {
            let y = take_rows(data, 0, stride, w, h)?;
            let uv = take_rows(data, stride * slice, stride, chroma_w * 2, chroma_rows)?;
            Ok((PixelFormat::Nv12, vec![y, uv], w, h))
        }
        Some(COLOR_PLANAR) => {
            let cstride = stride.div_ceil(2);
            let cslice = slice.div_ceil(2);
            let y = take_rows(data, 0, stride, w, h)?;
            let u = take_rows(data, stride * slice, cstride, chroma_w, chroma_rows)?;
            let v = take_rows(
                data,
                stride * slice + cstride * cslice,
                cstride,
                chroma_w,
                chroma_rows,
            )?;
            Ok((PixelFormat::I420, vec![y, u, v], w, h))
        }
        other => Err(Error::unsupported(
            Layer::Os,
            format!("decoder output color format {other:?}"),
        )),
    }
}

fn convert(
    from: PixelFormat,
    to: PixelFormat,
    planes: &[Plane],
    width: usize,
    height: usize,
) -> crate::Result<Vec<Plane>> {
    let chroma_w = width.div_ceil(2);
    let chroma_rows = height.div_ceil(2);
    match (from, to) {
        (PixelFormat::I420, PixelFormat::Nv12) => {
            let mut uv = Vec::with_capacity(chroma_w * 2 * chroma_rows);
            for n in 0..chroma_w * chroma_rows {
                uv.push(planes[1].data[n]);
                uv.push(planes[2].data[n]);
            }
            Ok(vec![
                planes[0].clone(),
                Plane {
                    data: uv,
                    stride: chroma_w * 2,
                },
            ])
        }
        (PixelFormat::Nv12, PixelFormat::I420) => {
            let count = chroma_w * chroma_rows;
            let mut u = Vec::with_capacity(count);
            let mut v = Vec::with_capacity(count);
            for n in 0..count {
                u.push(planes[1].data[n * 2]);
                v.push(planes[1].data[n * 2 + 1]);
            }
            Ok(vec![
                planes[0].clone(),
                Plane {
                    data: u,
                    stride: chroma_w,
                },
                Plane {
                    data: v,
                    stride: chroma_w,
                },
            ])
        }
        _ => Err(Error::unsupported(
            Layer::Backend,
            format!("no conversion from {from:?} to {to:?}"),
        )),
    }
}

pub(crate) fn encoder_format(config: &VideoEncoderConfig) -> crate::Result<Format> {
    let mime = mime(&config.codec)
        .ok_or_else(|| Error::unsupported(Layer::Backend, "codec has no MediaCodec type"))?;
    let rate = (config.frame_rate_num / config.frame_rate_den.max(1)).max(1) as i32;
    let mut f = Format::new()?;
    f.set_str("mime", mime);
    f.set_i32("width", config.width as i32);
    f.set_i32("height", config.height as i32);
    f.set_i32("color-format", COLOR_SEMI_PLANAR);
    f.set_i32("bitrate", config.bitrate_bps.min(i32::MAX as u32) as i32);
    f.set_i32("frame-rate", rate);
    let seconds = config
        .key_interval
        .map_or(2, |frames| (frames as i32 / rate).max(1));
    f.set_i32("i-frame-interval", seconds);
    f.set_i32(
        "bitrate-mode",
        match config.rate_control {
            RateControl::ConstantQuality => 0,
            RateControl::Vbr => 1,
            RateControl::Cbr => 2,
        },
    );
    f.set_i32("max-bframes", 0);
    if config.low_latency {
        f.set_i32("low-latency", 1);
    }
    if let Some(profile) = config.profile {
        f.set_i32("profile", profile as i32);
    }
    if let Some(level) = config.level {
        f.set_i32("level", level as i32);
    }
    Ok(f)
}

pub(crate) struct VideoEncoderAdapter {
    family: Option<Family>,
    packaging: Packaging,
    width: usize,
    height: usize,
    stride: usize,
    slice: usize,
    config: Vec<u8>,
    after_restart: bool,
}

impl VideoEncoderAdapter {
    pub(crate) fn new(config: &VideoEncoderConfig) -> Self {
        Self {
            family: family(&config.codec),
            packaging: config.packaging,
            width: config.width as usize,
            height: config.height as usize,
            stride: config.width as usize,
            slice: config.height as usize,
            config: Vec::new(),
            after_restart: false,
        }
    }

    fn nv12_input(&self, input: &VideoEncoderInput) -> crate::Result<Vec<u8>> {
        let FrameData::Cpu { format, planes } = &input.frame.data else {
            return Err(Error::unsupported(
                Layer::Backend,
                "native frames are not accepted by this encoder",
            ));
        };
        if input.frame.width as usize != self.width || input.frame.height as usize != self.height {
            return Err(Error::invalid_config("frame size differs from the encoder"));
        }
        let (w, h) = (self.width, self.height);
        let chroma_rows = h.div_ceil(2);
        let chroma_w = w.div_ceil(2);
        let (luma, uv): (Plane, Plane) = match (format, planes.as_slice()) {
            (PixelFormat::Nv12, [single]) => {
                let luma_len = single.stride * h;
                let total = luma_len + single.stride * chroma_rows;
                if single.stride < w || single.data.len() < total {
                    return Err(Error::invalid_config("frame planes are too small"));
                }
                (
                    Plane {
                        data: single.data[..luma_len].to_vec(),
                        stride: single.stride,
                    },
                    Plane {
                        data: single.data[luma_len..total].to_vec(),
                        stride: single.stride,
                    },
                )
            }
            (PixelFormat::Nv12, [l, c]) => (l.clone(), c.clone()),
            (PixelFormat::I420, [y, u, v]) => {
                let converted = convert(
                    PixelFormat::I420,
                    PixelFormat::Nv12,
                    &[y.clone(), u.clone(), v.clone()],
                    w,
                    h,
                )?;
                (converted[0].clone(), converted[1].clone())
            }
            _ => {
                return Err(Error::unsupported(
                    Layer::Backend,
                    format!("encoder takes Nv12 or I420 CPU frames, got {format:?}"),
                ))
            }
        };
        if luma.stride < w || luma.data.len() < luma.stride * h {
            return Err(Error::invalid_config("frame planes are too small"));
        }
        if uv.stride < chroma_w * 2 || uv.data.len() < uv.stride * chroma_rows {
            return Err(Error::invalid_config("frame planes are too small"));
        }
        let mut out = vec![0u8; self.stride * self.slice + self.stride * chroma_rows];
        for row in 0..h {
            out[row * self.stride..row * self.stride + w]
                .copy_from_slice(&luma.data[row * luma.stride..row * luma.stride + w]);
        }
        let base = self.stride * self.slice;
        for row in 0..chroma_rows {
            let n = chroma_w * 2;
            out[base + row * self.stride..base + row * self.stride + n]
                .copy_from_slice(&uv.data[row * uv.stride..row * uv.stride + n]);
        }
        Ok(out)
    }

    fn package(&self, data: &[u8]) -> Vec<u8> {
        if self.packaging == Packaging::LengthPrefixed && self.family.is_some() {
            to_length_prefixed(&split_annex_b(data))
        } else {
            data.to_vec()
        }
    }
}

impl Adapter for VideoEncoderAdapter {
    type In = VideoEncoderInput;
    type Out = Chunk;

    fn pieces(&mut self, input: VideoEncoderInput) -> crate::Result<Vec<Piece>> {
        let data = self.nv12_input(&input)?;
        let key_request = input.key_frame;
        self.after_restart = false;
        Ok(vec![Piece {
            data,
            pts_us: input.frame.pts_us,
            flags: 0,
            key_request,
            split: None,
        }])
    }

    fn take_output(
        &mut self,
        data: &[u8],
        info: &OutputInfo,
        _format: &Format,
    ) -> crate::Result<Option<Chunk>> {
        if info.flags & FLAG_CONFIG != 0 {
            self.config = data.to_vec();
            return Ok(None);
        }
        let key = info.flags & FLAG_KEY != 0;
        let mut body = Vec::new();
        let has_sets = self.family.is_some_and(|f| {
            split_annex_b(data)
                .first()
                .is_some_and(|nal| f.is_parameter_set(nal))
        });
        if key && self.family.is_some() && !has_sets && !self.config.is_empty() {
            body.extend_from_slice(&self.config);
        }
        body.extend_from_slice(data);
        let mut chunk = Chunk::new(self.package(&body), info.pts_us, key);
        if key {
            if let Some(f) = self.family {
                let sets: Vec<Vec<u8>> = split_annex_b(&body)
                    .into_iter()
                    .filter(|n| f.is_parameter_set(n))
                    .map(<[u8]>::to_vec)
                    .collect();
                if !sets.is_empty() {
                    chunk.side_data.push(SideData::ParameterSets(sets));
                }
            } else if !self.config.is_empty() && info.flags & FLAG_CONFIG == 0 {
                chunk
                    .side_data
                    .push(SideData::SequenceHeader(self.config.clone()));
            }
        }
        Ok(Some(chunk))
    }

    fn started(&mut self, codec: &mut crate::android::ffi::Codec) {
        self.after_restart = true;
        if let Some(format) = codec.input_format() {
            if let Some(stride) = format.i32("stride") {
                self.stride = (stride as usize).max(self.width);
            }
            if let Some(slice) = format.i32("slice-height") {
                self.slice = (slice as usize).max(self.height);
            }
        }
    }
}
