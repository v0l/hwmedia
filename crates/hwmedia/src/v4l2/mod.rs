#![cfg(target_os = "linux")]

mod decoder;
mod device;
mod hevc_controls;
mod hevc_sys;
mod probe;
mod request;
mod stateless;
mod sys;

use std::sync::Arc;

use crate::{
    Backend, Capabilities, Codec, CodecCaps, Direction, Error, Media, Result, VideoDecoder,
    VideoDecoderConfig,
};

use device::Device;
use probe::{entries_of, NodeProbe, StatelessNode};
use sys::*;

pub use decoder::V4l2Decoder;

pub const DEVICE_ENV: &str = "HWMEDIA_V4L2_DEVICE";

pub struct V4l2Backend {
    path: String,
    entries: Vec<CodecCaps>,
    stateless: Option<StatelessNode>,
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

fn decoder_nodes() -> Vec<String> {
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
        for path in decoder_nodes() {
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
        Self::from_probe(path, &dev.probe_node()).map_err(|reason| dev.unsupported(&reason))
    }

    fn from_probe(path: &str, probe: &NodeProbe) -> std::result::Result<Self, String> {
        let (entries, stateless) = entries_of(probe, codec_of)?;
        Ok(Self {
            path: path.to_string(),
            entries,
            stateless,
        })
    }

    pub fn device(&self) -> &str {
        &self.path
    }

    pub fn media_device(&self) -> Option<&str> {
        self.stateless.as_ref().map(|n| n.media.as_str())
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
        if let Some(node) = self
            .stateless
            .as_ref()
            .filter(|_| config.codec == Codec::Hevc)
        {
            let kernel = request::RequestKernel::open(
                &self.path,
                &node.media,
                node.capture_formats.clone(),
                node.start_code,
                config.sync_timeout,
            )?;
            return Ok(Box::new(stateless::StatelessDecoder::new(kernel, config)?));
        }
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
