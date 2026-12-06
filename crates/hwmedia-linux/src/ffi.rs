use std::ffi::{c_char, c_int, c_uint, c_void, CStr};
use std::sync::Arc;

use libloading::Library;

pub type VaDisplay = *mut c_void;
pub type VaStatus = c_int;
pub type VaConfigId = c_uint;

pub const VA_STATUS_SUCCESS: VaStatus = 0;
pub const VA_ATTRIB_NOT_SUPPORTED: u32 = 0x8000_0000;

pub const ATTRIB_RT_FORMAT: u32 = 0;
pub const ATTRIB_RATE_CONTROL: u32 = 5;
pub const ATTRIB_MAX_PICTURE_WIDTH: u32 = 18;
pub const ATTRIB_MAX_PICTURE_HEIGHT: u32 = 19;

pub const SURFACE_ATTRIB_MAX_WIDTH: i32 = 3;
pub const SURFACE_ATTRIB_MAX_HEIGHT: i32 = 5;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ConfigAttrib {
    pub kind: u32,
    pub value: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GenericValue {
    pub kind: i32,
    pub value: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SurfaceAttrib {
    pub kind: i32,
    pub flags: u32,
    pub value: GenericValue,
}

type GetDisplayDrm = unsafe extern "C" fn(c_int) -> VaDisplay;
type Initialize = unsafe extern "C" fn(VaDisplay, *mut c_int, *mut c_int) -> VaStatus;
type Terminate = unsafe extern "C" fn(VaDisplay) -> VaStatus;
type MaxNum = unsafe extern "C" fn(VaDisplay) -> c_int;
type QueryProfiles = unsafe extern "C" fn(VaDisplay, *mut c_int, *mut c_int) -> VaStatus;
type QueryEntrypoints = unsafe extern "C" fn(VaDisplay, c_int, *mut c_int, *mut c_int) -> VaStatus;
type GetAttribs =
    unsafe extern "C" fn(VaDisplay, c_int, c_int, *mut ConfigAttrib, c_int) -> VaStatus;
type CreateConfig = unsafe extern "C" fn(
    VaDisplay,
    c_int,
    c_int,
    *mut ConfigAttrib,
    c_int,
    *mut VaConfigId,
) -> VaStatus;
type DestroyConfig = unsafe extern "C" fn(VaDisplay, VaConfigId) -> VaStatus;
type QuerySurfaceAttribs =
    unsafe extern "C" fn(VaDisplay, VaConfigId, *mut SurfaceAttrib, *mut c_uint) -> VaStatus;
type ErrorStr = unsafe extern "C" fn(VaStatus) -> *const c_char;
type VendorString = unsafe extern "C" fn(VaDisplay) -> *const c_char;

pub struct Va {
    _va: Library,
    _va_drm: Library,
    pub get_display_drm: GetDisplayDrm,
    pub initialize: Initialize,
    pub terminate: Terminate,
    pub max_num_profiles: MaxNum,
    pub max_num_entrypoints: MaxNum,
    pub query_profiles: QueryProfiles,
    pub query_entrypoints: QueryEntrypoints,
    pub get_attribs: GetAttribs,
    pub create_config: CreateConfig,
    pub destroy_config: DestroyConfig,
    pub query_surface_attribs: QuerySurfaceAttribs,
    error_str: ErrorStr,
    vendor_string: VendorString,
}

fn open_first(names: &[&str]) -> Result<Library, String> {
    let mut last = String::new();
    for name in names {
        match unsafe { Library::new(name) } {
            Ok(lib) => return Ok(lib),
            Err(e) => last = e.to_string(),
        }
    }
    Err(last)
}

macro_rules! sym {
    ($lib:expr, $name:literal) => {
        *unsafe { $lib.get($name) }.map_err(|e| e.to_string())?
    };
}

impl Va {
    pub fn load() -> Result<Arc<Va>, String> {
        let va = open_first(&["libva.so.2", "libva.so"])?;
        let va_drm = open_first(&["libva-drm.so.2", "libva-drm.so"])?;
        Ok(Arc::new(Va {
            get_display_drm: sym!(va_drm, b"vaGetDisplayDRM\0"),
            initialize: sym!(va, b"vaInitialize\0"),
            terminate: sym!(va, b"vaTerminate\0"),
            max_num_profiles: sym!(va, b"vaMaxNumProfiles\0"),
            max_num_entrypoints: sym!(va, b"vaMaxNumEntrypoints\0"),
            query_profiles: sym!(va, b"vaQueryConfigProfiles\0"),
            query_entrypoints: sym!(va, b"vaQueryConfigEntrypoints\0"),
            get_attribs: sym!(va, b"vaGetConfigAttributes\0"),
            create_config: sym!(va, b"vaCreateConfig\0"),
            destroy_config: sym!(va, b"vaDestroyConfig\0"),
            query_surface_attribs: sym!(va, b"vaQuerySurfaceAttributes\0"),
            error_str: sym!(va, b"vaErrorStr\0"),
            vendor_string: sym!(va, b"vaQueryVendorString\0"),
            _va: va,
            _va_drm: va_drm,
        }))
    }

    pub fn describe(&self, status: VaStatus) -> String {
        let text = unsafe { (self.error_str)(status) };
        if text.is_null() {
            return format!("status {status}");
        }
        unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned()
    }

    pub fn vendor(&self, display: VaDisplay) -> String {
        let text = unsafe { (self.vendor_string)(display) };
        if text.is_null() {
            return String::new();
        }
        unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned()
    }
}
