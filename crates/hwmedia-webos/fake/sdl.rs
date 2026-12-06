use std::ffi::{c_char, c_int, c_uint, CStr, CString};
use std::sync::Mutex;

struct State {
    log: Vec<String>,
    fail: Vec<String>,
    created: u32,
}

static STATE: Mutex<State> = Mutex::new(State {
    log: Vec::new(),
    fail: Vec::new(),
    created: 0,
});

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn record(line: String) {
    state().log.push(line);
}

fn failing(name: &str) -> bool {
    state().fail.iter().any(|n| n == name)
}

fn text(ptr: *const c_char) -> String {
    if ptr.is_null() {
        "null".to_string()
    } else {
        unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned()
    }
}

#[repr(C)]
pub struct Rect {
    x: c_int,
    y: c_int,
    w: c_int,
    h: c_int,
}

fn rect(r: *const Rect) -> String {
    let r = unsafe { &*r };
    format!("{},{} {}x{}", r.x, r.y, r.w, r.h)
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
pub extern "C" fn fake_fail(name: *const c_char, _after: c_uint) {
    state().fail.push(text(name));
}

#[no_mangle]
pub extern "C" fn fake_clear_failures() {
    let mut s = state();
    s.fail.clear();
    s.created = 0;
}

#[no_mangle]
pub extern "C" fn SDL_GetError() -> *const c_char {
    c"fake sdl error".as_ptr()
}

#[no_mangle]
pub extern "C" fn SDL_Init(flags: c_uint) -> c_int {
    record(format!("SDL_Init {flags:#x}"));
    if failing("SDL_Init") {
        -1
    } else {
        0
    }
}

#[no_mangle]
pub extern "C" fn SDL_Quit() {
    record("SDL_Quit".to_string());
}

#[no_mangle]
pub extern "C" fn SDL_CreateWindow(
    title: *const c_char,
    _x: c_int,
    _y: c_int,
    w: c_int,
    h: c_int,
    flags: c_uint,
) -> *mut std::ffi::c_void {
    record(format!("SDL_CreateWindow {} {w}x{h} {flags:#x}", text(title)));
    if failing("SDL_CreateWindow_crash") {
        std::process::abort();
    }
    if failing("SDL_CreateWindow") {
        return std::ptr::null_mut();
    }
    0x1000 as *mut std::ffi::c_void
}

#[no_mangle]
pub extern "C" fn SDL_DestroyWindow(_window: *mut std::ffi::c_void) {
    record("SDL_DestroyWindow".to_string());
}

#[no_mangle]
pub extern "C" fn SDL_webOSCreateExportedWindow(kind: c_int) -> *const c_char {
    record(format!("SDL_webOSCreateExportedWindow {kind}"));
    if failing("SDL_webOSCreateExportedWindow") {
        return std::ptr::null();
    }
    let mut s = state();
    s.created += 1;
    match s.created {
        1 => c"fake-window-1".as_ptr(),
        _ => c"fake-window-n".as_ptr(),
    }
}

#[no_mangle]
pub extern "C" fn SDL_webOSSetExportedWindow(id: *const c_char, src: *const Rect, dst: *const Rect) {
    record(format!(
        "SDL_webOSSetExportedWindow {} src={} dst={}",
        text(id),
        rect(src),
        rect(dst)
    ));
}

#[no_mangle]
pub extern "C" fn SDL_webOSDestroyExportedWindow(id: *const c_char) {
    record(format!("SDL_webOSDestroyExportedWindow {}", text(id)));
}
