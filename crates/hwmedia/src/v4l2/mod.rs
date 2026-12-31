#![cfg(target_os = "linux")]

mod decoder;
mod device;
mod encoder;
mod hevc_controls;
mod hevc_sys;
mod lease;
mod probe;
mod request;
mod stateless;
mod sys;
mod watchdog;

use std::sync::Arc;

use crate::{
    Backend, Capabilities, Codec, CodecCaps, Direction, Error, Media, Result, VideoDecoder,
    VideoDecoderConfig, VideoEncoder, VideoEncoderConfig,
};

use device::Device;
use probe::{encoder_entries, entries_of, NodeProbe, StatelessNode};
use sys::*;

pub use decoder::V4l2Decoder;
pub use encoder::V4l2Encoder;

pub const DEVICE_ENV: &str = "HWMEDIA_V4L2_DEVICE";

pub struct V4l2Backend {
    nodes: Vec<Node>,
}

struct Node {
    path: String,
    entries: Vec<CodecCaps>,
    stateless: Option<StatelessNode>,
}

impl Node {
    fn open(path: &str) -> Result<Self> {
        let dev = Device::open(path)?;
        if !dev.is_stateful_decoder() {
            return Err(dev.unsupported("is not a multi planar memory to memory device"));
        }
        Self::from_probe(path, &dev.probe_node()).map_err(|reason| dev.unsupported(&reason))
    }

    fn from_probe(path: &str, probe: &NodeProbe) -> std::result::Result<Self, String> {
        let (entries, stateless) = match encoder_entries(probe) {
            Some(entries) => (entries, None),
            None => entries_of(probe, codec_of)?,
        };
        Ok(Self {
            path: path.to_string(),
            entries,
            stateless,
        })
    }

    fn capabilities(&self) -> Capabilities {
        let mut caps = Capabilities::empty("v4l2");
        caps.entries = self.entries.clone();
        caps
    }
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

fn is_codec_node_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.contains("dec") || name.contains("enc")
}

fn codec_nodes() -> Vec<String> {
    let Ok(dir) = std::fs::read_dir("/sys/class/video4linux") else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in dir.flatten() {
        let node = entry.file_name().to_string_lossy().into_owned();
        let name = std::fs::read_to_string(entry.path().join("name")).unwrap_or_default();
        if is_codec_node_name(&name) && node.starts_with("video") {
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
        Self::from_nodes(codec_nodes().iter().map(|path| Node::open(path)))
    }

    fn from_nodes(found: impl Iterator<Item = Result<Node>>) -> Result<Self> {
        let mut nodes = Vec::new();
        let mut last = None;
        for node in found {
            match node {
                Ok(node) => nodes.push(node),
                Err(e) => last = Some(e),
            }
        }
        if nodes.is_empty() {
            return Err(last.unwrap_or_else(|| Error::no_hardware("no V4L2 codec node found")));
        }
        Ok(Self { nodes })
    }

    fn node_for(&self, config: &VideoDecoderConfig) -> Result<&Node> {
        self.node_where(|caps| caps.check(Media::Video, Direction::Decode, config))
    }

    fn node_where(&self, check: impl Fn(Capabilities) -> Result<()>) -> Result<&Node> {
        check(self.capabilities())?;
        let mut refusal = None;
        for node in &self.nodes {
            match check(node.capabilities()) {
                Ok(()) => return Ok(node),
                Err(e) => refusal = Some(e),
            }
        }
        Err(refusal.unwrap_or_else(|| Error::no_hardware("no V4L2 codec node found")))
    }

    pub fn with_device(path: &str) -> Result<Self> {
        Ok(Self {
            nodes: vec![Node::open(path)?],
        })
    }

    pub fn device(&self) -> &str {
        let decodes = |n: &&Node| n.entries.iter().any(|e| e.direction == Direction::Decode);
        &self
            .nodes
            .iter()
            .find(decodes)
            .unwrap_or(&self.nodes[0])
            .path
    }

    pub fn media_device(&self) -> Option<&str> {
        self.nodes
            .iter()
            .find_map(|n| n.stateless.as_ref())
            .map(|n| n.media.as_str())
    }
}

impl Backend for V4l2Backend {
    fn name(&self) -> &str {
        "v4l2"
    }

    fn capabilities(&self) -> Capabilities {
        let mut caps = Capabilities::empty("v4l2");
        caps.entries = self.nodes.iter().flat_map(|n| n.entries.clone()).collect();
        caps
    }

    fn open_video_decoder(&self, config: VideoDecoderConfig) -> Result<Box<VideoDecoder>> {
        let found = self.node_for(&config)?;
        if let Some(node) = found
            .stateless
            .as_ref()
            .filter(|_| config.codec == Codec::Hevc)
        {
            let kernel = request::RequestKernel::open(
                &found.path,
                &node.media,
                node.capture_formats.clone(),
                node.start_code,
                config.sync_timeout,
            )?;
            return Ok(Box::new(stateless::StatelessDecoder::new(kernel, config)?));
        }
        Ok(Box::new(V4l2Decoder::open(&found.path, &config)?))
    }

    fn open_video_encoder(&self, config: VideoEncoderConfig) -> Result<Box<VideoEncoder>> {
        let node = self.node_where(|caps| caps.check(Media::Video, Direction::Encode, &config))?;
        Ok(Box::new(V4l2Encoder::open(&node.path, &config)?))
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

    fn open_video_encoder(&self, _config: VideoEncoderConfig) -> Result<Box<VideoEncoder>> {
        Err(self.reason.clone())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn stateful(path: &str, format: u32, size: (u32, u32)) -> Result<Node> {
        let probe = NodeProbe {
            output_formats: vec![format],
            capture_formats: vec![PIX_NV12],
            min_sizes: HashMap::new(),
            max_sizes: HashMap::from([(format, size)]),
            ..NodeProbe::default()
        };
        Node::from_probe(path, &probe).map_err(Error::no_hardware)
    }

    #[test]
    fn every_decoder_node_is_offered_and_each_codec_opens_on_its_own_node() {
        let backend = V4l2Backend::from_nodes(
            [
                stateful("/dev/video10", PIX_H264, (1920, 1920)),
                Err(Error::no_hardware("not a decoder")),
                stateful("/dev/video19", PIX_HEVC, (4096, 4096)),
            ]
            .into_iter(),
        )
        .unwrap();
        let entries = backend.capabilities().entries;
        let codecs: Vec<Codec> = entries.iter().map(|e| e.codec.clone()).collect();
        assert_eq!(codecs, vec![Codec::H264, Codec::Hevc]);
        for (codec, path) in [(Codec::H264, "/dev/video10"), (Codec::Hevc, "/dev/video19")] {
            let config = VideoDecoderConfig {
                codec,
                width: 640,
                height: 360,
                allow_not_hardware: true,
                ..Default::default()
            };
            assert_eq!(backend.node_for(&config).unwrap().path, path);
        }
    }
}
