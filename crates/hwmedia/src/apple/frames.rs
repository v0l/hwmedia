use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::Arc;

use crate::{
    ColorSpace, Error, FrameData, Matrix, NativeFrame, NativeKind, PixelFormat, Plane, Primaries,
    Range, Result, Transfer, VideoFrame,
};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFRetained, CFString, CFType};
use objc2_core_video::{
    kCVPixelBufferIOSurfacePropertiesKey, kCVPixelBufferMetalCompatibilityKey,
    kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange,
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
    kCVPixelFormatType_422YpCbCr10BiPlanarVideoRange,
    kCVPixelFormatType_444YpCbCr10BiPlanarVideoRange, CVPixelBuffer, CVPixelBufferCreate,
    CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferGetHeight,
    CVPixelBufferGetHeightOfPlane, CVPixelBufferGetIOSurface, CVPixelBufferGetPixelFormatType,
    CVPixelBufferGetPlaneCount, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
};

use crate::apple::cf::{dict, out_ptr};

pub(crate) struct PixelBuffer(pub CFRetained<CVPixelBuffer>);

unsafe impl Send for PixelBuffer {}
unsafe impl Sync for PixelBuffer {}

pub(crate) const NV12: u32 = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
pub(crate) const P010: u32 = kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange;
pub(crate) const P210: u32 = kCVPixelFormatType_422YpCbCr10BiPlanarVideoRange;
pub(crate) const P444: u32 = kCVPixelFormatType_444YpCbCr10BiPlanarVideoRange;

pub(crate) fn pixel_format_for_depth(bit_depth: u8) -> u32 {
    if bit_depth > 8 {
        P010
    } else {
        NV12
    }
}

pub(crate) fn format_of(code: u32) -> Option<PixelFormat> {
    match code {
        NV12 => Some(PixelFormat::Nv12),
        P010 => Some(PixelFormat::P010),
        P210 => Some(PixelFormat::P210),
        P444 => Some(PixelFormat::I444P16),
        _ => None,
    }
}

pub(crate) fn code_of(format: PixelFormat) -> Option<u32> {
    match format {
        PixelFormat::Nv12 => Some(NV12),
        PixelFormat::P010 => Some(P010),
        PixelFormat::P210 => Some(P210),
        PixelFormat::I444P16 => Some(P444),
        _ => None,
    }
}

pub(crate) fn new_pixel_buffer(width: u32, height: u32, code: u32) -> Result<PixelBuffer> {
    let yes: &CFType = CFBoolean::new(true).as_ref();
    let empty = CFDictionary::<CFString, CFType>::empty();
    let attrs = dict(&[
        (
            unsafe { kCVPixelBufferIOSurfacePropertiesKey },
            empty.as_ref(),
        ),
        (unsafe { kCVPixelBufferMetalCompatibilityKey }, yes),
    ]);
    let mut raw: *mut CVPixelBuffer = ptr::null_mut();
    let status = unsafe {
        CVPixelBufferCreate(
            None,
            width as usize,
            height as usize,
            code,
            Some(attrs.as_opaque()),
            out_ptr(&mut raw),
        )
    };
    crate::apple::cf::check("CVPixelBufferCreate", status)?;
    let raw = NonNull::new(raw).ok_or_else(|| Error::invalid_state("pixel buffer was null"))?;
    Ok(PixelBuffer(unsafe { CFRetained::from_raw(raw) }))
}

struct Locked<'a>(&'a CVPixelBuffer);

impl<'a> Locked<'a> {
    fn new(buffer: &'a CVPixelBuffer, read_only: bool) -> Result<Self> {
        let flags = if read_only {
            CVPixelBufferLockFlags::ReadOnly
        } else {
            CVPixelBufferLockFlags(0)
        };
        let status = unsafe { CVPixelBufferLockBaseAddress(buffer, flags) };
        crate::apple::cf::check("CVPixelBufferLockBaseAddress", status)?;
        Ok(Self(buffer))
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        unsafe { CVPixelBufferUnlockBaseAddress(self.0, CVPixelBufferLockFlags(0)) };
    }
}

pub(crate) fn fill_from_cpu(
    buffer: &PixelBuffer,
    format: PixelFormat,
    planes: &[Plane],
) -> Result<()> {
    let target: &CVPixelBuffer = &buffer.0;
    let count = CVPixelBufferGetPlaneCount(target);
    let flat = planes.len() == 1 && count == 2;
    let _lock = Locked::new(target, false)?;
    let height = CVPixelBufferGetHeight(target);
    let bytes_per_sample = if matches!(
        format,
        PixelFormat::P010 | PixelFormat::P210 | PixelFormat::I444P16
    ) {
        2
    } else {
        1
    };
    for index in 0..count {
        let rows = CVPixelBufferGetHeightOfPlane(target, index);
        let dst_stride = CVPixelBufferGetBytesPerRowOfPlane(target, index);
        let dst = CVPixelBufferGetBaseAddressOfPlane(target, index) as *mut u8;
        let (src, src_stride): (&[u8], usize) = if flat {
            let stride = planes[0].stride;
            let offset = if index == 0 { 0 } else { stride * height };
            let data = &planes[0].data;
            if offset > data.len() {
                return Err(Error::invalid_config("frame plane is too small"));
            }
            (&data[offset..], stride)
        } else {
            let plane = planes
                .get(index)
                .ok_or_else(|| Error::invalid_config("frame is missing a plane"))?;
            (&plane.data[..], plane.stride)
        };
        let row_bytes = CVPixelBufferGetWidth(target) * bytes_per_sample;
        let row_bytes = row_bytes.min(dst_stride).min(src_stride);
        for row in 0..rows {
            let from = row * src_stride;
            if from + row_bytes > src.len() {
                return Err(Error::invalid_config("frame plane is too small"));
            }
            unsafe {
                ptr::copy_nonoverlapping(
                    src.as_ptr().add(from),
                    dst.add(row * dst_stride),
                    row_bytes,
                )
            };
        }
    }
    Ok(())
}

pub(crate) fn read_to_cpu(buffer: &CVPixelBuffer) -> Result<(PixelFormat, Vec<Plane>)> {
    let code = CVPixelBufferGetPixelFormatType(buffer);
    let format = format_of(code)
        .ok_or_else(|| Error::unsupported(crate::Layer::Os, "decoder pixel format"))?;
    Ok((format, read_planes(buffer)?))
}

pub(crate) fn read_planes(buffer: &CVPixelBuffer) -> Result<Vec<Plane>> {
    let _lock = Locked::new(buffer, true)?;
    let count = CVPixelBufferGetPlaneCount(buffer);
    let mut planes = Vec::new();
    for index in 0..count {
        let rows = CVPixelBufferGetHeightOfPlane(buffer, index);
        let stride = CVPixelBufferGetBytesPerRowOfPlane(buffer, index);
        let src = CVPixelBufferGetBaseAddressOfPlane(buffer, index) as *const u8;
        let mut data = vec![0u8; rows * stride];
        unsafe { ptr::copy_nonoverlapping(src, data.as_mut_ptr(), rows * stride) };
        planes.push(Plane { data, stride });
    }
    Ok(planes)
}

pub(crate) fn native_of(buffer: &PixelBuffer) -> NativeFrame {
    let handle = CFRetained::as_ptr(&buffer.0).as_ptr() as usize;
    NativeFrame {
        kind: NativeKind::CvPixelBuffer,
        handle,
        drm_fourcc: 0,
        drm_modifier: 0,
        device: None,
        dma_planes: Vec::new(),
        owner: Some(Arc::new(PixelBuffer(buffer.0.clone()))),
    }
}

pub fn native_frame_from_cpu(
    width: u32,
    height: u32,
    format: PixelFormat,
    planes: &[Plane],
) -> Result<NativeFrame> {
    let code = code_of(format)
        .ok_or_else(|| Error::unsupported(crate::Layer::Os, "pixel format for a native frame"))?;
    let buffer = new_pixel_buffer(width, height, code)?;
    fill_from_cpu(&buffer, format, planes)?;
    Ok(native_of(&buffer))
}

pub fn io_surface_handle(frame: &NativeFrame) -> Option<usize> {
    if frame.kind == NativeKind::IoSurface {
        return Some(frame.handle);
    }
    if frame.kind != NativeKind::CvPixelBuffer || frame.handle == 0 {
        return None;
    }
    let buffer = unsafe { &*(frame.handle as *const CVPixelBuffer) };
    let surface = CVPixelBufferGetIOSurface(Some(buffer))?;
    Some(CFRetained::as_ptr(&surface).as_ptr() as usize)
}

pub(crate) fn buffer_from_native(frame: &NativeFrame) -> Result<PixelBuffer> {
    if frame.kind != NativeKind::CvPixelBuffer || frame.handle == 0 {
        return Err(Error::unsupported(
            crate::Layer::Backend,
            "only CVPixelBuffer native frames are accepted as encoder input",
        ));
    }
    let raw = NonNull::new(frame.handle as *mut CVPixelBuffer).expect("handle checked");
    Ok(PixelBuffer(unsafe { CFRetained::retain(raw) }))
}

pub(crate) fn color_of(buffer: &CVPixelBuffer) -> ColorSpace {
    use objc2_core_video::{
        kCVImageBufferColorPrimariesKey, kCVImageBufferColorPrimaries_ITU_R_2020,
        kCVImageBufferColorPrimaries_ITU_R_709_2, kCVImageBufferColorPrimaries_P3_D65,
        kCVImageBufferTransferFunctionKey, kCVImageBufferTransferFunction_ITU_R_2100_HLG,
        kCVImageBufferTransferFunction_ITU_R_709_2,
        kCVImageBufferTransferFunction_SMPTE_ST_2084_PQ, kCVImageBufferTransferFunction_sRGB,
        kCVImageBufferYCbCrMatrixKey, kCVImageBufferYCbCrMatrix_ITU_R_2020,
        kCVImageBufferYCbCrMatrix_ITU_R_601_4, kCVImageBufferYCbCrMatrix_ITU_R_709_2,
    };
    let attachment = |key: &CFString| unsafe { buffer.attachment(key, ptr::null_mut()) };
    let same = |value: &Option<CFRetained<CFType>>, other: &CFString| {
        value
            .as_ref()
            .and_then(|v| v.downcast_ref::<CFString>())
            .is_some_and(|s| s == other)
    };
    let primaries = attachment(unsafe { kCVImageBufferColorPrimariesKey });
    let transfer = attachment(unsafe { kCVImageBufferTransferFunctionKey });
    let matrix = attachment(unsafe { kCVImageBufferYCbCrMatrixKey });
    ColorSpace {
        primaries: if same(&primaries, unsafe {
            kCVImageBufferColorPrimaries_ITU_R_709_2
        }) {
            Primaries::Bt709
        } else if same(&primaries, unsafe {
            kCVImageBufferColorPrimaries_ITU_R_2020
        }) {
            Primaries::Bt2020
        } else if same(&primaries, unsafe { kCVImageBufferColorPrimaries_P3_D65 }) {
            Primaries::DisplayP3
        } else {
            Primaries::Unspecified
        },
        transfer: if same(&transfer, unsafe {
            kCVImageBufferTransferFunction_ITU_R_709_2
        }) {
            Transfer::Bt709
        } else if same(&transfer, unsafe { kCVImageBufferTransferFunction_sRGB }) {
            Transfer::Srgb
        } else if same(&transfer, unsafe {
            kCVImageBufferTransferFunction_SMPTE_ST_2084_PQ
        }) {
            Transfer::Pq
        } else if same(&transfer, unsafe {
            kCVImageBufferTransferFunction_ITU_R_2100_HLG
        }) {
            Transfer::Hlg
        } else {
            Transfer::Unspecified
        },
        matrix: if same(&matrix, unsafe { kCVImageBufferYCbCrMatrix_ITU_R_709_2 }) {
            Matrix::Bt709
        } else if same(&matrix, unsafe { kCVImageBufferYCbCrMatrix_ITU_R_601_4 }) {
            Matrix::Bt601
        } else if same(&matrix, unsafe { kCVImageBufferYCbCrMatrix_ITU_R_2020 }) {
            Matrix::Bt2020
        } else {
            Matrix::Unspecified
        },
        range: Range::Limited,
    }
}

pub(crate) fn video_frame(
    buffer: PixelBuffer,
    pts_us: i64,
    duration_us: Option<i64>,
    cpu: Option<PixelFormat>,
) -> Result<VideoFrame> {
    let width = CVPixelBufferGetWidth(&buffer.0) as u32;
    let height = CVPixelBufferGetHeight(&buffer.0) as u32;
    let color = color_of(&buffer.0);
    let data = match cpu {
        Some(want) => {
            let (format, planes) = read_to_cpu(&buffer.0)?;
            if format != want {
                return Err(Error::unsupported(
                    crate::Layer::Backend,
                    format!("decoder produced {format:?} and {want:?} was requested"),
                ));
            }
            FrameData::Cpu { format, planes }
        }
        None => FrameData::Native(native_of(&buffer)),
    };
    Ok(VideoFrame {
        width,
        height,
        pts_us,
        duration_us,
        color,
        hdr: None,
        data,
    })
}

#[allow(dead_code)]
fn _void(_: *mut c_void) {}
