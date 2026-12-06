use std::any::Any;
use std::fmt;
use std::sync::Arc;

use crate::codec::{ColorSpace, HdrMetadata, SideData};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chunk {
    pub data: Vec<u8>,
    pub pts_us: i64,
    pub duration_us: Option<i64>,
    pub key: bool,
    pub side_data: Vec<SideData>,
}

impl Chunk {
    pub fn new(data: Vec<u8>, pts_us: i64, key: bool) -> Self {
        Self {
            data,
            pts_us,
            duration_us: None,
            key,
            side_data: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PixelFormat {
    Rgba8,
    Nv12,
    I420,
    P010,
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
    pub owner: Option<Arc<dyn Any + Send + Sync>>,
}

impl fmt::Debug for NativeFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeFrame")
            .field("kind", &self.kind)
            .field("handle", &self.handle)
            .field("drm_fourcc", &self.drm_fourcc)
            .field("drm_modifier", &self.drm_modifier)
            .field("dma_planes", &self.dma_planes)
            .finish()
    }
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
