use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr;
use std::time::{Duration, Instant};

use libloading::Library;

pub const LS2_LIBRARY: &str = "libluna-service2.so";
pub const GLIB_LIBRARY: &str = "libglib-2.0.so.0";
pub const LS2_LIBRARY_ENV: &str = "HWMEDIA_WEBOS_LS2_LIBRARY";

#[repr(C)]
struct LsError {
    error_code: c_int,
    message: *mut c_char,
    file: *const c_char,
    line: c_int,
    func: *const c_char,
    padding: *mut c_void,
}

impl LsError {
    fn new() -> Self {
        LsError {
            error_code: 0,
            message: ptr::null_mut(),
            file: ptr::null(),
            line: 0,
            func: ptr::null(),
            padding: ptr::null_mut(),
        }
    }

    fn text(&self) -> String {
        if self.message.is_null() {
            return format!("error {}", self.error_code);
        }
        unsafe { CStr::from_ptr(self.message) }
            .to_string_lossy()
            .into_owned()
    }
}

type Handle = *mut c_void;
type Callback = extern "C" fn(Handle, *mut c_void, *mut c_void) -> bool;

struct Api {
    ls_error_init: unsafe extern "C" fn(*mut LsError) -> bool,
    ls_error_free: unsafe extern "C" fn(*mut LsError),
    ls_register: unsafe extern "C" fn(*const c_char, *mut Handle, *mut LsError) -> bool,
    ls_unregister: unsafe extern "C" fn(Handle, *mut LsError) -> bool,
    ls_context_attach: unsafe extern "C" fn(Handle, *mut c_void, *mut LsError) -> bool,
    ls_call_one_reply: unsafe extern "C" fn(
        Handle,
        *const c_char,
        *const c_char,
        Callback,
        *mut c_void,
        *mut c_void,
        *mut LsError,
    ) -> bool,
    ls_payload: unsafe extern "C" fn(*mut c_void) -> *const c_char,
    context_new: unsafe extern "C" fn() -> *mut c_void,
    context_iteration: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    context_unref: unsafe extern "C" fn(*mut c_void),
    _ls2: Library,
    _glib: Library,
}

fn symbol<T: Copy>(lib: &Library, name: &str) -> Result<T, String> {
    unsafe { lib.get::<T>(name.as_bytes()) }
        .map(|s| *s)
        .map_err(|e| format!("{name}: {e}"))
}

fn load_api(ls2_name: &str) -> Result<Api, String> {
    let ls2 = unsafe { Library::new(ls2_name) }.map_err(|e| format!("{ls2_name}: {e}"))?;
    let glib = unsafe { Library::new(GLIB_LIBRARY) }.map_err(|e| format!("{GLIB_LIBRARY}: {e}"))?;
    Ok(Api {
        ls_error_init: symbol(&ls2, "LSErrorInit")?,
        ls_error_free: symbol(&ls2, "LSErrorFree")?,
        ls_register: symbol(&ls2, "LSRegister")?,
        ls_unregister: symbol(&ls2, "LSUnregister")?,
        ls_context_attach: symbol(&ls2, "LSGmainContextAttach")?,
        ls_call_one_reply: symbol(&ls2, "LSCallOneReply")?,
        ls_payload: symbol(&ls2, "LSMessageGetPayload")?,
        context_new: symbol(&glib, "g_main_context_new")?,
        context_iteration: symbol(&glib, "g_main_context_iteration")?,
        context_unref: symbol(&glib, "g_main_context_unref")?,
        _ls2: ls2,
        _glib: glib,
    })
}

struct Reply {
    payload: Option<String>,
    api_payload: unsafe extern "C" fn(*mut c_void) -> *const c_char,
}

extern "C" fn on_reply(_handle: Handle, message: *mut c_void, ctx: *mut c_void) -> bool {
    let reply = unsafe { &mut *(ctx as *mut Reply) };
    let raw = unsafe { (reply.api_payload)(message) };
    let text = if raw.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(raw) }
            .to_string_lossy()
            .into_owned()
    };
    reply.payload = Some(text);
    true
}

pub fn call(uri: &str, body: &str, deadline: Duration, poll: Duration) -> Result<String, String> {
    let library = std::env::var(LS2_LIBRARY_ENV).unwrap_or_else(|_| LS2_LIBRARY.to_string());
    call_with(&library, uri, body, deadline, poll)
}

fn call_with(
    library: &str,
    uri: &str,
    body: &str,
    deadline: Duration,
    poll: Duration,
) -> Result<String, String> {
    let api = load_api(library).map_err(|e| format!("{uri}: {library} is not usable: {e}"))?;
    let refused = |what: &str, err: &mut LsError| {
        let text = err.text();
        unsafe { (api.ls_error_free)(err) };
        format!("{uri}: {what} refused: {text}")
    };
    let c_uri = CString::new(uri).map_err(|e| format!("{uri}: {e}"))?;
    let c_body = CString::new(body).map_err(|e| format!("{uri}: {e}"))?;
    let mut err = LsError::new();
    unsafe { (api.ls_error_init)(&mut err) };
    let mut handle: Handle = ptr::null_mut();
    if !unsafe { (api.ls_register)(ptr::null(), &mut handle, &mut err) } {
        return Err(refused("LSRegister", &mut err));
    }
    let context = unsafe { (api.context_new)() };
    let mut reply = Reply {
        payload: None,
        api_payload: api.ls_payload,
    };
    let outcome = (|| {
        if !unsafe { (api.ls_context_attach)(handle, context, &mut err) } {
            return Err(refused("LSGmainContextAttach", &mut err));
        }
        let sent = unsafe {
            (api.ls_call_one_reply)(
                handle,
                c_uri.as_ptr(),
                c_body.as_ptr(),
                on_reply,
                &mut reply as *mut Reply as *mut c_void,
                ptr::null_mut(),
                &mut err,
            )
        };
        if !sent {
            return Err(refused("LSCallOneReply", &mut err));
        }
        let started = Instant::now();
        while reply.payload.is_none() {
            if started.elapsed() >= deadline {
                return Err(format!(
                    "{uri} gave no reply on the luna bus in {} ms",
                    deadline.as_millis()
                ));
            }
            if unsafe { (api.context_iteration)(context, 0) } == 0 {
                std::thread::sleep(poll);
            }
        }
        match reply.payload.take() {
            Some(text) if !text.trim().is_empty() => Ok(text.trim().to_string()),
            _ => Err(format!("{uri} gave an empty reply on the luna bus")),
        }
    })();
    unsafe {
        (api.ls_unregister)(handle, &mut err);
        (api.context_unref)(context);
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_luna_service_library_is_a_reason_naming_the_library() {
        let why = call_with(
            "/nonexistent/libluna-service2.so",
            "luna://x/y",
            "{}",
            Duration::from_millis(10),
            Duration::from_millis(1),
        )
        .unwrap_err();
        assert!(why.contains("luna://x/y"), "{why}");
        assert!(why.contains("libluna-service2.so"), "{why}");
    }
}
