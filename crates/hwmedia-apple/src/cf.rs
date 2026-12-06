use std::ffi::c_void;
use std::ptr::NonNull;

use hwmedia_core::{Error, ErrorKind, Layer};
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType};

pub(crate) type Status = i32;

pub(crate) fn num(value: i64) -> CFRetained<CFNumber> {
    CFNumber::new_i64(value)
}

pub(crate) fn float(value: f64) -> CFRetained<CFNumber> {
    CFNumber::new_f64(value)
}

pub(crate) fn dict(pairs: &[(&CFString, &CFType)]) -> CFRetained<CFDictionary<CFString, CFType>> {
    let keys: Vec<&CFString> = pairs.iter().map(|(k, _)| *k).collect();
    let values: Vec<&CFType> = pairs.iter().map(|(_, v)| *v).collect();
    CFDictionary::from_slices(&keys, &values)
}

pub(crate) fn out_ptr<T>(slot: &mut *mut T) -> NonNull<*mut T> {
    NonNull::from(slot)
}

pub(crate) fn out_const_ptr<T>(slot: &mut *const T) -> NonNull<*const T> {
    NonNull::from(slot)
}

pub(crate) fn void(ptr: *mut c_void) -> *mut c_void {
    ptr
}

pub(crate) fn os_error(what: &str, status: Status) -> Error {
    let kind = match status {
        -12913 | -12915 | -12904 | -17691 => ErrorKind::ResourceLimit,
        -12906 | -12908 => ErrorKind::NoHardware,
        other => ErrorKind::Platform(i64::from(other)),
    };
    let layer = if matches!(kind, ErrorKind::NoHardware) {
        Layer::Capability
    } else {
        Layer::Os
    };
    Error::new(layer, kind, format!("{what} failed with status {status}"))
}

pub(crate) fn check(what: &str, status: Status) -> hwmedia_core::Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(os_error(what, status))
    }
}
