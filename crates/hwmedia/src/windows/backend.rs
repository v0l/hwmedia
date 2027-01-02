use std::sync::{Arc, OnceLock};

use crate::{
    AudioDecoder, AudioDecoderConfig, AudioEncoder, AudioEncoderConfig, Backend, Capabilities,
    Chunk, Codec, Direction, Error, FrameData, ImageDecoder, ImageDecoderConfig, ImageEncoder,
    ImageEncoderConfig, Layer, Media, PixelFormat, Result, VideoDecoder, VideoDecoderConfig,
    VideoEncoder, VideoEncoderConfig, VideoEncoderInput,
};

use crate::slots::{Slots, Slotted};
use crate::windows::handle::{spawn, Handle};

static PROBED: OnceLock<crate::windows::probe::Probed> = OnceLock::new();
static SLOTS: OnceLock<Arc<Slots>> = OnceLock::new();

fn probed() -> &'static crate::windows::probe::Probed {
    PROBED.get_or_init(crate::windows::probe::probe)
}

pub(crate) fn notes() -> Vec<String> {
    probed().notes.clone()
}

const DECODE_INPUT: usize = 4;
const DECODE_OUTPUT: usize = 8;
const ENCODE_INPUT: usize = 4;
const ENCODE_OUTPUT: usize = 8;

fn check_frame(input: &VideoEncoderInput, width: u32, height: u32, bit_depth: u8) -> Result<()> {
    if input.frame.width != width || input.frame.height != height {
        return Err(Error::invalid_config(format!(
            "frame is {}x{} but the encoder is {}x{}",
            input.frame.width, input.frame.height, width, height
        )));
    }
    let wanted = if bit_depth > 8 {
        PixelFormat::P010
    } else {
        PixelFormat::Nv12
    };
    match &input.frame.data {
        FrameData::Cpu { format, .. } if *format == wanted => Ok(()),
        FrameData::Cpu { format, .. } => Err(Error::unsupported(
            Layer::Backend,
            format!("encoder wants {wanted:?} frames, got {format:?}"),
        )),
        FrameData::Native(_) => Err(Error::unsupported(
            Layer::Backend,
            "native frames are not accepted by this encoder",
        )),
    }
}

pub(crate) struct WindowsBackend {
    caps: Capabilities,
    slots: Arc<Slots>,
}

impl WindowsBackend {
    pub(crate) fn new() -> Self {
        Self {
            caps: probed().capabilities.clone(),
            slots: SLOTS.get_or_init(|| Arc::new(Slots::default())).clone(),
        }
    }

    fn limit(&self, direction: Direction, codec: &Codec) -> u32 {
        self.caps
            .max_instances(Media::Video, direction, codec)
            .unwrap_or(0)
    }
}

impl Backend for WindowsBackend {
    fn name(&self) -> &str {
        "windows"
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
        let worker = spawn(
            DECODE_INPUT,
            DECODE_OUTPUT,
            true,
            move || crate::windows::video_decoder::VideoDecodeStep::open(&config),
            crate::windows::drive::drive,
        )?;
        Ok(Box::new(Slotted::new(
            Handle::new(worker, |_| Ok(()), |c: &Chunk| c.key),
            slot,
        )))
    }

    fn open_video_encoder(&self, config: VideoEncoderConfig) -> Result<Box<VideoEncoder>> {
        self.caps.check(Media::Video, Direction::Encode, &config)?;
        let slot = self.slots.take(
            Direction::Encode,
            &config.codec,
            self.limit(Direction::Encode, &config.codec),
        )?;
        let (width, height, bit_depth) = (config.width, config.height, config.bit_depth);
        let worker = spawn(
            ENCODE_INPUT,
            ENCODE_OUTPUT,
            false,
            move || crate::windows::video_encoder::VideoEncodeStep::open(&config),
            crate::windows::drive::drive,
        )?;
        Ok(Box::new(Slotted::new(
            Handle::new(
                worker,
                move |i: &VideoEncoderInput| check_frame(i, width, height, bit_depth),
                |_| true,
            ),
            slot,
        )))
    }

    fn open_audio_decoder(&self, config: AudioDecoderConfig) -> Result<Box<AudioDecoder>> {
        self.caps.check(Media::Audio, Direction::Decode, &config)?;
        let slot = self.slots.take(Direction::Decode, &config.codec, 0)?;
        let worker = spawn(
            DECODE_INPUT,
            DECODE_OUTPUT,
            false,
            move || crate::windows::audio::AacDecodeStep::open(&config),
            crate::windows::drive::drive,
        )?;
        Ok(Box::new(Slotted::new(
            Handle::new(worker, |_| Ok(()), |_| true),
            slot,
        )))
    }

    fn open_audio_encoder(&self, config: AudioEncoderConfig) -> Result<Box<AudioEncoder>> {
        self.caps.check(Media::Audio, Direction::Encode, &config)?;
        let slot = self.slots.take(Direction::Encode, &config.codec, 0)?;
        let worker = spawn(
            ENCODE_INPUT,
            ENCODE_OUTPUT,
            false,
            move || crate::windows::audio::AacEncodeStep::open(&config),
            crate::windows::drive::drive,
        )?;
        Ok(Box::new(Slotted::new(
            Handle::new(worker, |_| Ok(()), |_| true),
            slot,
        )))
    }

    fn open_image_decoder(&self, config: ImageDecoderConfig) -> Result<Box<ImageDecoder>> {
        self.caps.check(Media::Image, Direction::Decode, &config)?;
        let slot = self.slots.take(Direction::Decode, &config.codec, 0)?;
        let cfg = config.clone();
        let worker = spawn(
            2,
            4,
            false,
            move || crate::windows::wic::ImageDecodeStep::open(&cfg),
            crate::windows::drive::drive,
        )?;
        Ok(Box::new(Slotted::new(
            Handle::new(worker, |_| Ok(()), |_| true),
            slot,
        )))
    }

    fn open_image_encoder(&self, config: ImageEncoderConfig) -> Result<Box<ImageEncoder>> {
        self.caps.check(Media::Image, Direction::Encode, &config)?;
        let slot = self.slots.take(Direction::Encode, &config.codec, 0)?;
        let cfg = config.clone();
        let worker = spawn(
            2,
            4,
            false,
            move || crate::windows::wic::ImageEncodeStep::open(&cfg),
            crate::windows::drive::drive,
        )?;
        Ok(Box::new(Slotted::new(
            Handle::new(worker, |_| Ok(()), |_| true),
            slot,
        )))
    }
}
