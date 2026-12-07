#![cfg(target_os = "linux")]

mod decoder;
mod device;
mod sys;

use std::sync::Arc;

use crate::{
    Backend, Capabilities, Codec, CodecCaps, Direction, Error, Implementation, Media, Result,
    VideoDecoder, VideoDecoderConfig,
};

use device::Device;
use sys::*;

pub use decoder::V4l2Decoder;

pub const DEVICE_ENV: &str = "HWMEDIA_V4L2_DEVICE";

pub struct V4l2Backend {
    path: String,
    entries: Vec<CodecCaps>,
}

fn codec_of(pixel_format: u32) -> Option<Codec> {
    match pixel_format {
        PIX_H264 => Some(Codec::H264),
        PIX_HEVC => Some(Codec::Hevc),
        PIX_VP8 => Some(Codec::Vp8),
        PIX_VP9 => Some(Codec::Vp9),
        PIX_AV1 => Some(Codec::Av1),
        _ => None,
    }
}

fn decoder_names() -> Vec<String> {
    let Ok(dir) = std::fs::read_dir("/sys/class/video4linux") else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in dir.flatten() {
        let node = entry.file_name().to_string_lossy().into_owned();
        let name = std::fs::read_to_string(entry.path().join("name")).unwrap_or_default();
        if name.to_ascii_lowercase().contains("dec") && node.starts_with("video") {
            found.push(format!("/dev/{node}"));
        }
    }
    found.sort();
    found
}

impl V4l2Backend {
    pub fn probe() -> Result<Self> {
        if let Ok(path) = std::env::var(DEVICE_ENV) {
            return Self::with_device(&path);
        }
        let mut last = None;
        for path in decoder_names() {
            match Self::with_device(&path) {
                Ok(backend) => return Ok(backend),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| Error::no_hardware("no V4L2 decoder node found")))
    }

    pub fn with_device(path: &str) -> Result<Self> {
        let dev = Device::open(path)?;
        if !dev.is_stateful_decoder() {
            return Err(dev.unsupported("is not a multi planar memory to memory device"));
        }
        let mut entries = Vec::new();
        for format in dev.output_formats() {
            let Some(codec) = codec_of(format) else {
                continue;
            };
            let (w, h) = dev.max_size(format);
            let mut entry = CodecCaps::new(
                Media::Video,
                Direction::Decode,
                codec,
                Implementation::Unverified,
            );
            entry.provider = "v4l2".into();
            entry.max_width = w;
            entry.max_height = h;
            entry.max_instances = 1;
            entry.bit_depths = vec![8];
            entry.chroma_formats = vec![crate::ChromaFormat::Yuv420];
            entries.push(entry);
        }
        if entries.is_empty() {
            return Err(dev.unsupported("decodes none of H.264, HEVC, VP8, VP9 or AV1"));
        }
        Ok(Self {
            path: path.to_string(),
            entries,
        })
    }

    pub fn device(&self) -> &str {
        &self.path
    }
}

impl Backend for V4l2Backend {
    fn name(&self) -> &str {
        "v4l2"
    }

    fn capabilities(&self) -> Capabilities {
        let mut caps = Capabilities::empty("v4l2");
        caps.entries = self.entries.clone();
        caps
    }

    fn open_video_decoder(&self, config: VideoDecoderConfig) -> Result<Box<VideoDecoder>> {
        self.capabilities()
            .check(Media::Video, Direction::Decode, &config)?;
        Ok(Box::new(V4l2Decoder::open(&self.path, &config)?))
    }
}

pub fn backend() -> Arc<dyn Backend> {
    match V4l2Backend::probe() {
        Ok(b) => Arc::new(b),
        Err(e) => Arc::new(AbsentBackend { reason: e }),
    }
}

struct AbsentBackend {
    reason: Error,
}

impl Backend for AbsentBackend {
    fn name(&self) -> &str {
        "v4l2"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::empty("v4l2")
    }

    fn open_video_decoder(&self, _config: VideoDecoderConfig) -> Result<Box<VideoDecoder>> {
        Err(self.reason.clone())
    }
}
