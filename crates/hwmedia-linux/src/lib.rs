#![cfg(target_os = "linux")]

mod nvidia;
mod vaapi;

use std::sync::Arc;

use hwmedia_core::{
    Backend, Capabilities, Direction, Error, Media, Result, VideoDecoder, VideoDecoderConfig,
    VideoEncoder, VideoEncoderConfig,
};

pub use nvidia::NvidiaBackend;
pub use vaapi::{build_entries, ProbedConfig, VaapiBackend};

pub struct LinuxBackend {
    parts: Vec<Arc<dyn Backend>>,
    absent: Vec<Error>,
}

impl LinuxBackend {
    pub fn probe() -> Self {
        let mut parts: Vec<Arc<dyn Backend>> = Vec::new();
        let mut absent = Vec::new();
        match NvidiaBackend::probe() {
            Ok(backend) => parts.push(Arc::new(backend)),
            Err(e) => absent.push(e),
        }
        let vaapi = VaapiBackend::probe();
        if vaapi.capabilities().entries.is_empty() {
            absent.push(Error::no_hardware(vaapi.status().to_string()));
        } else {
            parts.push(Arc::new(vaapi));
        }
        Self { parts, absent }
    }

    pub fn probe_on(target: &hwmedia_core::DeviceTarget) -> Self {
        let mut parts: Vec<Arc<dyn Backend>> = Vec::new();
        let mut absent = Vec::new();
        match NvidiaBackend::probe_device(target) {
            Ok(backend) => parts.push(Arc::new(backend)),
            Err(e) => absent.push(e),
        }
        let vaapi = VaapiBackend::probe_device(target);
        if vaapi.capabilities().entries.is_empty() {
            absent.push(Error::no_hardware(vaapi.status().to_string()));
        } else {
            parts.push(Arc::new(vaapi));
        }
        Self { parts, absent }
    }

    pub fn from_parts(parts: Vec<Arc<dyn Backend>>) -> Self {
        Self {
            parts,
            absent: Vec::new(),
        }
    }

    pub fn absent(&self) -> &[Error] {
        &self.absent
    }

    fn no_hardware(&self) -> Error {
        let reasons: Vec<&str> = self.absent.iter().map(|e| e.message.as_str()).collect();
        Error::no_hardware(format!(
            "no hardware media path on this machine: {}",
            reasons.join("; ")
        ))
    }
}

impl Backend for LinuxBackend {
    fn name(&self) -> &str {
        "linux"
    }

    fn capabilities(&self) -> Capabilities {
        let mut caps = Capabilities::empty("linux");
        for part in &self.parts {
            for entry in part.capabilities().entries {
                let duplicate = caps.entries.iter().any(|e| {
                    e.media == entry.media
                        && e.direction == entry.direction
                        && e.codec == entry.codec
                        && e.implementation == entry.implementation
                });
                if !duplicate {
                    caps.entries.push(entry);
                }
            }
        }
        caps
    }

    fn open_video_decoder(&self, config: VideoDecoderConfig) -> Result<Box<VideoDecoder>> {
        if self.parts.is_empty() {
            return Err(self.no_hardware());
        }
        let mut last = None;
        for part in &self.parts {
            let caps = part.capabilities();
            match caps.check(Media::Video, Direction::Decode, &config) {
                Ok(()) => return part.open_video_decoder(config),
                Err(e) => last = Some(e),
            }
        }
        Err(last.expect("parts is not empty"))
    }

    fn open_video_encoder(&self, config: VideoEncoderConfig) -> Result<Box<VideoEncoder>> {
        if self.parts.is_empty() {
            return Err(self.no_hardware());
        }
        let mut last = None;
        for part in &self.parts {
            let caps = part.capabilities();
            match caps.check(Media::Video, Direction::Encode, &config) {
                Ok(()) => return part.open_video_encoder(config),
                Err(e) => last = Some(e),
            }
        }
        Err(last.expect("parts is not empty"))
    }
}

pub fn backend() -> Arc<dyn Backend> {
    Arc::new(LinuxBackend::probe())
}
