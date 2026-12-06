use std::ffi::c_void;
use std::ptr::NonNull;

use hwmedia_core::{Error, ErrorKind, Layer};
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_media::{CMTime, CMTimeFlags};

pub(crate) type Status = i32;

pub(crate) const TIMESCALE: i32 = 1_000_000;

pub(crate) fn time_us(us: i64) -> CMTime {
    CMTime {
        value: us,
        timescale: TIMESCALE,
        flags: CMTimeFlags::Valid,
        epoch: 0,
    }
}

pub(crate) fn invalid_time() -> CMTime {
    CMTime {
        value: 0,
        timescale: 0,
        flags: CMTimeFlags(0),
        epoch: 0,
    }
}

pub(crate) fn us_of(time: CMTime) -> Option<i64> {
    if !time.flags.contains(CMTimeFlags::Valid) || time.timescale <= 0 {
        return None;
    }
    if time.timescale == TIMESCALE {
        return Some(time.value);
    }
    Some((i128::from(time.value) * i128::from(TIMESCALE) / i128::from(time.timescale)) as i64)
}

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

pub(crate) struct SendRetained<T: ?Sized>(pub CFRetained<T>);

unsafe impl<T: ?Sized> Send for SendRetained<T> {}
unsafe impl<T: ?Sized> Sync for SendRetained<T> {}

impl<T: ?Sized> std::ops::Deref for SendRetained<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}
