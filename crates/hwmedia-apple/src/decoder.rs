use std::ffi::c_void;
use std::ptr;

use hwmedia_core::{Error, Result};
use objc2_core_foundation::{CFBoolean, CFRetained, CFType};
use objc2_core_media::{CMTime, CMVideoCodecType, CMVideoFormatDescription};
use objc2_core_video::CVImageBuffer;
use objc2_video_toolbox::{
    kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder,
    kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder, VTDecodeInfoFlags,
    VTDecompressionOutputCallbackRecord, VTDecompressionSession,
};

use crate::cf::{check, dict, out_ptr, Status};

pub(crate) type Callback = unsafe extern "C-unwind" fn(
    *mut c_void,
    *mut c_void,
    Status,
    VTDecodeInfoFlags,
    *mut CVImageBuffer,
    CMTime,
    CMTime,
);

unsafe extern "C-unwind" fn ignore(
    _: *mut c_void,
    _: *mut c_void,
    _: Status,
    _: VTDecodeInfoFlags,
    _: *mut CVImageBuffer,
    _: CMTime,
    _: CMTime,
) {
}

pub(crate) fn create_session(
    _codec_type: CMVideoCodecType,
    description: &CMVideoFormatDescription,
    sink: Option<(Callback, *mut c_void)>,
    hardware_only: bool,
) -> Result<(CFRetained<VTDecompressionSession>, ())> {
    let yes: &CFType = CFBoolean::new(true).as_ref();
    let spec = if hardware_only {
        dict(&[
            (
                unsafe { kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder },
                yes,
            ),
            (
                unsafe { kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder },
                yes,
            ),
        ])
    } else {
        dict(&[])
    };
    let (callback, refcon) = sink.unwrap_or((ignore, ptr::null_mut()));
    let record = VTDecompressionOutputCallbackRecord {
        decompressionOutputCallback: Some(callback),
        decompressionOutputRefCon: refcon,
    };
    let mut raw: *mut VTDecompressionSession = ptr::null_mut();
    let status = unsafe {
        VTDecompressionSession::create(
            None,
            description,
            Some(spec.as_opaque()),
            None,
            &record,
            out_ptr(&mut raw),
        )
    };
    check("VTDecompressionSessionCreate", status)?;
    let raw = ptr::NonNull::new(raw)
        .ok_or_else(|| Error::invalid_state("decompression session was null"))?;
    Ok((unsafe { CFRetained::from_raw(raw) }, ()))
}
