use std::ffi::{c_char, c_int, c_uint, c_void, CStr, CString};
use std::sync::Mutex;

struct State {
    log: Vec<String>,
    fail: Vec<(String, u32)>,
    calls: Vec<(String, u32)>,
    render_len: i32,
    audio_avail: i32,
    loaded: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    log: Vec::new(),
    fail: Vec::new(),
    calls: Vec::new(),
    render_len: 0,
    audio_avail: 65536,
    loaded: false,
});

const AUDIO_TOTAL: i32 = 65536;

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn record(name: &str, detail: String) -> c_int {
    let mut s = state();
    s.log.push(if detail.is_empty() {
        name.to_string()
    } else {
        format!("{name} {detail}")
    });
    let seen = match s.calls.iter_mut().find(|(n, _)| n == name) {
        Some((_, count)) => {
            let before = *count;
            *count += 1;
            before
        }
        None => {
            s.calls.push((name.to_string(), 1));
            0
        }
    };
    let failing = s.fail.iter().any(|(n, after)| n == name && seen >= *after);
    if failing {
        -1
    } else {
        0
    }
}

fn text(ptr: *const c_char) -> String {
    if ptr.is_null() {
        "null".to_string()
    } else {
        unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned()
    }
}

#[no_mangle]
pub extern "C" fn fake_log_take() -> *mut c_char {
    let mut s = state();
    let joined = s.log.join("\n");
    s.log.clear();
    CString::new(joined).unwrap().into_raw()
}

#[no_mangle]
pub extern "C" fn fake_free(ptr: *mut c_char) {
    if !ptr.is_null() {
        drop(unsafe { CString::from_raw(ptr) });
    }
}

#[no_mangle]
pub extern "C" fn fake_fail(name: *const c_char, after: c_uint) {
    state().fail.push((text(name), after));
}

#[no_mangle]
pub extern "C" fn fake_clear_failures() {
    let mut s = state();
    s.fail.clear();
    s.calls.clear();
}

#[no_mangle]
pub extern "C" fn fake_set_render_len(len: c_int) {
    state().render_len = len;
}

#[no_mangle]
pub extern "C" fn fake_set_audio_avail(avail: c_int) {
    state().audio_avail = avail;
}

#[no_mangle]
pub extern "C" fn NDL_DirectMediaGetError() -> *const c_char {
    c"fake ndl error".as_ptr()
}

#[no_mangle]
pub extern "C" fn NDL_DirectMediaQuit() -> c_int {
    record("NDL_DirectMediaQuit", String::new())
}

#[no_mangle]
pub extern "C" fn NDL_DirectMediaSetAppState(state: c_int) -> c_int {
    record("NDL_DirectMediaSetAppState", format!("{state}"))
}

#[no_mangle]
pub extern "C" fn NDL_DirectVideoSetArea(l: c_int, t: c_int, w: c_int, h: c_int) -> c_int {
    record("NDL_DirectVideoSetArea", format!("{l} {t} {w} {h}"))
}

#[cfg(feature_v1)]
mod v1 {
    use super::*;

    #[repr(C)]
    pub struct AudioInfo {
        channels: c_uint,
        bits: c_uint,
        nodelay: c_int,
        upper: c_int,
        lower: c_int,
        channel: c_int,
        source: c_int,
        frequency: c_int,
    }

    #[repr(C)]
    pub struct VideoInfo {
        width: c_int,
        height: c_int,
        source: c_int,
    }

    #[no_mangle]
    pub extern "C" fn NDL_DirectMediaInit(app: *const c_char, cb: *const c_void) -> c_int {
        record(
            "NDL_DirectMediaInit",
            format!("app={} cb={}", text(app), !cb.is_null()),
        )
    }

    #[no_mangle]
    pub extern "C" fn NDL_DirectAudioOpen(info: *const AudioInfo) -> c_int {
        let i = unsafe { &*info };
        record(
            "NDL_DirectAudioOpen",
            format!(
                "channels={} bits={} source={} frequency={}",
                i.channels, i.bits, i.source, i.frequency
            ),
        )
    }

    #[no_mangle]
    pub extern "C" fn NDL_DirectAudioClose() -> c_int {
        record("NDL_DirectAudioClose", String::new())
    }

    #[no_mangle]
    pub extern "C" fn NDL_DirectAudioPlay(_buf: *const c_void, size: c_uint) -> c_int {
        record("NDL_DirectAudioPlay", format!("size={size}"))
    }

    #[no_mangle]
    pub extern "C" fn NDL_DirectAudioCheckBufferSize(remain: *mut c_uint) -> c_int {
        unsafe { *remain = state().audio_avail as c_uint };
        0
    }

    #[no_mangle]
    pub extern "C" fn NDL_DirectVideoOpen(info: *const VideoInfo) -> c_int {
        let i = unsafe { &*info };
        record(
            "NDL_DirectVideoOpen",
            format!("{}x{} source={}", i.width, i.height, i.source),
        )
    }

    #[no_mangle]
    pub extern "C" fn NDL_DirectVideoClose() -> c_int {
        record("NDL_DirectVideoClose", String::new())
    }

    #[no_mangle]
    pub extern "C" fn NDL_DirectVideoPlay(_buf: *const c_void, size: c_uint) -> c_int {
        record("NDL_DirectVideoPlay", format!("size={size}"))
    }

    #[no_mangle]
    pub extern "C" fn NDL_DirectVideoStop() -> c_int {
        record("NDL_DirectVideoStop", String::new())
    }
}

#[cfg(feature_v2)]
mod v2 {
    use super::*;

    #[repr(C)]
    pub struct VideoInfo {
        width: c_int,
        height: c_int,
        kind: c_int,
        unknown: c_int,
    }

    #[repr(C)]
    pub struct PcmInfo {
        kind: c_int,
        unknown: c_int,
        format: *const c_char,
        layout: *const c_char,
        channel_mode: *const c_char,
        sample_rate: c_int,
    }

    #[repr(C)]
    pub struct OpusInfo {
        kind: c_int,
        unknown1: c_int,
        channels: c_int,
        unknown2: c_int,
        sample_rate: f64,
        header: *const c_char,
    }

    #[repr(C)]
    pub union AudioInfo {
        kind: c_int,
        pcm: std::mem::ManuallyDrop<PcmInfo>,
        opus: std::mem::ManuallyDrop<OpusInfo>,
        padding: [u8; 32],
    }

    #[repr(C)]
    pub struct DataInfo {
        video: VideoInfo,
        audio: AudioInfo,
    }

    #[no_mangle]
    pub extern "C" fn NDL_DirectMediaInit(app: *const c_char) -> c_int {
        record("NDL_DirectMediaInit", format!("app={}", text(app)))
    }

    #[no_mangle]
    pub extern "C" fn NDL_DirectMediaSetWindowId(id: *const c_char) -> c_int {
        record("NDL_DirectMediaSetWindowId", text(id))
    }

    #[no_mangle]
    pub extern "C" fn NDL_DirectMediaLoad(info: *const DataInfo, cb: *const c_void) -> c_int {
        let i = unsafe { &*info };
        let audio_kind = unsafe { i.audio.kind };
        let audio = match audio_kind {
            1 => {
                let pcm = unsafe { &i.audio.pcm };
                format!(
                    "pcm {} {} {} rate={}",
                    text(pcm.format),
                    text(pcm.layout),
                    text(pcm.channel_mode),
                    pcm.sample_rate
                )
            }
            3 => {
                let opus = unsafe { &i.audio.opus };
                format!("opus channels={} rate={}", opus.channels, opus.sample_rate)
            }
            other => format!("none({other})"),
        };
        let code = record(
            "NDL_DirectMediaLoad",
            format!(
                "video={} {}x{} audio={} cb={}",
                i.video.kind,
                i.video.width,
                i.video.height,
                audio,
                !cb.is_null()
            ),
        );
        if code == 0 {
            state().loaded = true;
        }
        code
    }

    #[no_mangle]
    pub extern "C" fn NDL_DirectMediaUnload() -> c_int {
        state().loaded = false;
        record("NDL_DirectMediaUnload", String::new())
    }

    #[no_mangle]
    pub extern "C" fn NDL_DirectAudioPlay(_buf: *const c_void, size: c_uint, pts: i64) -> c_int {
        record("NDL_DirectAudioPlay", format!("size={size} pts={pts}"))
    }

    #[no_mangle]
    pub extern "C" fn NDL_DirectAudioGetAvailableBufferSize(avail: *mut c_int) -> c_int {
        unsafe { *avail = state().audio_avail };
        0
    }

    #[no_mangle]
    pub extern "C" fn NDL_DirectAudioGetTotalBufferSize(total: *mut c_int) -> c_int {
        unsafe { *total = AUDIO_TOTAL };
        0
    }

    #[no_mangle]
    pub extern "C" fn NDL_DirectAudioSupportMultiChannel(supported: *mut c_int) -> c_int {
        unsafe { *supported = 0 };
        0
    }

    #[cfg(feature_callback)]
    #[no_mangle]
    pub extern "C" fn NDL_DirectAudioRegisterCallback(_cb: *const c_void) -> c_int {
        record("NDL_DirectAudioRegisterCallback", String::new())
    }

    #[no_mangle]
    pub extern "C" fn NDL_DirectVideoPlay(_buf: *const c_void, size: c_uint, pts: i64) -> c_int {
        record("NDL_DirectVideoPlay", format!("size={size} pts={pts}"))
    }

    #[no_mangle]
    pub extern "C" fn NDL_DirectVideoFlushRenderBuffer() -> c_int {
        record("NDL_DirectVideoFlushRenderBuffer", String::new())
    }

    #[no_mangle]
    pub extern "C" fn NDL_DirectVideoGetRenderBufferLength(len: *mut c_int) -> c_int {
        unsafe { *len = state().render_len };
        0
    }
}
