#[cfg(windows)]
mod d3d;
#[cfg(target_os = "linux")]
pub mod dma_heap;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod metal;
mod readback;
pub mod sand;
#[cfg(any(target_os = "linux", windows))]
mod vk;
#[cfg(target_os = "linux")]
mod vulkan;
#[cfg(target_os = "linux")]
pub use vulkan::{dmabuf_probe, DmabufProbe};
#[cfg(all(target_os = "linux", target_pointer_width = "64", feature = "nvidia"))]
pub(crate) use vulkan::{planes_of, Planes};
#[cfg(target_arch = "wasm32")]
mod web;

#[cfg_attr(target_os = "android", allow(unused_imports))]
use crate::{
    DeviceIdentity, Error, FrameData, Layer, NativeFrame, NativeKind, PixelFormat, VideoFrame,
};

#[cfg(not(target_arch = "wasm32"))]
pub use readback::{read_frame, read_plane};
pub use readback::{read_frame_async, read_plane_async};

pub type Result<T> = crate::Result<T>;

#[derive(Debug)]
pub struct ImportedPlane {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub aspect: wgpu::TextureAspect,
    pub format: wgpu::TextureFormat,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug)]
pub struct ImportedFrame {
    pub format: PixelFormat,
    pub width: u32,
    pub height: u32,
    pub planes: Vec<ImportedPlane>,
}

pub(crate) fn unsupported(message: impl Into<String>) -> Error {
    Error::unsupported(Layer::Backend, message)
}

pub fn ensure_same_device(frame: &DeviceIdentity, wgpu_device: &DeviceIdentity) -> Result<()> {
    if frame.conflicts_with(wgpu_device) {
        return Err(unsupported(format!(
            "the frame lives on {frame} but the wgpu device is {wgpu_device}, so it is not imported without a copy"
        )));
    }
    Ok(())
}

pub fn device_identity(device: &wgpu::Device) -> Option<DeviceIdentity> {
    #[cfg(target_os = "linux")]
    {
        vk::identity(device)
    }
    #[cfg(windows)]
    {
        d3d::identity(device)
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        metal::identity(device)
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos", target_os = "ios")))]
    {
        let _ = device;
        None
    }
}

#[cfg_attr(target_os = "android", allow(dead_code))]
pub(crate) fn plane_view(
    texture: &wgpu::Texture,
    aspect: wgpu::TextureAspect,
    format: wgpu::TextureFormat,
) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some("hwmedia plane"),
        format: Some(format),
        aspect,
        ..Default::default()
    })
}

pub fn import_to_wgpu(device: &wgpu::Device, frame: &VideoFrame) -> Result<ImportedFrame> {
    import(device, None, frame)
}

pub fn import_to_wgpu_with_queue(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    frame: &VideoFrame,
) -> Result<ImportedFrame> {
    import(device, Some(queue), frame)
}

fn import(
    device: &wgpu::Device,
    queue: Option<&wgpu::Queue>,
    frame: &VideoFrame,
) -> Result<ImportedFrame> {
    let FrameData::Native(native) = &frame.data else {
        return Err(unsupported(
            "only native frames are imported, upload CPU frames with a texture write",
        ));
    };
    if let Some(frame_device) = &native.device {
        if let Some(target) = device_identity(device) {
            ensure_same_device(frame_device, &target)?;
        }
    }
    let (format, planes) = route(device, queue, frame, native)?;
    Ok(ImportedFrame {
        format,
        width: frame.width,
        height: frame.height,
        planes,
    })
}

fn route(
    device: &wgpu::Device,
    queue: Option<&wgpu::Queue>,
    frame: &VideoFrame,
    native: &NativeFrame,
) -> Result<(PixelFormat, Vec<ImportedPlane>)> {
    let _ = (device, queue, frame);
    match native.kind {
        #[cfg(target_os = "linux")]
        NativeKind::DmaBuf => vulkan::import(device, frame, native),
        #[cfg(target_os = "linux")]
        NativeKind::VulkanVideo => crate::vkvideo::import(device, frame, native),
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        NativeKind::IoSurface | NativeKind::CvPixelBuffer => metal::import(device, frame, native),
        #[cfg(windows)]
        NativeKind::D3d11SharedHandle => d3d::import(device, frame, native),
        #[cfg(target_arch = "wasm32")]
        NativeKind::BrowserVideoFrame => web::import(device, queue, frame, native),
        kind => Err(unsupported(format!(
            "{kind:?} frames cannot be imported on this platform"
        ))),
    }
}
