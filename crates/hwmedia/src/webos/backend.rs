use std::sync::Arc;

use crate::{
    Backend, Capabilities, Codec, Direction, Error, Layer, Media, PresentTarget,
    PresentedAudioDecoder, PresentedAudioDecoderConfig, PresentedVideoDecoder,
    PresentedVideoDecoderConfig, Result,
};

use crate::webos::device::{self, DeviceReading};
use crate::webos::ffi::{Abi, Api};
use crate::webos::instance::{audio_config_of, Kind, WebosPresented};
use crate::webos::offer;
use crate::webos::pipeline::StarfishApi;
use crate::webos::session::{AudioSetup, Shared, VideoSetup};
use crate::webos::starfish::{self, AudioFormat, LoadSetup, StreamAudio};
use crate::webos::starfish_instance::StarfishPresented;
use crate::webos::starfish_session::{lock, Session, SharedSession};
use crate::webos::starfish_window::StarfishPlacement;
use crate::PresentedInstance;

pub const LIBRARY_ENV: &str = "HWMEDIA_WEBOS_NDL";
pub const APP_ID_ENV: &str = "APPID";
pub const APP_ID_OVERRIDE_ENV: &str = "HWMEDIA_WEBOS_APPID";
pub const LIBRARY_NAMES: [&str; 2] = ["libNDL_directmedia.so.1", "libNDL_directmedia.so"];

const V1_SAMPLE_RATES: [u32; 11] = [
    4000, 8000, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000, 64000,
];
const V2_OPUS_RATES: [u32; 8] = [8000, 12000, 16000, 22050, 24000, 32000, 44100, 48000];

pub const PIPELINE_ENV: &str = "HWMEDIA_WEBOS_PIPELINE";
const NDL_OPUS_CHANNELS: u16 = 6;
const NDL_V1_MAX_WIDTH: u32 = 1920;
const NDL_V1_MAX_HEIGHT: u32 = 1080;
const NDL_V1_AAC_CHANNELS: u16 = 2;

static LAST_STARFISH_REFUSAL: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub fn last_starfish_refusal() -> Option<String> {
    LAST_STARFISH_REFUSAL.lock().ok().and_then(|r| r.clone())
}

pub struct WebosBackend {
    shared: Arc<Shared>,
    abi: Abi,
    library: String,
    release: Option<String>,
    starfish_refusal: std::sync::Mutex<Option<Error>>,
    starfish_session: std::sync::Mutex<std::sync::Weak<std::sync::Mutex<Session>>>,
    starfish_present: std::sync::OnceLock<bool>,
    device: std::sync::OnceLock<DeviceReading>,
}

pub fn webos_release() -> Option<String> {
    let text = std::fs::read_to_string("/var/run/nyx/os_info.json").ok()?;
    let key = "\"webos_release\"";
    let at = text.find(key)? + key.len();
    let rest = &text[at..];
    let open = rest.find('"')? + 1;
    let close = rest[open..].find('"')?;
    Some(rest[open..open + close].to_string())
}

fn candidates() -> Vec<String> {
    if let Ok(path) = std::env::var(LIBRARY_ENV) {
        return vec![path];
    }
    LIBRARY_NAMES.iter().map(|s| s.to_string()).collect()
}

impl WebosBackend {
    pub fn probe() -> Result<Self> {
        let mut last = None;
        for name in candidates() {
            match Self::with_library(&name) {
                Ok(backend) => return Ok(backend),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| Error::no_hardware("no NDL library candidates")))
    }

    pub fn with_library(path: &str) -> Result<Self> {
        Self::with_libraries(path, crate::webos::exported::candidates())
    }

    pub fn with_libraries(path: &str, sdl_candidates: Vec<String>) -> Result<Self> {
        let api = Api::load(path)?;
        let abi = api.abi();
        let app_id = std::env::var(APP_ID_OVERRIDE_ENV)
            .or_else(|_| std::env::var(APP_ID_ENV))
            .unwrap_or_default();
        Ok(Self {
            shared: Arc::new(Shared::new(api, app_id, sdl_candidates)),
            abi,
            library: path.to_string(),
            release: webos_release(),
            starfish_refusal: std::sync::Mutex::new(None),
            starfish_session: std::sync::Mutex::new(std::sync::Weak::new()),
            starfish_present: std::sync::OnceLock::new(),
            device: std::sync::OnceLock::new(),
        })
    }

    fn waiting_starfish_session(&self) -> Option<SharedSession> {
        let session = self.starfish_session.lock().ok()?.upgrade()?;
        let open = {
            let s = lock(&session);
            s.video_is_open() && !s.is_loaded() && !s.has_audio()
        };
        open.then_some(session)
    }

    fn starfish_takes_audio(&self) -> bool {
        if std::env::var(PIPELINE_ENV).as_deref() == Ok("ndl") {
            return false;
        }
        self.waiting_starfish_session().is_some()
            || *self
                .starfish_present
                .get_or_init(crate::webos::pipeline::library_present)
    }

    pub fn starfish_refusal(&self) -> Option<Error> {
        self.starfish_refusal.lock().ok().and_then(|r| r.clone())
    }

    fn open_starfish(
        &self,
        config: &PresentedVideoDecoderConfig,
    ) -> Result<Box<PresentedVideoDecoder>> {
        let PresentTarget::Layer { window, .. } = &config.target else {
            return Err(Error::unsupported(
                Layer::Capability,
                "the Starfish video pipeline takes a layer target",
            ));
        };
        let size = (config.decoder.width, config.decoder.height);
        starfish::codec_name(&config.decoder.codec)?;
        let api = StarfishApi::open()?;
        let (placement, window_id) = match window {
            Some(id) => (StarfishPlacement::caller_owned(size), id.clone()),
            None => {
                let placement = self.shared.starfish_window(size)?;
                let id = placement.window_id().ok_or_else(|| {
                    Error::unsupported(Layer::Backend, "the Starfish video pipeline has no window")
                })?;
                (placement, id)
            }
        };
        let setup = LoadSetup {
            app_id: self.shared.app_id().to_string(),
            window: window_id,
            codec: config.decoder.codec.clone(),
            width: config.decoder.width,
            height: config.decoder.height,
            audio: None,
            dolby_vision: self.dolby_vision_for(&config.decoder),
        };
        starfish::load_payload(&setup)?;
        let hdr = config
            .decoder
            .hdr
            .as_ref()
            .and_then(|hdr| starfish::hdr_payload(hdr, &config.decoder.color));
        let session = Session::shared(Box::new(api), setup, hdr);
        if let Ok(mut slot) = self.starfish_session.lock() {
            *slot = Arc::downgrade(&session);
        }
        let mut decoder =
            StarfishPresented::video(session, Box::new(placement), config.target.clone());
        decoder.set_target(config.target.clone())?;
        Ok(Box::new(decoder))
    }

    pub fn abi(&self) -> Abi {
        self.abi
    }

    pub fn library(&self) -> &str {
        &self.library
    }

    pub fn release(&self) -> Option<&str> {
        self.release.as_deref()
    }

    pub fn multichannel_pcm_callback_present(&self) -> bool {
        self.shared.api.multichannel_pcm_callback
    }

    pub fn device(&self) -> &DeviceReading {
        self.device.get_or_init(|| {
            let started = std::time::Instant::now();
            let reading = device::read_device();
            log::info!(
                "webos: read the TV in {} ms: {}",
                started.elapsed().as_millis(),
                offer::summary(&reading)
            );
            reading
        })
    }

    fn dolby_vision_for(&self, decoder: &crate::VideoDecoderConfig) -> Option<crate::DolbyVision> {
        let dv = decoder.dolby_vision?;
        let offered = self
            .capabilities()
            .find(Media::Video, Direction::Decode, &decoder.codec)
            .iter()
            .any(|e| e.hdr.contains(&crate::HdrFormat::DolbyVision));
        if !offered {
            log::info!(
                "webos: Dolby Vision profile {} is not signalled: the TV does not list Dolby Vision for {}",
                dv.profile,
                decoder.codec
            );
            return None;
        }
        Some(dv)
    }
}

impl Backend for WebosBackend {
    fn name(&self) -> &str {
        "webos"
    }

    fn capabilities(&self) -> Capabilities {
        let mut caps = Capabilities::empty("webos");
        match self.abi {
            Abi::V1 => {
                let mut h264 = offer::video_entry(Codec::H264, NDL_V1_MAX_WIDTH, NDL_V1_MAX_HEIGHT);
                h264.bit_depths = vec![8];
                caps.entries.push(h264);
                caps.entries.push(offer::audio_entry(
                    Codec::Aac,
                    &V1_SAMPLE_RATES,
                    NDL_V1_AAC_CHANNELS,
                ));
            }
            Abi::V2 => {
                let reading = self.device();
                caps.entries.extend(offer::starfish_video_entries(reading));
                let opus_channels = reading
                    .codec_file
                    .as_ref()
                    .ok()
                    .and_then(|f| f.audio("OPUS"))
                    .map_or(NDL_OPUS_CHANNELS, |a| a.channels.min(NDL_OPUS_CHANNELS));
                caps.entries.push(offer::audio_entry(
                    Codec::Opus,
                    &V2_OPUS_RATES,
                    opus_channels,
                ));
                if self.starfish_takes_audio() {
                    caps.entries.extend(offer::starfish_audio_entries(reading));
                }
            }
        }
        caps
    }

    fn open_presented_video_decoder(
        &self,
        config: PresentedVideoDecoderConfig,
    ) -> Result<Box<PresentedVideoDecoder>> {
        self.capabilities()
            .check(Media::Video, Direction::Decode, &config)?;
        let PresentTarget::Layer { window, .. } = &config.target else {
            return Err(Error::unsupported(
                Layer::Capability,
                "the webos video decoder takes a layer target",
            ));
        };
        if self.abi == Abi::V2 && std::env::var(PIPELINE_ENV).as_deref() != Ok("ndl") {
            match self.open_starfish(&config) {
                Ok(decoder) => return Ok(decoder),
                Err(reason) => {
                    if let Ok(mut last) = LAST_STARFISH_REFUSAL.lock() {
                        *last = Some(reason.to_string());
                    }
                    self.starfish_refusal
                        .lock()
                        .map(|mut r| *r = Some(reason))
                        .unwrap_or(())
                }
            }
        }
        self.shared.open_video(
            VideoSetup {
                codec: config.decoder.codec.clone(),
                width: config.decoder.width,
                height: config.decoder.height,
            },
            window.as_deref(),
        )?;
        if let Err(e) = self.shared.place(&config.target) {
            self.shared.close_video();
            return Err(e);
        }
        Ok(Box::new(WebosPresented::new(
            self.shared.clone(),
            Kind::Video,
            config.target,
            None,
        )))
    }

    fn open_presented_audio_decoder(
        &self,
        config: PresentedAudioDecoderConfig,
    ) -> Result<Box<PresentedAudioDecoder>> {
        self.capabilities()
            .check(Media::Audio, Direction::Decode, &config)?;
        if let Some(format) = AudioFormat::of(&config.decoder.codec) {
            let session = self.waiting_starfish_session().ok_or_else(|| {
                Error::invalid_state(
                    "audio joins the Starfish video pipeline: open the video decoder first and the audio decoder before the first video chunk",
                )
            })?;
            let max_channels = self
                .capabilities()
                .find(Media::Audio, Direction::Decode, &config.decoder.codec)
                .iter()
                .map(|e| e.max_channels)
                .find(|c| *c != 0);
            lock(&session).add_audio(StreamAudio {
                max_channels,
                object_audio: config.decoder.object_audio,
                ..StreamAudio::new(format, config.decoder.sample_rate, config.decoder.channels)
            })?;
            return Ok(Box::new(StarfishPresented::audio(session, config.target)));
        }
        self.shared.open_audio(AudioSetup {
            codec: config.decoder.codec.clone(),
            sample_rate: config.decoder.sample_rate,
            channels: config.decoder.channels,
        })?;
        Ok(Box::new(WebosPresented::new(
            self.shared.clone(),
            Kind::Audio,
            config.target,
            audio_config_of(&config.decoder.side_data),
        )))
    }
}

pub struct AbsentBackend {
    reason: Error,
}

impl AbsentBackend {
    pub fn reason(&self) -> &Error {
        &self.reason
    }
}

impl Backend for AbsentBackend {
    fn name(&self) -> &str {
        "webos"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::empty("webos")
    }

    fn open_presented_video_decoder(
        &self,
        _config: PresentedVideoDecoderConfig,
    ) -> Result<Box<PresentedVideoDecoder>> {
        Err(self.reason.clone())
    }

    fn open_presented_audio_decoder(
        &self,
        _config: PresentedAudioDecoderConfig,
    ) -> Result<Box<PresentedAudioDecoder>> {
        Err(self.reason.clone())
    }
}

pub fn backend() -> Arc<dyn Backend> {
    match WebosBackend::probe() {
        Ok(backend) => Arc::new(backend),
        Err(reason) => Arc::new(AbsentBackend { reason }),
    }
}
