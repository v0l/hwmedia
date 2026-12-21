use std::ffi::{c_char, c_int, c_void};

type EventFn = unsafe extern "C" fn(c_int, i64, *const c_char, *mut c_void);

#[export_name = "_ZN17StarfishMediaAPIsC1EPKc"]
pub unsafe extern "C" fn ctor(_this: *mut c_void, _id: *const c_char) {}

#[export_name = "_ZN17StarfishMediaAPIsD1Ev"]
pub unsafe extern "C" fn dtor(_this: *mut c_void) {}

#[export_name = "_ZN17StarfishMediaAPIs4LoadEPKcPFvixS1_PvES2_"]
pub unsafe extern "C" fn load(
    _this: *mut c_void,
    _payload: *const c_char,
    _event: EventFn,
    _data: *mut c_void,
) -> bool {
    true
}

#[export_name = "_ZN17StarfishMediaAPIs4FeedB5cxx11EPKc"]
pub unsafe extern "C" fn feed(_out: *mut c_void, _this: *mut c_void, _payload: *const c_char) {}

#[export_name = "_ZN17StarfishMediaAPIs6UnloadEv"]
pub unsafe extern "C" fn unload(_this: *mut c_void) -> bool {
    true
}
