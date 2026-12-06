use std::ffi::{c_char, c_int, c_uint, CStr, CString};
use std::sync::Arc;

use libloading::Library;

use hwmedia_core::{Error, Layer, Result};

pub const SDL_INIT_VIDEO: c_uint = 0x0000_0020;
pub const SDL_LIBRARY_ENV: &str = "HWMEDIA_WEBOS_SDL";
pub const SDL_LIBRARY_NAMES: [&str; 2] = ["libSDL2-2.0.so.0", "libSDL2.so"];

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: c_int,
    pub y: c_int,
    pub w: c_int,
    pub h: c_int,
}

type InitFn = unsafe extern "C" fn(c_uint) -> c_int;
type QuitFn = unsafe extern "C" fn();
type ErrorFn = unsafe extern "C" fn() -> *const c_char;
type CreateFn = unsafe extern "C" fn(c_int) -> *const c_char;
type SetFn = unsafe extern "C" fn(*const c_char, *const Rect, *const Rect);
type DestroyFn = unsafe extern "C" fn(*const c_char);

pub struct Sdl {
    init: InitFn,
    quit: QuitFn,
    error: Option<ErrorFn>,
    create: CreateFn,
    set: SetFn,
    destroy: DestroyFn,
    path: String,
    _lib: Library,
}

unsafe impl Send for Sdl {}
unsafe impl Sync for Sdl {}

fn symbol<T: Copy>(lib: &Library, name: &str) -> Option<T> {
    let mut bytes = name.as_bytes().to_vec();
    bytes.push(0);
    unsafe { lib.get::<T>(&*bytes).ok().map(|s| *s) }
}

fn required<T: Copy>(lib: &Library, name: &str, path: &str) -> Result<T> {
    symbol(lib, name).ok_or_else(|| {
        Error::unsupported(
            Layer::Backend,
            format!("{path} has no {name}, so it is not the webOS SDL"),
        )
    })
}

pub fn candidates() -> Vec<String> {
    if let Ok(path) = std::env::var(SDL_LIBRARY_ENV) {
        return vec![path];
    }
    SDL_LIBRARY_NAMES.iter().map(|s| s.to_string()).collect()
}

impl Sdl {
    pub fn open(candidates: &[String]) -> Result<Self> {
        let mut last = None;
        for path in candidates {
            match Self::load(path) {
                Ok(sdl) => return Ok(sdl),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| Error::no_hardware("no SDL library candidates")))
    }

    fn load(path: &str) -> Result<Self> {
        let lib = unsafe { Library::new(path) }.map_err(|e| {
            Error::no_hardware(format!("the SDL library {path} cannot be loaded: {e}"))
        })?;
        let sdl = Self {
            init: required(&lib, "SDL_Init", path)?,
            quit: required(&lib, "SDL_Quit", path)?,
            error: symbol(&lib, "SDL_GetError"),
            create: required(&lib, "SDL_webOSCreateExportedWindow", path)?,
            set: required(&lib, "SDL_webOSSetExportedWindow", path)?,
            destroy: required(&lib, "SDL_webOSDestroyExportedWindow", path)?,
            path: path.to_string(),
            _lib: lib,
        };
        let code = unsafe { (sdl.init)(SDL_INIT_VIDEO) };
        if code != 0 {
            return Err(Error::platform(
                i64::from(code),
                format!("SDL_Init for video failed: {}", sdl.error_text()),
            ));
        }
        Ok(sdl)
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    fn error_text(&self) -> String {
        let Some(f) = self.error else {
            return String::new();
        };
        let raw = unsafe { f() };
        if raw.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(raw) }
                .to_string_lossy()
                .into_owned()
        }
    }
}

impl Drop for Sdl {
    fn drop(&mut self) {
        unsafe { (self.quit)() };
    }
}

pub struct ExportedWindow {
    sdl: Arc<Sdl>,
    id: String,
}

impl ExportedWindow {
    pub fn create(sdl: Arc<Sdl>) -> Result<Self> {
        let raw = unsafe { (sdl.create)(0) };
        if raw.is_null() {
            return Err(Error::platform(
                0,
                format!("SDL_webOSCreateExportedWindow failed: {}", sdl.error_text()),
            ));
        }
        let id = unsafe { CStr::from_ptr(raw) }
            .to_string_lossy()
            .into_owned();
        Ok(Self { sdl, id })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn place(&self, source: Rect, destination: Rect) -> Result<()> {
        let id = CString::new(self.id.as_str())
            .map_err(|_| Error::invalid_config("the exported window id holds a zero byte"))?;
        unsafe { (self.sdl.set)(id.as_ptr(), &source, &destination) };
        Ok(())
    }
}

impl Drop for ExportedWindow {
    fn drop(&mut self) {
        if let Ok(id) = CString::new(self.id.as_str()) {
            unsafe { (self.sdl.destroy)(id.as_ptr()) };
        }
    }
}
