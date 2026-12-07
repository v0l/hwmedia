#[cfg(windows)]
mod d3d;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod metal;
mod readback;
#[cfg(target_os = "linux")]
mod vulkan;
#[cfg(target_arch = "wasm32")]
mod web;

#[cfg_attr(target_os = "android", allow(unused_imports))]
use hwmedia_core::{Error, FrameData, Layer, NativeFrame, NativeKind, PixelFormat, VideoFrame};

#[cfg(not(target_arch = "wasm32"))]
pub use readback::{read_frame, read_plane};
pub use readback::{read_frame_async, read_plane_async};

pub type Result<T> = hwmedia_core::Result<T>;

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
