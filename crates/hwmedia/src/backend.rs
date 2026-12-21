use crate::caps::Capabilities;
use crate::codec::{Direction, Media};
use crate::encoder_probe::{probe_entries, EncodeProbe, EncoderCandidate};
use crate::config::{
    AudioDecoderConfig, AudioEncoderConfig, ImageDecoderConfig, ImageEncoderConfig,
    VideoDecoderConfig, VideoEncoderConfig,
};
use crate::error::{Error, Layer, Result};
use crate::instance::{
    AudioDecoder, AudioEncoder, ImageDecoder, ImageEncoder, VideoDecoder, VideoEncoder,
};
use crate::present::{
    PresentedAudioDecoder, PresentedAudioDecoderConfig, PresentedVideoDecoder,
    PresentedVideoDecoderConfig,
};

fn not_built(backend: &str, what: &str) -> Error {
    Error::unsupported(
        Layer::Backend,
        format!("the {backend} backend has no {what} yet"),
    )
}

pub trait Backend: Send + Sync {
    fn name(&self) -> &str;

    fn capabilities(&self) -> Capabilities;

    fn probe_video_encoder(
        &self,
        config: &VideoEncoderConfig,
        probe: Option<EncodeProbe>,
    ) -> Vec<EncoderCandidate> {
        probe_entries(self, &self.capabilities(), config, probe)
    }

    fn open_video_decoder(&self, config: VideoDecoderConfig) -> Result<Box<VideoDecoder>> {
        self.capabilities()
            .check(Media::Video, Direction::Decode, &config)?;
        Err(not_built(self.name(), "video decoder"))
    }

    fn open_video_encoder(&self, config: VideoEncoderConfig) -> Result<Box<VideoEncoder>> {
        self.capabilities()
            .check(Media::Video, Direction::Encode, &config)?;
        Err(not_built(self.name(), "video encoder"))
    }

    fn open_audio_decoder(&self, config: AudioDecoderConfig) -> Result<Box<AudioDecoder>> {
        self.capabilities()
            .check(Media::Audio, Direction::Decode, &config)?;
        Err(not_built(self.name(), "audio decoder"))
    }

    fn open_audio_encoder(&self, config: AudioEncoderConfig) -> Result<Box<AudioEncoder>> {
        self.capabilities()
            .check(Media::Audio, Direction::Encode, &config)?;
        Err(not_built(self.name(), "audio encoder"))
    }

    fn open_image_decoder(&self, config: ImageDecoderConfig) -> Result<Box<ImageDecoder>> {
        self.capabilities()
            .check(Media::Image, Direction::Decode, &config)?;
        Err(not_built(self.name(), "image decoder"))
    }

    fn open_image_encoder(&self, config: ImageEncoderConfig) -> Result<Box<ImageEncoder>> {
        self.capabilities()
            .check(Media::Image, Direction::Encode, &config)?;
        Err(not_built(self.name(), "image encoder"))
    }
    fn open_presented_video_decoder(
        &self,
        config: PresentedVideoDecoderConfig,
    ) -> Result<Box<PresentedVideoDecoder>> {
        self.capabilities()
            .check(Media::Video, Direction::Decode, &config)?;
        Err(not_built(self.name(), "presented video decoder"))
    }

    fn open_presented_audio_decoder(
        &self,
        config: PresentedAudioDecoderConfig,
    ) -> Result<Box<PresentedAudioDecoder>> {
        self.capabilities()
            .check(Media::Audio, Direction::Decode, &config)?;
        Err(not_built(self.name(), "presented audio decoder"))
    }
}

pub struct EmptyBackend {
    name: String,
}

impl EmptyBackend {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into() }
    }
}

impl Backend for EmptyBackend {
    fn name(&self) -> &str {
        &self.name
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::empty(self.name.clone())
    }
}
