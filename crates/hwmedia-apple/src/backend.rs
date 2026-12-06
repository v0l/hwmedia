use hwmedia_core::{
    Backend, Capabilities, Direction, Media, Result, VideoDecoder, VideoDecoderConfig,
    VideoEncoder, VideoEncoderConfig,
};

use crate::decoder::VtVideoDecoder;
use crate::encoder::{EncoderOptions, VtVideoEncoder};

pub(crate) struct AppleBackend {
    caps: Capabilities,
}

impl AppleBackend {
    pub(crate) fn new() -> Self {
        Self {
            caps: crate::probe::probe(),
        }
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
        Ok(Box::new(VtVideoDecoder::open(config)?))
    }

    fn open_video_encoder(&self, config: VideoEncoderConfig) -> Result<Box<VideoEncoder>> {
        self.caps.check(Media::Video, Direction::Encode, &config)?;
        Ok(Box::new(VtVideoEncoder::open(
            config,
            EncoderOptions::default(),
        )?))
    }
}
