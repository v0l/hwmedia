use std::sync::{Arc, Mutex};

use crate::{
    AudioDecoder, AudioDecoderConfig, AudioEncoder, AudioEncoderConfig, Backend, Capabilities,
    ChromaFormat, Codec, CodecCaps, Direction, ImageDecoder, ImageDecoderConfig, Implementation,
    Media, RateControl, Result, VideoDecoder, VideoDecoderConfig, VideoEncoder, VideoEncoderConfig,
};
use wasm_bindgen_futures::JsFuture;
use web_sys::HardwareAcceleration;

use crate::web::{audio, image, strings, video};

const VIDEO_CODECS: [Codec; 5] = [Codec::H264, Codec::Hevc, Codec::Av1, Codec::Vp8, Codec::Vp9];
const AUDIO_CODECS: [Codec; 5] = [
    Codec::Aac,
    Codec::Opus,
    Codec::Flac,
    Codec::Mp3,
    Codec::Alac,
];
const IMAGE_CODECS: [Codec; 5] = [
    Codec::Jpeg,
    Codec::Png,
    Codec::Webp,
    Codec::Avif,
    Codec::Heic,
];
const SIZES: [(u32, u32); 3] = [(1920, 1080), (3840, 2160), (7680, 4320)];
const CHANNELS: [u32; 3] = [2, 6, 8];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeLine {
    pub media: Media,
    pub direction: Direction,
    pub codec: Codec,
    pub codec_string: String,
    pub hardware: bool,
    pub any: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ProbeReport {
    pub lines: Vec<ProbeLine>,
}

impl ProbeReport {
    pub fn text(&self) -> String {
        let mut out = String::new();
        for l in &self.lines {
            out.push_str(&format!(
                "{:?} {:?} {} ({}): prefer-hardware={} no-preference={}\n",
                l.media, l.direction, l.codec, l.codec_string, l.hardware, l.any
            ));
        }
        out
    }
}

async fn supported(promise: js_sys::Promise) -> bool {
    match JsFuture::from(promise).await {
        Ok(value) => js_sys::Reflect::get(&value, &"supported".into())
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        Err(_) => false,
    }
}

fn has_global(name: &str) -> bool {
    js_sys::Reflect::get(&js_sys::global(), &name.into())
        .map(|v| !v.is_undefined())
        .unwrap_or(false)
}

async fn video_decode_ok(codec: &str, size: (u32, u32), accel: HardwareAcceleration) -> bool {
    let config = web_sys::VideoDecoderConfig::new(codec);
    config.set_coded_width(size.0);
    config.set_coded_height(size.1);
    config.set_hardware_acceleration(accel);
    supported(web_sys::VideoDecoder::is_config_supported(&config).unchecked_into_promise()).await
}

async fn video_encode_ok(codec: &str, size: (u32, u32), accel: HardwareAcceleration) -> bool {
    let config = web_sys::VideoEncoderConfig::new(codec, size.1, size.0);
    config.set_bitrate(5_000_000);
    config.set_framerate(30.0);
    config.set_hardware_acceleration(accel);
    supported(web_sys::VideoEncoder::is_config_supported(&config).unchecked_into_promise()).await
}

trait IntoPromise {
    fn unchecked_into_promise(self) -> js_sys::Promise;
}

impl<T: wasm_bindgen::JsCast> IntoPromise for T {
    fn unchecked_into_promise(self) -> js_sys::Promise {
        self.unchecked_into()
    }
}

async fn video_entry(
    codec: &Codec,
    direction: Direction,
    report: &mut ProbeReport,
) -> Option<CodecCaps> {
    let string = strings::video_codec_string(codec, None, None, 8, 1920, 1080, &[]).ok()?;
    let probe = |size, accel| {
        let string = string.clone();
        async move {
            match direction {
                Direction::Decode => video_decode_ok(&string, size, accel).await,
                Direction::Encode => video_encode_ok(&string, size, accel).await,
            }
        }
    };
    let hardware = probe(SIZES[0], HardwareAcceleration::PreferHardware).await;
    let any = hardware || probe(SIZES[0], HardwareAcceleration::NoPreference).await;
    report.lines.push(ProbeLine {
        media: Media::Video,
        direction,
        codec: codec.clone(),
        codec_string: string.clone(),
        hardware,
        any,
    });
    if !any {
        return None;
    }
    let (implementation, accel) = if hardware {
        let claim = if super::is_firefox() {
            Implementation::Unverified
        } else {
            Implementation::Hardware
        };
        (claim, HardwareAcceleration::PreferHardware)
    } else {
        (
            Implementation::NotHardware,
            HardwareAcceleration::NoPreference,
        )
    };
    let mut entry = CodecCaps::new(Media::Video, direction, codec.clone(), implementation);
    entry.max_width = SIZES[0].0;
    entry.max_height = SIZES[0].1;
    for size in &SIZES[1..] {
        if probe(*size, accel).await {
            entry.max_width = size.0;
            entry.max_height = size.1;
        } else {
            break;
        }
    }
    entry.bit_depths = vec![8];
    entry.chroma_formats = vec![ChromaFormat::Yuv420];
    entry.low_latency = true;
    if direction == Direction::Encode {
        entry.rate_control = vec![RateControl::Vbr, RateControl::Cbr];
        entry.max_temporal_layers = 1;
    }
    Some(entry)
}

async fn audio_entry(
    codec: &Codec,
    direction: Direction,
    report: &mut ProbeReport,
) -> Option<CodecCaps> {
    let string = strings::audio_codec_string(codec).ok()?;
    let probe = |channels: u32| {
        let string = string.clone();
        async move {
            match direction {
                Direction::Decode => {
                    let config = web_sys::AudioDecoderConfig::new(&string, channels, 48000);
                    supported(
                        web_sys::AudioDecoder::is_config_supported(&config)
                            .unchecked_into_promise(),
                    )
                    .await
                }
                Direction::Encode => {
                    let config = web_sys::AudioEncoderConfig::new(&string, channels, 48000);
                    config.set_bitrate(128_000);
                    supported(
                        web_sys::AudioEncoder::is_config_supported(&config)
                            .unchecked_into_promise(),
                    )
                    .await
                }
            }
        }
    };
    let stereo = probe(2).await;
    report.lines.push(ProbeLine {
        media: Media::Audio,
        direction,
        codec: codec.clone(),
        codec_string: string.clone(),
        hardware: false,
        any: stereo,
    });
    if !stereo {
        return None;
    }
    let mut entry = CodecCaps::new(
        Media::Audio,
        direction,
        codec.clone(),
        Implementation::NotHardware,
    );
    entry.max_channels = 2;
    for channels in &CHANNELS[1..] {
        if probe(*channels).await {
            entry.max_channels = *channels as u16;
        } else {
            break;
        }
    }
    Some(entry)
}

async fn image_entry(codec: &Codec, report: &mut ProbeReport) -> Option<CodecCaps> {
    let mime = strings::mime_type(codec)?;
    let ok = if has_global("ImageDecoder") {
        match web_sys::ImageDecoder::is_type_supported(mime).await {
            Ok(v) => v.as_bool().unwrap_or(false),
            Err(_) => false,
        }
    } else {
        false
    };
    report.lines.push(ProbeLine {
        media: Media::Image,
        direction: Direction::Decode,
        codec: codec.clone(),
        codec_string: mime.to_string(),
        hardware: false,
        any: ok,
    });
    ok.then(|| {
        CodecCaps::new(
            Media::Image,
            Direction::Decode,
            codec.clone(),
            Implementation::NotHardware,
        )
    })
}

#[derive(Clone)]
pub struct WebBackend {
    caps: Arc<Mutex<Capabilities>>,
    report: Arc<Mutex<ProbeReport>>,
}

impl WebBackend {
    pub fn new() -> Self {
        Self {
            caps: Arc::new(Mutex::new(Capabilities::empty("web"))),
            report: Arc::new(Mutex::new(ProbeReport::default())),
        }
    }

    pub fn is_probed(&self) -> bool {
        !self.report.lock().unwrap().lines.is_empty()
    }

    pub fn report(&self) -> ProbeReport {
        self.report.lock().unwrap().clone()
    }

    pub async fn probe(&self) -> Capabilities {
        let mut report = ProbeReport::default();
        let mut caps = Capabilities::empty("web");
        if has_global("VideoDecoder") && has_global("VideoEncoder") {
            for codec in &VIDEO_CODECS {
                for direction in [Direction::Decode, Direction::Encode] {
                    if let Some(entry) = video_entry(codec, direction, &mut report).await {
                        caps.entries.push(entry);
                    }
                }
            }
        }
        if has_global("AudioDecoder") && has_global("AudioEncoder") {
            for codec in &AUDIO_CODECS {
                for direction in [Direction::Decode, Direction::Encode] {
                    if let Some(entry) = audio_entry(codec, direction, &mut report).await {
                        caps.entries.push(entry);
                    }
                }
            }
        }
        for codec in &IMAGE_CODECS {
            if let Some(entry) = image_entry(codec, &mut report).await {
                caps.entries.push(entry);
            }
        }
        *self.caps.lock().unwrap() = caps.clone();
        *self.report.lock().unwrap() = report;
        caps
    }
}

impl Default for WebBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl Backend for WebBackend {
    fn name(&self) -> &str {
        "web"
    }

    fn capabilities(&self) -> Capabilities {
        self.caps.lock().unwrap().clone()
    }

    fn open_video_decoder(&self, config: VideoDecoderConfig) -> Result<Box<VideoDecoder>> {
        self.capabilities()
            .check(Media::Video, Direction::Decode, &config)?;
        Ok(Box::new(video::open_decoder(config)?))
    }

    fn open_video_encoder(&self, config: VideoEncoderConfig) -> Result<Box<VideoEncoder>> {
        self.capabilities()
            .check(Media::Video, Direction::Encode, &config)?;
        Ok(Box::new(video::open_encoder(config)?))
    }

    fn open_audio_decoder(&self, config: AudioDecoderConfig) -> Result<Box<AudioDecoder>> {
        self.capabilities()
            .check(Media::Audio, Direction::Decode, &config)?;
        Ok(Box::new(audio::open_decoder(config)?))
    }

    fn open_audio_encoder(&self, config: AudioEncoderConfig) -> Result<Box<AudioEncoder>> {
        self.capabilities()
            .check(Media::Audio, Direction::Encode, &config)?;
        Ok(Box::new(audio::open_encoder(config)?))
    }

    fn open_image_decoder(&self, config: ImageDecoderConfig) -> Result<Box<ImageDecoder>> {
        self.capabilities()
            .check(Media::Image, Direction::Decode, &config)?;
        Ok(Box::new(image::open_decoder(config)?))
    }
}

static BACKEND: Mutex<Option<WebBackend>> = Mutex::new(None);

pub fn shared_backend() -> WebBackend {
    let mut slot = BACKEND.lock().unwrap();
    slot.get_or_insert_with(WebBackend::new).clone()
}

pub async fn probe() -> Capabilities {
    shared_backend().probe().await
}
