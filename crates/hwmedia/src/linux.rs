use std::sync::Arc;

use crate::{
    Backend, Capabilities, ConfigInfo, Direction, EncodeProbe, EncoderCandidate, Error,
    ImageDecoder, ImageDecoderConfig, ImageEncoder, ImageEncoderConfig, Media,
    PresentedAudioDecoder, PresentedAudioDecoderConfig, PresentedVideoDecoder,
    PresentedVideoDecoderConfig, Result, VideoDecoder, VideoDecoderConfig, VideoEncoder,
    VideoEncoderConfig,
};

pub const NVIDIA_MEDIA: &[Media] = &[Media::Video];
pub const VAAPI_MEDIA: &[Media] = &[Media::Video, Media::Image];
pub const V4L2_MEDIA: &[Media] = &[Media::Video];
pub const WEBOS_MEDIA: &[Media] = &[Media::Video, Media::Audio];

pub struct LinuxBackend {
    parts: Vec<Arc<dyn Backend>>,
    absent: Vec<Error>,
}

impl LinuxBackend {
    pub fn probe() -> Self {
        Self::probe_where(|_| true)
    }

    pub fn probe_for(media: Media) -> Self {
        Self::probe_where(|offered| offered.contains(&media))
    }

    fn probe_where(wanted: impl Fn(&[Media]) -> bool) -> Self {
        let _ = &wanted;
        #[allow(unused_mut)]
        let mut parts: Vec<Arc<dyn Backend>> = Vec::new();
        #[allow(unused_mut)]
        let mut absent = Vec::new();
        #[cfg(all(feature = "nvidia", target_pointer_width = "64"))]
        if wanted(NVIDIA_MEDIA) {
            match crate::nvidia::NvidiaBackend::probe() {
                Ok(backend) => parts.push(Arc::new(backend)),
                Err(e) => absent.push(e),
            }
        }
        #[cfg(feature = "vaapi")]
        if wanted(VAAPI_MEDIA) {
            let vaapi = crate::vaapi::VaapiBackend::probe();
            if vaapi.capabilities().entries.is_empty() {
                absent.push(Error::no_hardware(vaapi.status().to_string()));
            } else {
                parts.push(Arc::new(vaapi));
            }
        }
        #[cfg(feature = "v4l2")]
        if wanted(V4L2_MEDIA) {
            match crate::v4l2::V4l2Backend::probe() {
                Ok(backend) => parts.push(Arc::new(backend)),
                Err(e) => absent.push(e),
            }
        }
        #[cfg(feature = "webos")]
        if wanted(WEBOS_MEDIA) {
            match crate::webos::WebosBackend::probe() {
                Ok(backend) => parts.push(Arc::new(backend)),
                Err(e) => absent.push(e),
            }
        }
        Self { parts, absent }
    }

    pub fn probe_on(target: &crate::DeviceTarget) -> Self {
        #[allow(unused_mut)]
        let mut parts: Vec<Arc<dyn Backend>> = Vec::new();
        #[allow(unused_mut)]
        let mut absent = Vec::new();
        #[cfg(all(feature = "nvidia", target_pointer_width = "64"))]
        match crate::nvidia::NvidiaBackend::probe_device(target) {
            Ok(backend) => parts.push(Arc::new(backend)),
            Err(e) => absent.push(e),
        }
        #[cfg(feature = "vaapi")]
        {
            let vaapi = crate::vaapi::VaapiBackend::probe_device(target);
            if vaapi.capabilities().entries.is_empty() {
                absent.push(Error::no_hardware(vaapi.status().to_string()));
            } else {
                parts.push(Arc::new(vaapi));
            }
        }
        #[cfg(not(any(feature = "nvidia", feature = "vaapi")))]
        let _ = target;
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
        if self.absent.is_empty() {
            return Error::no_hardware("no hardware backend is built into this binary");
        }
        let reasons: Vec<&str> = self.absent.iter().map(|e| e.message.as_str()).collect();
        Error::no_hardware(format!(
            "no hardware media path on this machine: {}",
            reasons.join("; ")
        ))
    }

    fn pick(
        &self,
        media: Media,
        direction: Direction,
        config: &impl ConfigInfo,
    ) -> Result<&Arc<dyn Backend>> {
        if self.parts.is_empty() {
            if media != Media::Video {
                self.capabilities().check(media, direction, config)?;
            }
            return Err(self.no_hardware());
        }
        let mut last = None;
        for part in &self.parts {
            match part.capabilities().check(media, direction, config) {
                Ok(()) => return Ok(part),
                Err(e) => last = Some(e),
            }
        }
        Err(last.expect("parts is not empty"))
    }
}

impl Backend for LinuxBackend {
    fn name(&self) -> &str {
        "linux"
    }

    fn capabilities(&self) -> Capabilities {
        let mut caps = Capabilities::empty("linux");
        for part in &self.parts {
            let part_caps = part.capabilities();
            for mut entry in part_caps.entries {
                if entry.provider.is_empty() {
                    entry.provider = part_caps.backend.clone();
                }
                let duplicate = caps.entries.iter().any(|e| {
                    e.media == entry.media
                        && e.direction == entry.direction
                        && e.codec == entry.codec
                        && e.implementation == entry.implementation
                        && e.provider == entry.provider
                        && e.native == entry.native
                });
                if !duplicate {
                    caps.entries.push(entry);
                }
            }
        }
        caps
    }

    fn probe_video_encoder(
        &self,
        config: &VideoEncoderConfig,
        probe: Option<EncodeProbe>,
    ) -> Vec<EncoderCandidate> {
        let mut candidates: Vec<EncoderCandidate> = self
            .parts
            .iter()
            .flat_map(|part| part.probe_video_encoder(config, probe))
            .collect();
        candidates.extend(
            self.absent
                .iter()
                .map(|e| EncoderCandidate::from_error("linux", e)),
        );
        if candidates.is_empty() {
            candidates.push(EncoderCandidate::from_error("linux", &self.no_hardware()));
        }
        candidates
    }

    fn open_video_decoder(&self, config: VideoDecoderConfig) -> Result<Box<VideoDecoder>> {
        self.pick(Media::Video, Direction::Decode, &config)?
            .open_video_decoder(config)
    }

    fn open_video_encoder(&self, config: VideoEncoderConfig) -> Result<Box<VideoEncoder>> {
        self.pick(Media::Video, Direction::Encode, &config)?
            .open_video_encoder(config)
    }

    fn open_image_decoder(&self, config: ImageDecoderConfig) -> Result<Box<ImageDecoder>> {
        self.pick(Media::Image, Direction::Decode, &config)?
            .open_image_decoder(config)
    }

    fn open_image_encoder(&self, config: ImageEncoderConfig) -> Result<Box<ImageEncoder>> {
        self.pick(Media::Image, Direction::Encode, &config)?
            .open_image_encoder(config)
    }

    fn open_presented_video_decoder(
        &self,
        config: PresentedVideoDecoderConfig,
    ) -> Result<Box<PresentedVideoDecoder>> {
        self.pick(Media::Video, Direction::Decode, &config)?
            .open_presented_video_decoder(config)
    }

    fn open_presented_audio_decoder(
        &self,
        config: PresentedAudioDecoderConfig,
    ) -> Result<Box<PresentedAudioDecoder>> {
        self.pick(Media::Audio, Direction::Decode, &config)?
            .open_presented_audio_decoder(config)
    }
}

pub fn backend() -> Arc<dyn Backend> {
    Arc::new(LinuxBackend::probe())
}
