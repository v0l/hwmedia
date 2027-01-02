use std::any::Any;
use std::fmt;
use std::sync::Arc;

use crate::codec::{ColorSpace, HdrMetadata, SideData};
use crate::device::DeviceIdentity;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chunk {
    pub data: Vec<u8>,
    pub pts_us: i64,
    pub duration_us: Option<i64>,
    pub key: bool,
    pub side_data: Vec<SideData>,
    pub temporal_layer: Option<u8>,
}

impl Chunk {
    pub fn new(data: Vec<u8>, pts_us: i64, key: bool) -> Self {
        Self {
            data,
            pts_us,
            duration_us: None,
            key,
            side_data: Vec::new(),
            temporal_layer: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PixelFormat {
    Rgba8,
    Nv12,
    I420,
    P010,
    I444,
    I444P16,
    P210,
    Nv16,
    P012,
    P216,
    I444P12,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plane {
    pub data: Vec<u8>,
    pub stride: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NativeKind {
    IoSurface,
    CvPixelBuffer,
    AHardwareBuffer,
    D3d11SharedHandle,
    DmaBuf,
    BrowserVideoFrame,
    CudaDevice,
    VulkanVideo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CudaPlane {
    pub offset: usize,
    pub width_bytes: usize,
    pub rows: usize,
}

pub struct CudaDeviceFrame {
    pub device_ptr: u64,
    pub pitch: usize,
    pub format: PixelFormat,
    pub planes: Vec<CudaPlane>,
    guard: Box<dyn Any + Send + Sync>,
}

impl CudaDeviceFrame {
    pub fn new(
        device_ptr: u64,
        pitch: usize,
        format: PixelFormat,
        planes: Vec<CudaPlane>,
        guard: Box<dyn Any + Send + Sync>,
    ) -> Self {
        Self {
            device_ptr,
            pitch,
            format,
            planes,
            guard,
        }
    }

    pub fn plane_ptr(&self, index: usize) -> Option<u64> {
        self.planes
            .get(index)
            .map(|p| self.device_ptr + p.offset as u64)
    }

    pub fn guard(&self) -> &(dyn Any + Send + Sync) {
        &*self.guard
    }
}

impl fmt::Debug for CudaDeviceFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CudaDeviceFrame")
            .field("device_ptr", &self.device_ptr)
            .field("pitch", &self.pitch)
            .field("format", &self.format)
            .field("planes", &self.planes)
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DmaBufPlane {
    pub fd: i32,
    pub offset: u32,
    pub stride: u32,
}

#[derive(Clone)]
pub struct NativeFrame {
    pub kind: NativeKind,
    pub handle: usize,
    pub drm_fourcc: u32,
    pub drm_modifier: u64,
    pub dma_planes: Vec<DmaBufPlane>,
    pub device: Option<DeviceIdentity>,
    pub owner: Option<Arc<dyn Any + Send + Sync>>,
}

impl NativeFrame {
    pub fn cuda_device(device: CudaDeviceFrame) -> Self {
        Self {
            kind: NativeKind::CudaDevice,
            handle: device.device_ptr as usize,
            drm_fourcc: 0,
            drm_modifier: 0,
            dma_planes: Vec::new(),
            device: None,
            owner: Some(Arc::new(device)),
        }
    }

    pub fn on_device(mut self, device: DeviceIdentity) -> Self {
        self.device = Some(device);
        self
    }

    pub fn cuda(&self) -> Option<&CudaDeviceFrame> {
        if self.kind != NativeKind::CudaDevice {
            return None;
        }
        self.owner.as_ref()?.downcast_ref::<CudaDeviceFrame>()
    }
}

impl fmt::Debug for NativeFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeFrame")
            .field("kind", &self.kind)
            .field("handle", &self.handle)
            .field("drm_fourcc", &self.drm_fourcc)
            .field("drm_modifier", &self.drm_modifier)
            .field("dma_planes", &self.dma_planes)
            .field("device", &self.device)
            .finish()
    }
}

#[cfg(all(target_os = "linux", any(feature = "vaapi", feature = "v4l2")))]
pub(crate) struct SemiPlanar<'a> {
    pub luma: &'a [u8],
    pub luma_stride: usize,
    pub chroma: &'a [u8],
    pub chroma_stride: usize,
}

#[cfg(all(target_os = "linux", any(feature = "vaapi", feature = "v4l2")))]
pub(crate) fn semi_planar(planes: &[Plane], height: usize) -> crate::Result<SemiPlanar<'_>> {
    let chroma_height = height.div_ceil(2);
    let small = || crate::Error::invalid_config("a frame plane is too small");
    let split = match planes {
        [one] => {
            let at = one.stride * height;
            let (luma, chroma) = one.data.split_at_checked(at).ok_or_else(small)?;
            SemiPlanar {
                luma,
                luma_stride: one.stride,
                chroma,
                chroma_stride: one.stride,
            }
        }
        [y, uv] => SemiPlanar {
            luma: &y.data,
            luma_stride: y.stride,
            chroma: &uv.data,
            chroma_stride: uv.stride,
        },
        _ => {
            return Err(crate::Error::invalid_config(
                "the frame needs one or two planes",
            ));
        }
    };
    if split.luma.len() < split.luma_stride * height
        || split.chroma.len() < split.chroma_stride * chroma_height
    {
        return Err(small());
    }
    Ok(split)
}

#[derive(Clone, Debug)]
pub enum FrameData {
    Cpu {
        format: PixelFormat,
        planes: Vec<Plane>,
    },
    Native(NativeFrame),
}

#[derive(Clone, Debug)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub pts_us: i64,
    pub duration_us: Option<i64>,
    pub color: ColorSpace,
    pub hdr: Option<HdrMetadata>,
    pub data: FrameData,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleFormat {
    F32Interleaved,
    F32Planar,
    I16Interleaved,
    I16Planar,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Samples {
    F32(Vec<f32>),
    I16(Vec<i16>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioData {
    pub sample_rate: u32,
    pub channels: u16,
    pub format: SampleFormat,
    pub pts_us: i64,
    pub samples: Samples,
}

impl AudioData {
    pub fn frames(&self) -> usize {
        let total = match &self.samples {
            Samples::F32(v) => v.len(),
            Samples::I16(v) => v.len(),
        };
        total / usize::from(self.channels.max(1))
    }
}

#[derive(Clone, Debug)]
pub struct ImageData {
    pub width: u32,
    pub height: u32,
    pub color: ColorSpace,
    pub data: FrameData,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutputFormat {
    Video {
        width: u32,
        height: u32,
        color: ColorSpace,
    },
    Audio {
        sample_rate: u32,
        channels: u16,
    },
}
