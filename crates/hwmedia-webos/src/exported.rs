use std::ffi::{c_char, c_int, c_uint, c_void, CStr, CString};
use std::sync::Arc;

use libloading::Library;

use hwmedia_core::{Error, Layer, Result};

pub const SDL_INIT_VIDEO: c_uint = 0x0000_0020;
pub const SDL_LIBRARY_ENV: &str = "HWMEDIA_WEBOS_SDL";
pub const SDL_LIBRARY_NAMES: [&str; 2] = ["libSDL2-2.0.so.0", "libSDL2.so"];

const SDL_WINDOW_HIDDEN: c_uint = 0x0000_0008;
const SDL_WINDOWPOS_UNDEFINED: c_int = 0x1FFF_0000;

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
type WindowFn =
    unsafe extern "C" fn(*const c_char, c_int, c_int, c_int, c_int, c_uint) -> *mut c_void;
type WindowDestroyFn = unsafe extern "C" fn(*mut c_void);

pub struct Sdl {
    init: InitFn,
    quit: QuitFn,
    error: Option<ErrorFn>,
    create: CreateFn,
    set: SetFn,
    destroy: DestroyFn,
    create_window: WindowFn,
    destroy_window: WindowDestroyFn,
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

extern "C" {
    fn fork() -> c_int;
    fn waitpid(pid: c_int, status: *mut c_int, options: c_int) -> c_int;
    fn _exit(code: c_int) -> !;
}

fn probe_child(candidates: &[String]) -> c_int {
    let Ok(sdl) = Sdl::open(candidates) else {
        return 1;
    };
    match ExportedWindow::create(Arc::new(sdl)) {
        Ok(window) => {
            drop(window);
            0
        }
        Err(_) => 2,
    }
}

fn display_socket() -> String {
    let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    let name = std::env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| "wayland-0".into());
    format!("{dir}/{name}")
}

pub fn preflight(candidates: &[String]) -> Result<()> {
    let socket = display_socket();
    let pid = unsafe { fork() };
    if pid < 0 {
        return Err(Error::platform(
            i64::from(pid),
            "fork for the SDL probe failed",
        ));
    }
    if pid == 0 {
        let code = probe_child(candidates);
        unsafe { _exit(code) };
    }
    let mut status: c_int = 0;
    let waited = unsafe { waitpid(pid, &mut status, 0) };
    if waited != pid {
        return Err(Error::platform(0, "waiting for the SDL probe failed"));
    }
    let signal = status & 0x7f;
    if signal != 0 {
        return Err(Error::unsupported(
            Layer::Backend,
            format!(
                "the webOS SDL crashed (signal {signal}) while creating a window on {socket}; \
                 the process is probably not registered as a webOS app with the shell"
            ),
        ));
    }
    Ok(())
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
            create_window: required(&lib, "SDL_CreateWindow", path)?,
            destroy_window: required(&lib, "SDL_DestroyWindow", path)?,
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
    host: *mut c_void,
}

unsafe impl Send for ExportedWindow {}

impl ExportedWindow {
    pub fn create(sdl: Arc<Sdl>) -> Result<Self> {
        let host = unsafe {
            (sdl.create_window)(
                c"hwmedia".as_ptr(),
                SDL_WINDOWPOS_UNDEFINED,
                SDL_WINDOWPOS_UNDEFINED,
                1920,
                1080,
                SDL_WINDOW_HIDDEN,
            )
        };
        if host.is_null() {
            return Err(Error::platform(
                0,
                format!("SDL_CreateWindow failed: {}", sdl.error_text()),
            ));
        }
        let raw = unsafe { (sdl.create)(0) };
        if raw.is_null() {
            let text = sdl.error_text();
            unsafe { (sdl.destroy_window)(host) };
            return Err(Error::platform(
                0,
                format!("SDL_webOSCreateExportedWindow failed: {text}"),
            ));
        }
        let id = unsafe { CStr::from_ptr(raw) }
            .to_string_lossy()
            .into_owned();
        Ok(Self { sdl, id, host })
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
        unsafe { (self.sdl.destroy_window)(self.host) };
    }
}
