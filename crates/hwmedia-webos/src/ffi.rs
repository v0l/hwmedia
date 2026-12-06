use std::ffi::{c_char, c_int, c_uint, c_void, CString};
use std::ptr;

use libloading::Library;

use hwmedia_core::{Error, Layer, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Abi {
    V1,
    V2,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AudioInfoV1 {
    pub channels: c_uint,
    pub bits: c_uint,
    pub nodelay_mode: c_int,
    pub nodelay_upper: c_int,
    pub nodelay_lower: c_int,
    pub channel: c_int,
    pub source: c_int,
    pub frequency: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VideoInfoV1 {
    pub width: c_int,
    pub height: c_int,
    pub source: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VideoInfoV2 {
    pub width: c_int,
    pub height: c_int,
    pub kind: c_int,
    pub unknown1: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PcmInfo {
    pub kind: c_int,
    pub unknown1: c_int,
    pub format: *const c_char,
    pub layout: *const c_char,
    pub channel_mode: *const c_char,
    pub sample_rate: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OpusInfo {
    pub kind: c_int,
    pub unknown1: c_int,
    pub channels: c_int,
    pub unknown2: c_int,
    pub sample_rate: f64,
    pub stream_header: *const c_char,
}

#[repr(C)]
pub union AudioInfoV2 {
    pub kind: c_int,
    pub pcm: PcmInfo,
    pub opus: OpusInfo,
    pub padding: [u8; 32],
}

#[repr(C)]
pub struct DataInfoV2 {
    pub video: VideoInfoV2,
    pub audio: AudioInfoV2,
}

pub const VIDEO_V1_H264: c_int = 1;
pub const AUDIO_V1_AAC: c_int = 3;
pub const VIDEO_V2_H264: c_int = 1;
pub const VIDEO_V2_H265: c_int = 2;
pub const VIDEO_V2_VP9: c_int = 3;
pub const VIDEO_V2_AV1: c_int = 4;
pub const AUDIO_V2_OPUS: c_int = 3;

type InitV1 = unsafe extern "C" fn(*const c_char, *const c_void) -> c_int;
type InitV2 = unsafe extern "C" fn(*const c_char) -> c_int;
type Void = unsafe extern "C" fn() -> c_int;
type Str = unsafe extern "C" fn(*const c_char) -> c_int;
type OutUint = unsafe extern "C" fn(*mut c_uint) -> c_int;
type OutInt = unsafe extern "C" fn(*mut c_int) -> c_int;
type PlayV1 = unsafe extern "C" fn(*const c_void, c_uint) -> c_int;
type PlayV2 = unsafe extern "C" fn(*const c_void, c_uint, i64) -> c_int;
type Area = unsafe extern "C" fn(c_int, c_int, c_int, c_int) -> c_int;
type Err = unsafe extern "C" fn() -> *const c_char;

struct V1 {
    init: InitV1,
    audio_open: unsafe extern "C" fn(*const AudioInfoV1) -> c_int,
    audio_close: Void,
    audio_play: PlayV1,
    audio_check: OutUint,
    video_open: unsafe extern "C" fn(*const VideoInfoV1) -> c_int,
    video_close: Void,
    video_play: PlayV1,
    video_stop: Void,
}

struct V2 {
    init: InitV2,
    set_window: Str,
    load: unsafe extern "C" fn(*const DataInfoV2, *const c_void) -> c_int,
    unload: Void,
    audio_play: PlayV2,
    audio_available: OutInt,
    audio_total: OutInt,
    video_play: PlayV2,
    video_flush: Void,
    video_render_len: OutInt,
}

enum Table {
    V1(V1),
    V2(V2),
}

pub struct Api {
    table: Table,
    quit: Void,
    set_area: Area,
    last_error: Option<Err>,
    pub multichannel_pcm_callback: bool,
    _lib: Library,
}

unsafe impl Send for Api {}
unsafe impl Sync for Api {}

fn symbol<T: Copy>(lib: &Library, name: &str) -> Option<T> {
    let mut bytes = name.as_bytes().to_vec();
    bytes.push(0);
    unsafe { lib.get::<T>(&*bytes).ok().map(|s| *s) }
}

fn required<T: Copy>(lib: &Library, name: &str) -> Result<T> {
    symbol(lib, name)
        .ok_or_else(|| Error::unsupported(Layer::Backend, format!("the NDL library has no {name}")))
}

fn has(lib: &Library, name: &str) -> bool {
    symbol::<Void>(lib, name).is_some()
}

pub fn detect_abi(lib: &Library) -> Option<Abi> {
    if has(lib, "NDL_DirectMediaLoad") && has(lib, "NDL_DirectMediaUnload") {
        Some(Abi::V2)
    } else if has(lib, "NDL_DirectVideoOpen") && has(lib, "NDL_DirectAudioOpen") {
        Some(Abi::V1)
    } else {
        None
    }
}

impl Api {
    pub fn load(path: &str) -> Result<Self> {
        let lib = unsafe { Library::new(path) }.map_err(|e| {
            Error::no_hardware(format!("the NDL library {path} cannot be loaded: {e}"))
        })?;
        let abi = detect_abi(&lib).ok_or_else(|| {
            Error::unsupported(
                Layer::Backend,
                format!("{path} exports neither the NDL DirectMedia v1 nor the v2 entry points"),
            )
        })?;
        let table = match abi {
            Abi::V1 => Table::V1(V1 {
                init: required(&lib, "NDL_DirectMediaInit")?,
                audio_open: required(&lib, "NDL_DirectAudioOpen")?,
                audio_close: required(&lib, "NDL_DirectAudioClose")?,
                audio_play: required(&lib, "NDL_DirectAudioPlay")?,
                audio_check: required(&lib, "NDL_DirectAudioCheckBufferSize")?,
                video_open: required(&lib, "NDL_DirectVideoOpen")?,
                video_close: required(&lib, "NDL_DirectVideoClose")?,
                video_play: required(&lib, "NDL_DirectVideoPlay")?,
                video_stop: required(&lib, "NDL_DirectVideoStop")?,
            }),
            Abi::V2 => Table::V2(V2 {
                init: required(&lib, "NDL_DirectMediaInit")?,
                set_window: required(&lib, "NDL_DirectMediaSetWindowId")?,
                load: required(&lib, "NDL_DirectMediaLoad")?,
                unload: required(&lib, "NDL_DirectMediaUnload")?,
                audio_play: required(&lib, "NDL_DirectAudioPlay")?,
                audio_available: required(&lib, "NDL_DirectAudioGetAvailableBufferSize")?,
                audio_total: required(&lib, "NDL_DirectAudioGetTotalBufferSize")?,
                video_play: required(&lib, "NDL_DirectVideoPlay")?,
                video_flush: required(&lib, "NDL_DirectVideoFlushRenderBuffer")?,
                video_render_len: required(&lib, "NDL_DirectVideoGetRenderBufferLength")?,
            }),
        };
        Ok(Self {
            table,
            quit: required(&lib, "NDL_DirectMediaQuit")?,
            set_area: required(&lib, "NDL_DirectVideoSetArea")?,
            last_error: symbol(&lib, "NDL_DirectMediaGetError"),
            multichannel_pcm_callback: symbol::<Void>(&lib, "NDL_DirectAudioRegisterCallback")
                .is_some(),
            _lib: lib,
        })
    }

    pub fn abi(&self) -> Abi {
        match self.table {
            Table::V1(_) => Abi::V1,
            Table::V2(_) => Abi::V2,
        }
    }

    pub fn error_text(&self) -> String {
        let Some(f) = self.last_error else {
            return String::new();
        };
        let raw = unsafe { f() };
        if raw.is_null() {
            String::new()
        } else {
            unsafe { std::ffi::CStr::from_ptr(raw) }
                .to_string_lossy()
                .into_owned()
        }
    }

    pub fn check(&self, what: &str, code: c_int) -> Result<()> {
        if code == 0 {
            Ok(())
        } else {
            Err(Error::platform(
                i64::from(code),
                format!("{what} failed: {}", self.error_text()),
            ))
        }
    }

    pub fn init(&self, app_id: &str) -> Result<()> {
        let app = CString::new(app_id).unwrap_or_default();
        let code = match &self.table {
            Table::V1(t) => unsafe { (t.init)(app.as_ptr(), ptr::null()) },
            Table::V2(t) => unsafe { (t.init)(app.as_ptr()) },
        };
        self.check("NDL_DirectMediaInit", code)
    }

    pub fn quit(&self) {
        unsafe { (self.quit)() };
    }

    pub fn set_area(&self, x: i32, y: i32, w: i32, h: i32) -> Result<()> {
        self.check("NDL_DirectVideoSetArea", unsafe {
            (self.set_area)(x, y, w, h)
        })
    }

    pub fn v1_audio_open(&self, info: &AudioInfoV1) -> Result<()> {
        let Table::V1(t) = &self.table else {
            return Err(wrong_abi());
        };
        self.check("NDL_DirectAudioOpen", unsafe { (t.audio_open)(info) })
    }

    pub fn v1_audio_close(&self) {
        if let Table::V1(t) = &self.table {
            unsafe { (t.audio_close)() };
        }
    }

    pub fn v1_video_open(&self, info: &VideoInfoV1) -> Result<()> {
        let Table::V1(t) = &self.table else {
            return Err(wrong_abi());
        };
        self.check("NDL_DirectVideoOpen", unsafe { (t.video_open)(info) })
    }

    pub fn v1_video_close(&self) {
        if let Table::V1(t) = &self.table {
            unsafe {
                (t.video_stop)();
                (t.video_close)();
            }
        }
    }

    pub fn v2_set_window(&self, id: &str) -> Result<()> {
        let Table::V2(t) = &self.table else {
            return Err(wrong_abi());
        };
        let id = CString::new(id)
            .map_err(|_| Error::invalid_config("the window id holds a zero byte"))?;
        self.check("NDL_DirectMediaSetWindowId", unsafe {
            (t.set_window)(id.as_ptr())
        })
    }

    pub fn v2_load(&self, info: &DataInfoV2) -> Result<()> {
        let Table::V2(t) = &self.table else {
            return Err(wrong_abi());
        };
        self.check("NDL_DirectMediaLoad", unsafe {
            (t.load)(info, ptr::null())
        })
    }

    pub fn v2_unload(&self) {
        if let Table::V2(t) = &self.table {
            unsafe { (t.unload)() };
        }
    }

    pub fn play_video(&self, data: &[u8], pts_us: i64) -> Result<()> {
        let size = data.len() as c_uint;
        let code = match &self.table {
            Table::V1(t) => unsafe { (t.video_play)(data.as_ptr().cast(), size) },
            Table::V2(t) => unsafe { (t.video_play)(data.as_ptr().cast(), size, pts_us) },
        };
        self.check("NDL_DirectVideoPlay", code)
    }

    pub fn play_audio(&self, data: &[u8], pts_us: i64) -> Result<()> {
        let size = data.len() as c_uint;
        let code = match &self.table {
            Table::V1(t) => unsafe { (t.audio_play)(data.as_ptr().cast(), size) },
            Table::V2(t) => unsafe { (t.audio_play)(data.as_ptr().cast(), size, pts_us) },
        };
        self.check("NDL_DirectAudioPlay", code)
    }

    pub fn video_flush(&self) -> Result<()> {
        match &self.table {
            Table::V1(_) => Ok(()),
            Table::V2(t) => self.check("NDL_DirectVideoFlushRenderBuffer", unsafe {
                (t.video_flush)()
            }),
        }
    }

    pub fn video_pending(&self) -> Option<u32> {
        let Table::V2(t) = &self.table else {
            return None;
        };
        let mut len: c_int = 0;
        let code = unsafe { (t.video_render_len)(&mut len) };
        (code == 0).then_some(len.max(0) as u32)
    }

    pub fn audio_free(&self) -> Option<u32> {
        match &self.table {
            Table::V1(t) => {
                let mut free: c_uint = 0;
                let code = unsafe { (t.audio_check)(&mut free) };
                (code == 0).then_some(free)
            }
            Table::V2(t) => {
                let mut free: c_int = 0;
                let code = unsafe { (t.audio_available)(&mut free) };
                (code == 0).then_some(free.max(0) as u32)
            }
        }
    }

    pub fn audio_total(&self) -> Option<u32> {
        match &self.table {
            Table::V1(_) => None,
            Table::V2(t) => {
                let mut total: c_int = 0;
                let code = unsafe { (t.audio_total)(&mut total) };
                (code == 0).then_some(total.max(0) as u32)
            }
        }
    }
}

fn wrong_abi() -> Error {
    Error::invalid_state("the call does not belong to the loaded NDL ABI")
}
