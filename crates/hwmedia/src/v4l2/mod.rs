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

fn stateless_codec_of(pixel_format: u32) -> Option<Codec> {
    match pixel_format {
        PIX_H264_SLICE => Some(Codec::H264),
        PIX_HEVC_SLICE => Some(Codec::Hevc),
        PIX_VP8_FRAME => Some(Codec::Vp8),
        PIX_VP9_FRAME => Some(Codec::Vp9),
        PIX_AV1_FRAME => Some(Codec::Av1),
        _ => None,
    }
}

fn capture_bit_depth(pixel_format: u32) -> Option<u8> {
    match pixel_format {
        PIX_NV12 | PIX_NM12 | PIX_NV12_COL128 => Some(8),
        PIX_P010 | PIX_P010M | PIX_NV15 | PIX_NV12_10_COL128 => Some(10),
        _ => None,
    }
}

fn bit_depths_of(capture_formats: &[u32], usable: impl Fn(u32) -> bool) -> Vec<u8> {
    let mut depths: Vec<u8> = capture_formats
        .iter()
        .copied()
        .filter(|f| usable(*f))
        .filter_map(capture_bit_depth)
        .collect();
    depths.sort_unstable();
    depths.dedup();
    depths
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
        Self::from_formats(path, &dev.output_formats(), &dev.capture_formats(), |f| {
            dev.max_size(f)
        })
        .map_err(|reason| dev.unsupported(&reason))
    }

    fn from_formats(
        path: &str,
        output_formats: &[u32],
        capture_formats: &[u32],
        max_size: impl Fn(u32) -> (u32, u32),
    ) -> std::result::Result<Self, String> {
        let stateless = output_formats
            .iter()
            .any(|f| stateless_codec_of(*f).is_some());
        let mut entries = Vec::new();
        for &format in output_formats {
            let Some(codec) = codec_of(format) else {
                continue;
            };
            let (w, h) = max_size(format);
            let bit_depths = bit_depths_of(capture_formats, |f| f == PIX_NV12 || f == PIX_NM12);
            if bit_depths.is_empty() {
                continue;
            }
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
            entry.bit_depths = bit_depths;
            entry.chroma_formats = vec![crate::ChromaFormat::Yuv420];
            entries.push(entry);
        }
        if entries.is_empty() {
            if stateless {
                let depths = bit_depths_of(capture_formats, |_| true);
                return Err(format!(
                    "is a stateless decoder (bit depths {depths:?}), which needs the request API and parsed slice controls, not implemented yet"
                ));
            }
            return Err("decodes none of H.264, HEVC, VP8, VP9 or AV1 as NV12".into());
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

#[cfg(test)]
mod tests {
    use super::*;

    const NV12S: [u32; 2] = [PIX_NM12, PIX_NV12];

    #[test]
    fn bit_depths_come_from_the_capture_formats_the_device_offers() {
        let cases: [(&[u32], Vec<u8>); 5] = [
            (&[PIX_NV12], vec![8]),
            (&[PIX_NV12_COL128, PIX_NV12_10_COL128], vec![8, 10]),
            (&[PIX_P010, PIX_P010M], vec![10]),
            (&[PIX_NV15, PIX_NV12], vec![8, 10]),
            (&[], vec![]),
        ];
        for (formats, want) in cases {
            assert_eq!(bit_depths_of(formats, |_| true), want);
        }
    }

    #[test]
    fn a_stateful_decoder_lists_only_depths_it_can_output() {
        for capture in [&NV12S[..], &[PIX_NV12, PIX_P010][..]] {
            let b = V4l2Backend::from_formats("/dev/x", &[PIX_HEVC], capture, |_| (3840, 2160))
                .unwrap();
            assert_eq!(b.entries[0].bit_depths, vec![8]);
            assert_eq!(b.entries[0].max_width, 3840);
        }
    }

    #[test]
    fn a_stateful_decoder_with_only_ten_bit_output_is_refused() {
        let e = V4l2Backend::from_formats("/dev/x", &[PIX_HEVC], &[PIX_P010], |_| (1, 1));
        assert!(e.is_err());
    }

    #[test]
    fn a_stateless_hevc_decoder_is_named_with_the_depths_read_from_it() {
        for (capture, depths) in [
            (vec![PIX_NV12_COL128], "[8]"),
            (vec![PIX_NV12_COL128, PIX_NV12_10_COL128], "[8, 10]"),
            (vec![PIX_P010], "[10]"),
        ] {
            let e = V4l2Backend::from_formats("/dev/x", &[PIX_HEVC_SLICE], &capture, |_| (1, 1))
                .err()
                .unwrap();
            assert!(e.contains("stateless") && e.contains(depths), "{e}");
        }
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
