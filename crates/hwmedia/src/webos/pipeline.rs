use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::{Arc, Condvar, Mutex};

use libloading::Library;

use crate::webos::starfish::{self, FeedReply, Stream, LIBRARY_ENV, LIBRARY_NAMES};
use crate::{Error, Layer, Result};

pub const EVENT_LOAD_COMPLETED: i32 = 0x16;
pub const EVENT_FRAME_READY: i32 = 0x0;
pub const EVENT_INT_ERROR: i32 = 0x12;
pub const EVENT_STR_ERROR: i32 = 0x13;

pub trait Pipeline: Send {
    fn load(&mut self, payload: &str) -> Result<()>;
    fn feed(&mut self, data: &[u8], pts_ns: u64, stream: Stream) -> Result<FeedReply>;
    fn play(&mut self) -> Result<()>;
    fn pause(&mut self) -> Result<()>;
    fn resume(&mut self) -> Result<()>;
    fn flush(&mut self) -> Result<()>;
    fn set_hdr(&mut self, payload: &str) -> Result<()>;
    fn render_queue(&mut self) -> Option<u32>;
    fn playtime_ns(&mut self) -> Option<i64>;
    fn unload(&mut self);
}

type Ctor = unsafe extern "C" fn(*mut c_void, *const c_char);
type Dtor = unsafe extern "C" fn(*mut c_void);
type EventFn = unsafe extern "C" fn(c_int, i64, *const c_char, *mut c_void);
type LoadFn = unsafe extern "C" fn(*mut c_void, *const c_char, EventFn, *mut c_void) -> bool;
type FeedFn = unsafe extern "C" fn(*mut StdString, *mut c_void, *const c_char);
type Simple = unsafe extern "C" fn(*mut c_void) -> bool;
type HdrFn = unsafe extern "C" fn(*mut c_void, *const c_char) -> bool;
type QueueLen = unsafe extern "C" fn(*mut c_void, *mut c_int) -> bool;

const OBJECT_WORDS: usize = 700;

#[repr(C)]
struct StdString {
    ptr: *const c_char,
    len: usize,
    local: [u8; 16],
}

impl StdString {
    fn empty() -> Self {
        Self {
            ptr: std::ptr::null(),
            len: 0,
            local: [0; 16],
        }
    }

    fn text(&self) -> String {
        if self.ptr.is_null() {
            return String::new();
        }
        let bytes = unsafe { std::slice::from_raw_parts(self.ptr as *const u8, self.len) };
        String::from_utf8_lossy(bytes).into_owned()
    }
}

#[derive(Default)]
pub struct Signals {
    state: Mutex<SignalState>,
    changed: Condvar,
}

#[derive(Default)]
struct SignalState {
    load_completed: bool,
    error: Option<String>,
    frame_ready: Option<i64>,
    frames_ready: u64,
}

impl Signals {
    pub fn note(&self, kind: i32, num: i64, text: &str) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match kind {
            EVENT_FRAME_READY => {
                state.frame_ready = Some(num);
                state.frames_ready += 1;
                return;
            }
            EVENT_LOAD_COMPLETED => state.load_completed = true,
            EVENT_INT_ERROR | EVENT_STR_ERROR => state.error = Some(text.to_string()),
            _ => return,
        }
        self.changed.notify_all();
    }

    pub fn frame_ready(&self) -> Option<(i64, u64)> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.frame_ready.map(|pts| (pts, state.frames_ready))
    }

    pub fn load_completed(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .load_completed
    }

    pub fn error(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .error
            .clone()
    }

    pub fn reset(&self) {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = SignalState::default();
    }
}

unsafe extern "C" fn on_event(kind: c_int, num: i64, text: *const c_char, data: *mut c_void) {
    if data.is_null() {
        return;
    }
    let signals = &*(data as *const Signals);
    let text = if text.is_null() {
        String::new()
    } else {
        CStr::from_ptr(text)
            .to_string_lossy()
            .chars()
            .take(300)
            .collect()
    };
    signals.note(kind, num, &text);
}

pub struct StarfishApi {
    lib: Library,
    object: Box<[u64; OBJECT_WORDS]>,
    signals: Arc<Signals>,
    loaded: bool,
    playing: bool,
}

unsafe impl Send for StarfishApi {}

fn sym<T: Copy>(lib: &Library, name: &str) -> Result<T> {
    let mut bytes = name.as_bytes().to_vec();
    bytes.push(0);
    unsafe { lib.get::<T>(bytes.as_slice()) }
        .map(|s| *s)
        .map_err(|e| {
            Error::unsupported(Layer::Backend, format!("libplayerAPIs has no {name}: {e}"))
        })
}

fn candidates() -> Vec<String> {
    if let Ok(path) = std::env::var(LIBRARY_ENV) {
        return vec![path];
    }
    LIBRARY_NAMES.iter().map(|s| s.to_string()).collect()
}

pub fn library_present() -> bool {
    candidates().iter().any(|name| {
        unsafe { Library::new(name) }.is_ok_and(|lib| {
            sym::<LoadFn>(&lib, "_ZN17StarfishMediaAPIs4LoadEPKcPFvixS1_PvES2_").is_ok()
        })
    })
}

impl StarfishApi {
    pub fn open() -> Result<Self> {
        let mut last = None;
        for name in candidates() {
            match Self::with_library(&name) {
                Ok(api) => return Ok(api),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| Error::no_hardware("no libplayerAPIs candidates")))
    }

    pub fn with_library(path: &str) -> Result<Self> {
        let lib = unsafe { Library::new(path) }.map_err(|e| {
            Error::no_hardware(format!("the Starfish library {path} cannot be loaded: {e}"))
        })?;
        let ctor: Ctor = sym(&lib, "_ZN17StarfishMediaAPIsC1EPKc")?;
        sym::<LoadFn>(&lib, "_ZN17StarfishMediaAPIs4LoadEPKcPFvixS1_PvES2_")?;
        sym::<FeedFn>(&lib, "_ZN17StarfishMediaAPIs4FeedB5cxx11EPKc")?;
        let mut object = Box::new([0u64; OBJECT_WORDS]);
        unsafe { ctor(object.as_mut_ptr() as *mut c_void, std::ptr::null()) };
        Ok(Self {
            lib,
            object,
            signals: Arc::new(Signals::default()),
            loaded: false,
            playing: false,
        })
    }

    fn this(&mut self) -> *mut c_void {
        self.object.as_mut_ptr() as *mut c_void
    }

    fn call(&mut self, name: &str) -> Result<bool> {
        let f: Simple = sym(&self.lib, name)?;
        Ok(unsafe { f(self.this()) })
    }
}

impl Pipeline for StarfishApi {
    fn load(&mut self, payload: &str) -> Result<()> {
        let load: LoadFn = sym(&self.lib, "_ZN17StarfishMediaAPIs4LoadEPKcPFvixS1_PvES2_")?;
        let payload = CString::new(payload)
            .map_err(|_| Error::invalid_config("the Starfish load payload holds a NUL byte"))?;
        self.signals.reset();
        let this = self.this();
        self.call("_ZN17StarfishMediaAPIs16notifyForegroundEv")?;
        let data = Arc::as_ptr(&self.signals) as *mut c_void;
        let ok = unsafe { load(this, payload.as_ptr(), on_event, data) };
        if !ok {
            return Err(Error::unsupported(
                Layer::Backend,
                "the Starfish media pipeline refused the load payload",
            ));
        }
        self.loaded = true;
        Ok(())
    }

    fn feed(&mut self, data: &[u8], pts_ns: u64, stream: Stream) -> Result<FeedReply> {
        let feed: FeedFn = sym(&self.lib, "_ZN17StarfishMediaAPIs4FeedB5cxx11EPKc")?;
        let payload = CString::new(starfish::feed_payload(
            data.as_ptr() as usize,
            data.len(),
            pts_ns,
            stream,
        ))
        .expect("the feed payload holds no NUL");
        let mut out = StdString::empty();
        unsafe { feed(&mut out, self.this(), payload.as_ptr()) };
        if let Some(error) = self.signals.error() {
            return Err(Error::unsupported(
                Layer::Backend,
                format!("the Starfish media pipeline reported an error: {error}"),
            ));
        }
        if !self.playing && self.signals.load_completed() {
            self.playing = true;
            self.call("_ZN17StarfishMediaAPIs4PlayEv")?;
        }
        Ok(starfish::parse_feed_reply(&out.text()))
    }

    fn play(&mut self) -> Result<()> {
        Ok(())
    }

    fn pause(&mut self) -> Result<()> {
        self.call("_ZN17StarfishMediaAPIs5PauseEv").map(|_| ())
    }

    fn resume(&mut self) -> Result<()> {
        self.call("_ZN17StarfishMediaAPIs4PlayEv").map(|_| ())
    }

    fn set_hdr(&mut self, payload: &str) -> Result<()> {
        let set: HdrFn = sym(&self.lib, "_ZN17StarfishMediaAPIs10setHdrInfoEPKc")?;
        let payload = CString::new(payload)
            .map_err(|_| Error::invalid_config("the Starfish HDR payload holds a NUL byte"))?;
        if unsafe { set(self.this(), payload.as_ptr()) } {
            Ok(())
        } else {
            Err(Error::unsupported(
                Layer::Backend,
                "the Starfish media pipeline refused the HDR metadata",
            ))
        }
    }

    fn flush(&mut self) -> Result<()> {
        self.call("_ZN17StarfishMediaAPIs5flushEv").map(|_| ())
    }

    fn render_queue(&mut self) -> Option<u32> {
        let f: QueueLen = sym(
            &self.lib,
            "_ZN17StarfishMediaAPIs25getVideoRenderQueueLengthERi",
        )
        .ok()?;
        let mut len: c_int = 0;
        unsafe { f(self.this(), &mut len) }.then_some(len.max(0) as u32)
    }

    fn playtime_ns(&mut self) -> Option<i64> {
        if !self.loaded {
            return None;
        }
        self.signals.frame_ready().map(|(pts, _)| pts)
    }

    fn unload(&mut self) {
        if self.loaded {
            let _ = self.call("_ZN17StarfishMediaAPIs6UnloadEv");
            self.loaded = false;
        }
    }
}

impl Drop for StarfishApi {
    fn drop(&mut self) {
        self.unload();
        if let Ok(dtor) = sym::<Dtor>(&self.lib, "_ZN17StarfishMediaAPIsD1Ev") {
            unsafe { dtor(self.this()) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    impl Signals {
        fn wait_loaded(&self, limit: Duration) -> Result<()> {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let (state, _) = self
                .changed
                .wait_timeout_while(state, limit, |s| !s.load_completed && s.error.is_none())
                .unwrap_or_else(|e| e.into_inner());
            if let Some(error) = &state.error {
                return Err(Error::unsupported(
                    Layer::Backend,
                    format!("the Starfish media pipeline reported an error while loading: {error}"),
                ));
            }
            if !state.load_completed {
                return Err(Error::unsupported(
                    Layer::Backend,
                    format!(
                        "the Starfish media pipeline did not finish loading in {} ms",
                        limit.as_millis()
                    ),
                ));
            }
            Ok(())
        }
    }

    #[test]
    fn a_load_that_completes_unblocks_the_wait() {
        let signals = Arc::new(Signals::default());
        let other = signals.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            other.note(EVENT_LOAD_COMPLETED, 0, "true");
        });
        signals.wait_loaded(Duration::from_secs(2)).unwrap();
        t.join().unwrap();
    }

    #[test]
    fn a_load_that_never_completes_is_a_clear_refusal_not_a_hang() {
        let signals = Signals::default();
        let err = signals.wait_loaded(Duration::from_millis(30)).unwrap_err();
        assert!(err.to_string().contains("30 ms"), "{err}");
    }

    #[test]
    fn an_error_event_while_loading_is_reported_with_its_text() {
        let signals = Signals::default();
        signals.note(EVENT_STR_ERROR, 0, "no decoder core");
        let err = signals.wait_loaded(Duration::from_secs(1)).unwrap_err();
        assert!(err.to_string().contains("no decoder core"), "{err}");
    }

    #[test]
    fn other_events_do_not_end_the_wait() {
        let signals = Signals::default();
        signals.note(0x04, 0, "video info");
        assert!(signals.wait_loaded(Duration::from_millis(20)).is_err());
    }
}
