use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::Arc;

use cudarc::driver::sys::{
    cuCtxPopCurrent_v2, cuCtxPushCurrent_v2, cuMemGetHandleForAddressRange, CUmemRangeHandleType,
    CUresult,
};
use cudarc::driver::CudaContext;
use hwmedia_core::{
    DmaBufPlane, Error, FrameData, Layer, NativeFrame, NativeKind, PixelFormat, VideoFrame,
};

const DRM_FORMAT_NV12: u32 = 0x3231_564e;
const DRM_FORMAT_MOD_LINEAR: u64 = 0;
const PAGE: usize = 4096;

struct Owner {
    _fd: OwnedFd,
    _source: NativeFrame,
}

fn refused(result: CUresult, what: &str) -> Error {
    Error::unsupported(
        Layer::Os,
        format!("the driver refused {what}: {result:?}, so this CUDA frame has no DMABuf"),
    )
}

pub(crate) fn export_dma_buf(
    context: &Arc<CudaContext>,
    frame: &VideoFrame,
) -> Result<VideoFrame, Error> {
    let FrameData::Native(native) = &frame.data else {
        return Err(Error::unsupported(
            Layer::Backend,
            "only CUDA device frames are exported",
        ));
    };
    let cuda = native.cuda().ok_or_else(|| {
        Error::unsupported(
            Layer::Backend,
            format!("{:?} frames are not CUDA device frames", native.kind),
        )
    })?;
    if cuda.format != PixelFormat::Nv12 {
        return Err(Error::unsupported(
            Layer::Backend,
            format!(
                "{:?} CUDA frames have no DMABuf export, only NV12 does",
                cuda.format
            ),
        ));
    }
    let [luma, chroma] = cuda.planes.as_slice() else {
        return Err(Error::unsupported(
            Layer::Backend,
            "an NV12 CUDA frame needs two planes",
        ));
    };
    let end = chroma.offset + chroma.rows * cuda.pitch;
    let size = end.div_ceil(PAGE) * PAGE;
    let base = cuda.device_ptr;
    if base % PAGE as u64 != 0 {
        return Err(Error::unsupported(
            Layer::Os,
            format!("the CUDA frame at {base:#x} is not page aligned, so it has no DMABuf"),
        ));
    }
    let mut raw: i32 = -1;
    unsafe { cuCtxPushCurrent_v2(context.cu_ctx()) };
    let result = unsafe {
        cuMemGetHandleForAddressRange(
            (&mut raw as *mut i32).cast(),
            base,
            size,
            CUmemRangeHandleType::CU_MEM_RANGE_HANDLE_TYPE_DMA_BUF_FD,
            0,
        )
    };
    let mut popped = std::ptr::null_mut();
    unsafe { cuCtxPopCurrent_v2(&mut popped) };
    if result != CUresult::CUDA_SUCCESS {
        return Err(refused(result, "cuMemGetHandleForAddressRange"));
    }
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let planes = vec![
        DmaBufPlane {
            fd: raw,
            offset: luma.offset as u32,
            stride: cuda.pitch as u32,
        },
        DmaBufPlane {
            fd: raw,
            offset: chroma.offset as u32,
            stride: cuda.pitch as u32,
        },
    ];
    let source = native.clone();
    Ok(VideoFrame {
        width: frame.width,
        height: frame.height,
        pts_us: frame.pts_us,
        duration_us: frame.duration_us,
        color: frame.color,
        hdr: frame.hdr,
        data: FrameData::Native(NativeFrame {
            kind: NativeKind::DmaBuf,
            handle: base as usize,
            drm_fourcc: DRM_FORMAT_NV12,
            drm_modifier: DRM_FORMAT_MOD_LINEAR,
            device: native.device.clone(),
            dma_planes: planes,
            owner: Some(Arc::new(Owner {
                _fd: fd,
                _source: source,
            })),
        }),
    })
}
