use std::ffi::{c_char, c_int};
use std::sync::{Arc, Mutex};

use crate::{Codec, Error, Layer, PresentTarget, Result};

use crate::webos::exported::{ExportedWindow, Rect, Sdl};
use crate::webos::ffi::{
    Abi, Api, AudioInfoV1, AudioInfoV2, DataInfoV2, OpusInfo, VideoInfoV1, VideoInfoV2,
    AUDIO_V1_AAC, AUDIO_V2_OPUS, VIDEO_V1_H264, VIDEO_V2_AV1, VIDEO_V2_H264, VIDEO_V2_H265,
    VIDEO_V2_VP9,
};

#[derive(Clone, Debug)]
pub struct VideoSetup {
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug)]
pub struct AudioSetup {
    pub codec: Codec,
    pub sample_rate: u32,
    pub channels: u16,
}

#[derive(Default)]
struct Core {
    inited: bool,
    video: Option<VideoSetup>,
    audio: Option<AudioSetup>,
    window: Option<String>,
    loaded: bool,
    sdl: Option<Arc<Sdl>>,
    owned: Option<ExportedWindow>,
}

pub struct Shared {
    pub api: Api,
    app_id: String,
    sdl_candidates: Vec<String>,
    core: Mutex<Core>,
}

pub fn frequency_v1(rate: u32) -> Option<c_int> {
    Some(match rate {
        4000 => 1,
        8000 => 2,
        11025 => 3,
        12000 => 4,
        16000 => 5,
        22050 => 6,
        24000 => 7,
        32000 => 8,
        44100 => 9,
        48000 => 10,
        64000 => 11,
        _ => return None,
    })
}

fn video_kind_v2(codec: &Codec) -> Result<c_int> {
    match codec {
        Codec::H264 => Ok(VIDEO_V2_H264),
        Codec::Hevc => Ok(VIDEO_V2_H265),
        Codec::Vp9 => Ok(VIDEO_V2_VP9),
        Codec::Av1 => Ok(VIDEO_V2_AV1),
        other => Err(Error::unsupported(
            Layer::Backend,
            format!("NDL DirectMedia has no {other} video type"),
        )),
    }
}

impl Shared {
    pub fn new(api: Api, app_id: String, sdl_candidates: Vec<String>) -> Self {
        Self {
            api,
            app_id,
            sdl_candidates,
            core: Mutex::new(Core::default()),
        }
    }

    fn core(&self) -> std::sync::MutexGuard<'_, Core> {
        self.core.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn ensure_init(&self, core: &mut Core) -> Result<()> {
        if !core.inited {
            self.api.init(&self.app_id)?;
            core.inited = true;
        }
        Ok(())
    }

    fn reload(&self, core: &mut Core) -> Result<()> {
        if core.loaded {
            self.api.v2_unload();
            core.loaded = false;
        }
        if core.video.is_none() && core.audio.is_none() {
            return Ok(());
        }
        let mut info = DataInfoV2 {
            video: VideoInfoV2 {
                width: 0,
                height: 0,
                kind: 0,
                unknown1: 0,
            },
            audio: AudioInfoV2 { padding: [0; 32] },
        };
        if let Some(v) = &core.video {
            info.video = VideoInfoV2 {
                width: v.width as c_int,
                height: v.height as c_int,
                kind: video_kind_v2(&v.codec)?,
                unknown1: 0,
            };
        }
        if let Some(a) = &core.audio {
            match a.codec {
                Codec::Opus => {
                    info.audio.opus = OpusInfo {
                        kind: AUDIO_V2_OPUS,
                        unknown1: 0,
                        channels: c_int::from(a.channels),
                        unknown2: 0,
                        sample_rate: f64::from(a.sample_rate) / 1000.0,
                        stream_header: std::ptr::null::<c_char>(),
                    };
                }
                ref other => {
                    return Err(Error::unsupported(
                        Layer::Backend,
                        format!("NDL DirectMedia v2 has no {other} audio type"),
                    ))
                }
            }
        }
        self.api.v2_load(&info)?;
        core.loaded = true;
        Ok(())
    }

    pub fn open_video(&self, setup: VideoSetup, window: Option<&str>) -> Result<()> {
        let mut core = self.core();
        if core.video.is_some() {
            return Err(Error::resource_limit(
                "one presented video decoder is already open",
            ));
        }
        let owned = if window.is_none() && self.api.abi() == Abi::V2 {
            Some(self.create_window(&mut core)?)
        } else {
            None
        };
        self.ensure_init(&mut core)?;
        match self.api.abi() {
            Abi::V1 => {
                if setup.codec != Codec::H264 {
                    return Err(Error::unsupported(
                        Layer::Backend,
                        "NDL DirectMedia v1 takes H.264 only",
                    ));
                }
                self.api.v1_video_open(&VideoInfoV1 {
                    width: setup.width as c_int,
                    height: setup.height as c_int,
                    source: VIDEO_V1_H264,
                })?;
                core.video = Some(setup);
            }
            Abi::V2 => {
                let id = match (&owned, window) {
                    (Some(w), _) => w.id().to_string(),
                    (None, Some(id)) => id.to_string(),
                    (None, None) => {
                        return Err(Error::unsupported(
                            Layer::Backend,
                            "NDL DirectMedia v2 needs an exported window",
                        ))
                    }
                };
                self.api.v2_set_window(&id)?;
                core.window = Some(id);
                core.video = Some(setup);
                core.owned = owned;
                if let Err(e) = self.reload(&mut core) {
                    core.video = None;
                    core.owned = None;
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    pub fn open_audio(&self, setup: AudioSetup) -> Result<()> {
        let mut core = self.core();
        if core.audio.is_some() {
            return Err(Error::resource_limit(
                "one presented audio decoder is already open",
            ));
        }
        self.ensure_init(&mut core)?;
        match self.api.abi() {
            Abi::V1 => {
                self.open_audio_v1(&setup)?;
                core.audio = Some(setup);
            }
            Abi::V2 => {
                core.audio = Some(setup);
                if let Err(e) = self.reload(&mut core) {
                    core.audio = None;
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    pub fn app_id(&self) -> &str {
        &self.app_id
    }

    pub fn starfish_window(
        &self,
        video: (u32, u32),
    ) -> Result<crate::webos::starfish_window::StarfishPlacement> {
        let mut core = self.core();
        let sdl = match &core.sdl {
            Some(sdl) => sdl.clone(),
            None => {
                crate::webos::exported::preflight(&self.sdl_candidates)?;
                let sdl = Arc::new(Sdl::open(&self.sdl_candidates)?);
                core.sdl = Some(sdl.clone());
                sdl
            }
        };
        crate::webos::starfish_window::StarfishPlacement::owned(sdl, video)
    }

    fn create_window(&self, core: &mut Core) -> Result<ExportedWindow> {
        let sdl = match &core.sdl {
            Some(sdl) => sdl.clone(),
            None => {
                crate::webos::exported::preflight(&self.sdl_candidates)?;
                let sdl = Arc::new(Sdl::open(&self.sdl_candidates)?);
                core.sdl = Some(sdl.clone());
                sdl
            }
        };
        ExportedWindow::create(sdl)
    }

    pub fn close_video(&self) {
        let mut core = self.core();
        if core.video.take().is_none() {
            return;
        }
        match self.api.abi() {
            Abi::V1 => self.api.v1_video_close(),
            Abi::V2 => {
                let _ = self.reload(&mut core);
                core.owned = None;
                core.window = None;
            }
        }
    }

    pub fn close_audio(&self) {
        let mut core = self.core();
        if core.audio.take().is_none() {
            return;
        }
        match self.api.abi() {
            Abi::V1 => self.api.v1_audio_close(),
            Abi::V2 => {
                let _ = self.reload(&mut core);
            }
        }
    }

    pub fn reset_video(&self) -> Result<()> {
        let mut core = self.core();
        match self.api.abi() {
            Abi::V1 => {
                let Some(setup) = core.video.clone() else {
                    return Err(Error::invalid_state("the video decoder is closed"));
                };
                self.api.v1_video_close();
                self.api.v1_video_open(&VideoInfoV1 {
                    width: setup.width as c_int,
                    height: setup.height as c_int,
                    source: VIDEO_V1_H264,
                })
            }
            Abi::V2 => {
                if !core.loaded {
                    self.reload(&mut core)?;
                    return Ok(());
                }
                self.api.video_flush()
            }
        }
    }

    pub fn reset_audio(&self) -> Result<()> {
        let core = self.core();
        match self.api.abi() {
            Abi::V1 => {
                let Some(setup) = core.audio.clone() else {
                    return Err(Error::invalid_state("the audio decoder is closed"));
                };
                drop(core);
                self.api.v1_audio_close();
                self.open_audio_v1(&setup)
            }
            Abi::V2 => Ok(()),
        }
    }

    fn open_audio_v1(&self, setup: &AudioSetup) -> Result<()> {
        let frequency = frequency_v1(setup.sample_rate).ok_or_else(|| {
            Error::unsupported(
                Layer::Backend,
                format!("NDL has no {} Hz sampling frequency", setup.sample_rate),
            )
        })?;
        self.api.v1_audio_open(&AudioInfoV1 {
            channels: u32::from(setup.channels),
            bits: 16,
            nodelay_mode: 1,
            nodelay_upper: 48,
            nodelay_lower: 16,
            channel: 0,
            source: AUDIO_V1_AAC,
            frequency,
        })
    }

    pub fn place(&self, target: &PresentTarget) -> Result<()> {
        let PresentTarget::Layer {
            window,
            x,
            y,
            width,
            height,
        } = target
        else {
            return Ok(());
        };
        match self.api.abi() {
            Abi::V1 => self.api.set_area(*x, *y, *width as i32, *height as i32),
            Abi::V2 => match window {
                Some(id) => self.set_window(id),
                None => self.place_owned(*x, *y, *width as i32, *height as i32),
            },
        }
    }

    fn place_owned(&self, x: i32, y: i32, width: i32, height: i32) -> Result<()> {
        let core = self.core();
        let (Some(owned), Some(video)) = (&core.owned, &core.video) else {
            return Err(Error::unsupported(
                Layer::Backend,
                "NDL DirectMedia v2 needs an exported window",
            ));
        };
        owned.place(
            Rect {
                x: 0,
                y: 0,
                w: video.width as c_int,
                h: video.height as c_int,
            },
            Rect {
                x,
                y,
                w: width,
                h: height,
            },
        )
    }

    pub fn set_window(&self, window: &str) -> Result<()> {
        let mut core = self.core();
        if core.window.as_deref() == Some(window) {
            return Ok(());
        }
        self.api.v2_set_window(window)?;
        core.window = Some(window.to_string());
        Ok(())
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        let core = self.core.get_mut().unwrap_or_else(|e| e.into_inner());
        if core.loaded {
            self.api.v2_unload();
        }
        if core.inited {
            self.api.quit();
        }
        core.owned = None;
        core.sdl = None;
    }
}
