use std::ffi::{c_char, c_int, c_void, CString};

use libloading::Library;

use crate::webos::starfish::{self, FeedReply, LIBRARY_ENV, LIBRARY_NAMES};
use crate::{Error, Layer, Result};

pub trait Pipeline: Send {
    fn load(&mut self, payload: &str) -> Result<()>;
    fn feed(&mut self, data: &[u8], pts_ns: u64) -> Result<FeedReply>;
    fn play(&mut self) -> Result<()>;
    fn flush(&mut self) -> Result<()>;
    fn render_queue(&mut self) -> Option<u32>;
    fn unload(&mut self);
}

type Ctor = unsafe extern "C" fn(*mut c_void, *const c_char);
type Dtor = unsafe extern "C" fn(*mut c_void);
type EventFn = unsafe extern "C" fn(c_int, i64, *const c_char, *mut c_void);
type LoadFn = unsafe extern "C" fn(*mut c_void, *const c_char, EventFn, *mut c_void) -> bool;
type FeedFn = unsafe extern "C" fn(*mut StdString, *mut c_void, *const c_char);
type Simple = unsafe extern "C" fn(*mut c_void) -> bool;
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

unsafe extern "C" fn on_event(_kind: c_int, _num: i64, _text: *const c_char, _data: *mut c_void) {}

pub struct StarfishApi {
    lib: Library,
    object: Box<[u64; OBJECT_WORDS]>,
    loaded: bool,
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
            loaded: false,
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
        let this = self.this();
        self.call("_ZN17StarfishMediaAPIs16notifyForegroundEv")?;
        let ok = unsafe { load(this, payload.as_ptr(), on_event, std::ptr::null_mut()) };
        if !ok {
            return Err(Error::unsupported(
                Layer::Backend,
                "the Starfish media pipeline refused the load payload",
            ));
        }
        self.loaded = true;
        Ok(())
    }

    fn feed(&mut self, data: &[u8], pts_ns: u64) -> Result<FeedReply> {
        let feed: FeedFn = sym(&self.lib, "_ZN17StarfishMediaAPIs4FeedB5cxx11EPKc")?;
        let payload = CString::new(starfish::feed_payload(
            data.as_ptr() as usize,
            data.len(),
            pts_ns,
        ))
        .expect("the feed payload holds no NUL");
        let mut out = StdString::empty();
        unsafe { feed(&mut out, self.this(), payload.as_ptr()) };
        Ok(starfish::parse_feed_reply(&out.text()))
    }

    fn play(&mut self) -> Result<()> {
        self.call("_ZN17StarfishMediaAPIs4PlayEv").map(|_| ())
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
