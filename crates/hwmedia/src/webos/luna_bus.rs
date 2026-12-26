use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr;
use std::time::{Duration, Instant};

use libloading::Library;

pub const LS2_LIBRARY_NAMES: [&str; 2] = ["libluna-service2.so.3", "libluna-service2.so"];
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
    magic: std::ffi::c_ulong,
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
            magic: 0,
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
    _libraries: Option<(Library, Library)>,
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
        _libraries: Some((ls2, glib)),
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
    let libraries = match std::env::var(LS2_LIBRARY_ENV) {
        Ok(path) => vec![path],
        Err(_) => LS2_LIBRARY_NAMES.iter().map(|s| s.to_string()).collect(),
    };
    call_with(&libraries, uri, body, deadline, poll)
}

fn call_with(
    libraries: &[String],
    uri: &str,
    body: &str,
    deadline: Duration,
    poll: Duration,
) -> Result<String, String> {
    let mut refused = Vec::new();
    let api = libraries
        .iter()
        .find_map(|library| match load_api(library) {
            Ok(api) => Some(api),
            Err(e) => {
                refused.push(format!("{library} is not usable: {e}"));
                None
            }
        })
        .ok_or_else(|| format!("{uri}: {}", refused.join("; ")))?;
    run(&api, uri, body, deadline, poll)
}

fn run(
    api: &Api,
    uri: &str,
    body: &str,
    deadline: Duration,
    poll: Duration,
) -> Result<String, String> {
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
        if !(api.ls_unregister)(handle, &mut err) {
            (api.ls_error_free)(&mut err);
        }
        (api.context_unref)(context);
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Fake {
        register_ok: bool,
        call_ok: bool,
        reply_after: Option<u32>,
        payload: Option<CString>,
        iterations: u32,
        unregisters: u32,
        unrefs: u32,
        error_frees: u32,
        callback: Option<(Callback, *mut c_void)>,
        error_text: CString,
    }

    thread_local! {
        static FAKE: RefCell<Fake> = RefCell::new(Fake::default());
    }

    fn fake(f: impl FnOnce(&mut Fake)) {
        FAKE.with(|c| {
            let mut fake = Fake {
                register_ok: true,
                call_ok: true,
                error_text: CString::new("denied by the hub").unwrap(),
                ..Fake::default()
            };
            f(&mut fake);
            *c.borrow_mut() = fake;
        });
    }

    fn seen<T>(f: impl FnOnce(&Fake) -> T) -> T {
        FAKE.with(|c| f(&c.borrow()))
    }

    unsafe extern "C" fn error_init(e: *mut LsError) -> bool {
        *e = LsError::new();
        true
    }

    unsafe extern "C" fn error_free(e: *mut LsError) {
        FAKE.with(|c| c.borrow_mut().error_frees += 1);
        (*e).message = ptr::null_mut();
    }

    fn fail(e: *mut LsError) -> bool {
        FAKE.with(|c| unsafe {
            (*e).error_code = 7;
            (*e).message = c.borrow().error_text.as_ptr() as *mut c_char;
        });
        false
    }

    unsafe extern "C" fn register(_: *const c_char, h: *mut Handle, e: *mut LsError) -> bool {
        if !FAKE.with(|c| c.borrow().register_ok) {
            return fail(e);
        }
        *h = 0x10 as Handle;
        true
    }

    unsafe extern "C" fn unregister(_: Handle, _: *mut LsError) -> bool {
        FAKE.with(|c| c.borrow_mut().unregisters += 1);
        true
    }

    unsafe extern "C" fn attach(_: Handle, _: *mut c_void, _: *mut LsError) -> bool {
        true
    }

    unsafe extern "C" fn call_one_reply(
        _: Handle,
        _: *const c_char,
        _: *const c_char,
        cb: Callback,
        ctx: *mut c_void,
        _: *mut c_void,
        e: *mut LsError,
    ) -> bool {
        if !FAKE.with(|c| c.borrow().call_ok) {
            return fail(e);
        }
        FAKE.with(|c| c.borrow_mut().callback = Some((cb, ctx)));
        true
    }

    unsafe extern "C" fn payload(_: *mut c_void) -> *const c_char {
        FAKE.with(|c| {
            c.borrow()
                .payload
                .as_ref()
                .map_or(ptr::null(), |p| p.as_ptr())
        })
    }

    unsafe extern "C" fn context_new() -> *mut c_void {
        0x20 as *mut c_void
    }

    unsafe extern "C" fn iterate(_: *mut c_void, _: c_int) -> c_int {
        let due = FAKE.with(|c| {
            let mut f = c.borrow_mut();
            f.iterations += 1;
            match (f.reply_after, f.callback) {
                (Some(n), Some(cb)) if f.iterations >= n => Some(cb),
                _ => None,
            }
        });
        match due {
            Some((cb, ctx)) => {
                cb(0x10 as Handle, 0x30 as *mut c_void, ctx);
                1
            }
            None => 0,
        }
    }

    unsafe extern "C" fn unref(_: *mut c_void) {
        FAKE.with(|c| c.borrow_mut().unrefs += 1);
    }

    fn api() -> Api {
        Api {
            ls_error_init: error_init,
            ls_error_free: error_free,
            ls_register: register,
            ls_unregister: unregister,
            ls_context_attach: attach,
            ls_call_one_reply: call_one_reply,
            ls_payload: payload,
            context_new,
            context_iteration: iterate,
            context_unref: unref,
            _libraries: None,
        }
    }

    fn run_fake(deadline_ms: u64) -> Result<String, String> {
        run(
            &api(),
            "luna://x/y",
            "{}",
            Duration::from_millis(deadline_ms),
            Duration::from_millis(1),
        )
    }

    #[test]
    fn a_reply_after_some_iterations_is_returned_and_everything_is_released() {
        fake(|f| {
            f.reply_after = Some(4);
            f.payload = Some(CString::new(" {\"returnValue\":true}\n").unwrap());
        });
        assert_eq!(run_fake(2000).unwrap(), "{\"returnValue\":true}");
        assert_eq!(seen(|f| f.iterations), 4);
        assert_eq!((seen(|f| f.unregisters), seen(|f| f.unrefs)), (1, 1));
        assert_eq!(seen(|f| f.error_frees), 0);
    }

    #[test]
    fn no_reply_is_the_deadline_error_and_still_releases_everything() {
        fake(|_| {});
        let why = run_fake(30).unwrap_err();
        assert!(why.contains("luna://x/y"), "{why}");
        assert!(why.contains("30 ms"), "{why}");
        assert_eq!((seen(|f| f.unregisters), seen(|f| f.unrefs)), (1, 1));
    }

    #[test]
    fn a_refused_register_carries_the_library_text_and_frees_the_error_once() {
        fake(|f| f.register_ok = false);
        let why = run_fake(30).unwrap_err();
        assert!(
            why.contains("LSRegister refused: denied by the hub"),
            "{why}"
        );
        assert_eq!(seen(|f| f.error_frees), 1);
        assert_eq!((seen(|f| f.unregisters), seen(|f| f.unrefs)), (0, 0));
    }

    #[test]
    fn a_refused_call_carries_the_library_text_and_releases_everything() {
        fake(|f| f.call_ok = false);
        let why = run_fake(30).unwrap_err();
        assert!(
            why.contains("LSCallOneReply refused: denied by the hub"),
            "{why}"
        );
        assert_eq!(seen(|f| f.error_frees), 1);
        assert_eq!((seen(|f| f.unregisters), seen(|f| f.unrefs)), (1, 1));
    }

    #[test]
    fn an_empty_payload_is_the_empty_reply_error() {
        fake(|f| {
            f.reply_after = Some(1);
            f.payload = Some(CString::new("  ").unwrap());
        });
        let why = run_fake(2000).unwrap_err();
        assert!(why.contains("empty reply"), "{why}");
        assert_eq!((seen(|f| f.unregisters), seen(|f| f.unrefs)), (1, 1));
    }

    #[test]
    fn the_library_names_tried_start_with_the_versioned_one_a_tv_really_has() {
        assert_eq!(LS2_LIBRARY_NAMES[0], "libluna-service2.so.3");
        assert!(LS2_LIBRARY_NAMES.contains(&"libluna-service2.so"));
        let why = call_with(
            &LS2_LIBRARY_NAMES
                .iter()
                .map(|n| format!("/nonexistent/{n}"))
                .collect::<Vec<_>>(),
            "luna://x/y",
            "{}",
            Duration::from_millis(10),
            Duration::from_millis(1),
        )
        .unwrap_err();
        for name in LS2_LIBRARY_NAMES {
            assert!(why.contains(name), "{name} is not named in: {why}");
        }
    }

    #[test]
    fn a_missing_luna_service_library_is_a_reason_naming_the_library() {
        let why = call_with(
            &["/nonexistent/libluna-service2.so".to_string()],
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
