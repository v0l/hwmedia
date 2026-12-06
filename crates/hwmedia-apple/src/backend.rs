use std::sync::{Arc, OnceLock};

use hwmedia_core::{
    AudioDecoder, AudioDecoderConfig, AudioEncoder, AudioEncoderConfig, Backend, Capabilities,
    ConfigInfo, Direction, Implementation, Media, Result, VideoDecoder, VideoDecoderConfig,
    VideoEncoder, VideoEncoderConfig,
};

use crate::decoder::VtVideoDecoder;
use crate::encoder::{EncoderOptions, VtVideoEncoder};
use crate::slots::{Slots, Slotted};

static PROBED: OnceLock<Capabilities> = OnceLock::new();
static SLOTS: OnceLock<Arc<Slots>> = OnceLock::new();

pub(crate) struct AppleBackend {
    caps: Capabilities,
    slots: Arc<Slots>,
}

impl AppleBackend {
    pub(crate) fn new() -> Self {
        Self {
            caps: PROBED.get_or_init(crate::probe::probe).clone(),
            slots: SLOTS.get_or_init(|| Arc::new(Slots::default())).clone(),
        }
    }

    fn limit(&self, direction: Direction, codec: &hwmedia_core::Codec) -> u32 {
        self.caps
            .max_instances(Media::Video, direction, codec)
            .unwrap_or(0)
    }

    fn audio_is_hardware(&self, direction: Direction, config: &impl ConfigInfo) -> bool {
        self.caps
            .find(Media::Audio, direction, config.codec())
            .iter()
            .any(|entry| {
                entry.implementation == Implementation::Hardware && config.fits(entry).is_ok()
            })
    }

    pub(crate) fn open_encoder(
        &self,
        config: VideoEncoderConfig,
        options: EncoderOptions,
    ) -> Result<Box<VideoEncoder>> {
        self.caps.check(Media::Video, Direction::Encode, &config)?;
        let slot = self.slots.take(
            Direction::Encode,
            &config.codec,
            self.limit(Direction::Encode, &config.codec),
        )?;
        Ok(Box::new(Slotted::new(
            VtVideoEncoder::open(config, options)?,
            slot,
        )))
    }
}

impl Backend for AppleBackend {
    fn name(&self) -> &str {
        "apple"
    }

    fn capabilities(&self) -> Capabilities {
        self.caps.clone()
    }

    fn open_video_decoder(&self, config: VideoDecoderConfig) -> Result<Box<VideoDecoder>> {
        self.caps.check(Media::Video, Direction::Decode, &config)?;
        let slot = self.slots.take(
            Direction::Decode,
            &config.codec,
            self.limit(Direction::Decode, &config.codec),
        )?;
        Ok(Box::new(Slotted::new(VtVideoDecoder::open(config)?, slot)))
    }

    fn open_video_encoder(&self, config: VideoEncoderConfig) -> Result<Box<VideoEncoder>> {
        self.open_encoder(config, EncoderOptions::default())
    }

    fn open_audio_decoder(&self, config: AudioDecoderConfig) -> Result<Box<AudioDecoder>> {
        self.caps.check(Media::Audio, Direction::Decode, &config)?;
        let hardware = self.audio_is_hardware(Direction::Decode, &config);
        Ok(Box::new(crate::audio::decoder::open_decoder(
            config, hardware,
        )?))
    }

    fn open_audio_encoder(&self, config: AudioEncoderConfig) -> Result<Box<AudioEncoder>> {
        self.caps.check(Media::Audio, Direction::Encode, &config)?;
        let hardware = self.audio_is_hardware(Direction::Encode, &config);
        Ok(Box::new(crate::audio::encoder::open_encoder(
            config, hardware,
        )?))
    }
}
