use std::sync::{Arc, OnceLock};

use crate::{
    AudioDecoder, AudioDecoderConfig, AudioEncoder, AudioEncoderConfig, Backend, Capabilities,
    ConfigInfo, Direction, Error, ImageDecoder, ImageDecoderConfig, ImageEncoder,
    ImageEncoderConfig, Implementation, Layer, Media, PresentedVideoDecoder,
    PresentedVideoDecoderConfig, Result, VideoDecoder, VideoDecoderConfig, VideoEncoder,
    VideoEncoderConfig,
};

use crate::android::audio::{AudioDecoderAdapter, AudioEncoderAdapter};
use crate::android::engine::Adapter;
use crate::android::ffi::{Codec, Format};
use crate::android::formats::mime;
use crate::android::instance::{always_key, chunk_is_key, open, McInstance};
use crate::android::probe::{candidates, probe};
use crate::android::slots::{Slots, Slotted};
use crate::android::tunnel::tunnel_of;
use crate::android::tunneled::{tunnel_format, TunnelAdapter, TunneledInstance};
use crate::android::video::{VideoDecoderAdapter, VideoEncoderAdapter};

static PROBED: OnceLock<Capabilities> = OnceLock::new();
static SLOTS: OnceLock<Arc<Slots>> = OnceLock::new();

pub struct AndroidBackend {
    caps: Capabilities,
    slots: Arc<Slots>,
}

impl Default for AndroidBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl AndroidBackend {
    pub fn new() -> Self {
        Self {
            caps: PROBED.get_or_init(probe).clone(),
            slots: SLOTS.get_or_init(|| Arc::new(Slots::default())).clone(),
        }
    }

    fn limit(&self, media: Media, direction: Direction, codec: &crate::Codec) -> u32 {
        self.caps
            .max_instances(media, direction, codec)
            .unwrap_or(0)
    }

    #[allow(clippy::too_many_arguments)]
    fn start<A: Adapter>(
        &self,
        direction: Direction,
        config: &impl ConfigInfo,
        format: &Format,
        adapter: A,
        keyed: bool,
        is_key: fn(&A::In) -> bool,
        tunneled_only: bool,
    ) -> Result<Slotted<McInstance<A>>> {
        let codec = config.codec();
        let media = codec.media().unwrap_or(Media::Video);
        let mime = mime(codec).ok_or_else(|| {
            Error::unsupported(Layer::Backend, format!("{codec} has no MediaCodec type"))
        })?;
        let slot = self
            .slots
            .take(direction, codec, self.limit(media, direction, codec))?;
        let mut list = candidates(mime, direction);
        list.sort_by_key(|c| c.implementation != Implementation::Hardware);
        let mut last = Error::unsupported(Layer::Os, format!("no MediaCodec for {mime}"));
        for candidate in list {
            if tunneled_only && !candidate.tunneled {
                last = Error::unsupported(
                    Layer::Capability,
                    format!("{} does not offer tunneled playback", candidate.name),
                );
                continue;
            }
            if candidate.implementation == Implementation::NotHardware
                && !config.allow_not_hardware()
            {
                last = Error::no_hardware(format!(
                    "{} is the only {codec} codec and it is not hardware",
                    candidate.name
                ));
                continue;
            }
            let handle = match Codec::named(&candidate.name) {
                Ok(h) => h,
                Err(e) => {
                    last = e;
                    continue;
                }
            };
            let encode = direction == Direction::Encode;
            return open(handle, format.duplicate()?, encode, adapter, keyed, is_key)
                .map(|inst| Slotted::new(inst, slot));
        }
        Err(last)
    }
}

impl Backend for AndroidBackend {
    fn name(&self) -> &str {
        "android"
    }

    fn capabilities(&self) -> Capabilities {
        self.caps.clone()
    }

    fn open_video_decoder(&self, config: VideoDecoderConfig) -> Result<Box<VideoDecoder>> {
        self.caps.check(Media::Video, Direction::Decode, &config)?;
        let format = crate::android::video::decoder_format(&config)?;
        let adapter = VideoDecoderAdapter::new(&config)?;
        Ok(Box::new(self.start(
            Direction::Decode,
            &config,
            &format,
            adapter,
            true,
            chunk_is_key,
            false,
        )?))
    }

    fn open_presented_video_decoder(
        &self,
        config: PresentedVideoDecoderConfig,
    ) -> Result<Box<PresentedVideoDecoder>> {
        self.caps.check(Media::Video, Direction::Decode, &config)?;
        let (audio_session_id, window) = tunnel_of(&config)?;
        let format = tunnel_format(&config.decoder, audio_session_id)?;
        let adapter = TunnelAdapter::new(&config, window)?;
        let inner = self.start(
            Direction::Decode,
            &config,
            &format,
            adapter,
            true,
            chunk_is_key,
            true,
        )?;
        Ok(Box::new(TunneledInstance::new(inner, config.target)))
    }

    fn open_video_encoder(&self, config: VideoEncoderConfig) -> Result<Box<VideoEncoder>> {
        self.caps.check(Media::Video, Direction::Encode, &config)?;
        let format = crate::android::video::encoder_format(&config)?;
        let adapter = VideoEncoderAdapter::new(&config);
        Ok(Box::new(self.start(
            Direction::Encode,
            &config,
            &format,
            adapter,
            false,
            always_key,
            false,
        )?))
    }

    fn open_audio_decoder(&self, config: AudioDecoderConfig) -> Result<Box<AudioDecoder>> {
        self.caps.check(Media::Audio, Direction::Decode, &config)?;
        let format = crate::android::audio::decoder_format(&config)?;
        let adapter = AudioDecoderAdapter::new(&config);
        Ok(Box::new(self.start(
            Direction::Decode,
            &config,
            &format,
            adapter,
            false,
            chunk_is_key,
            false,
        )?))
    }

    fn open_audio_encoder(&self, config: AudioEncoderConfig) -> Result<Box<AudioEncoder>> {
        self.caps.check(Media::Audio, Direction::Encode, &config)?;
        let format = crate::android::audio::encoder_format(&config)?;
        let adapter = AudioEncoderAdapter::new(&config);
        Ok(Box::new(self.start(
            Direction::Encode,
            &config,
            &format,
            adapter,
            false,
            always_key,
            false,
        )?))
    }

    fn open_image_decoder(&self, config: ImageDecoderConfig) -> Result<Box<ImageDecoder>> {
        self.caps.check(Media::Image, Direction::Decode, &config)?;
        crate::android::images::open_decoder(config)
    }

    fn open_image_encoder(&self, config: ImageEncoderConfig) -> Result<Box<ImageEncoder>> {
        self.caps.check(Media::Image, Direction::Encode, &config)?;
        crate::android::images::open_encoder(config)
    }
}
