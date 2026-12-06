use std::mem::ManuallyDrop;
use std::sync::OnceLock;

use hwmedia_core::Error;
use windows::core::GUID;
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, MFStartup, MFSTARTUP_FULL, MF_VERSION,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::{VARENUM, VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0};

static STARTED: OnceLock<Result<(), Error>> = OnceLock::new();

pub(crate) fn init() -> Result<(), Error> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    STARTED
        .get_or_init(|| unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_FULL).map_err(|e| os("MFStartup", e))
        })
        .clone()
}

pub(crate) fn os(context: &str, e: windows::core::Error) -> Error {
    Error::platform(i64::from(e.code().0), format!("{context}: {e}"))
}

pub(crate) fn variant_u32(value: u32) -> VARIANT {
    variant(windows::Win32::System::Variant::VT_UI4, |v| v.ulVal = value)
}

pub(crate) fn variant_bool(value: bool) -> VARIANT {
    variant(windows::Win32::System::Variant::VT_BOOL, |v| {
        v.boolVal = windows::Win32::Foundation::VARIANT_BOOL(if value { -1 } else { 0 })
    })
}

pub(crate) fn variant_f32(value: f32) -> VARIANT {
    variant(windows::Win32::System::Variant::VT_R4, |v| v.fltVal = value)
}

fn variant(vt: VARENUM, set: impl FnOnce(&mut VARIANT_0_0_0)) -> VARIANT {
    let mut inner = VARIANT_0_0_0::default();
    set(&mut inner);
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: inner,
            }),
        },
    }
}

pub(crate) fn set_size(attrs: &IMFAttributes, key: &GUID, a: u32, b: u32) -> Result<(), Error> {
    unsafe {
        attrs
            .SetUINT64(key, (u64::from(a) << 32) | u64::from(b))
            .map_err(|e| os("set attribute", e))
    }
}

pub(crate) fn get_size(attrs: &IMFAttributes, key: &GUID) -> Option<(u32, u32)> {
    let v = unsafe { attrs.GetUINT64(key) }.ok()?;
    Some(((v >> 32) as u32, v as u32))
}
