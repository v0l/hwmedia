use hwmedia_core::{NativeFrame, PixelFormat, VideoFrame};
use wgpu::web_sys;

use super::{plane_view, unsupported, ImportedPlane, Result};

pub(crate) fn import(
    device: &wgpu::Device,
    queue: Option<&wgpu::Queue>,
    frame: &VideoFrame,
    native: &NativeFrame,
) -> Result<(PixelFormat, Vec<ImportedPlane>)> {
    let queue = queue.ok_or_else(|| {
        unsupported("a browser VideoFrame is copied with the queue, use import_to_wgpu_with_queue")
    })?;
    let video = hwmedia_web::browser_video_frame(native)
        .ok_or_else(|| unsupported("the frame holds no browser VideoFrame"))?;
    let width = video.display_width();
    let height = video.display_height();
    if width == 0 || height == 0 || width != frame.width || height != frame.height {
        video.close();
        return Err(unsupported(
            "the browser VideoFrame size differs from the frame size",
        ));
    }
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("hwmedia browser frame"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    queue.copy_external_image_to_texture(
        &wgpu::CopyExternalImageSourceInfo {
            source: wgpu::ExternalImageSource::VideoFrame(<web_sys::VideoFrame as Clone>::clone(
                &video,
            )),
            origin: wgpu::Origin2d::ZERO,
            flip_y: false,
        },
        wgpu::CopyExternalImageDestInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
            color_space: wgpu::PredefinedColorSpace::Srgb,
            premultiplied_alpha: false,
        },
        size,
    );
    video.close();
    Ok((
        PixelFormat::Rgba8,
        vec![ImportedPlane {
            view: plane_view(
                &texture,
                wgpu::TextureAspect::All,
                wgpu::TextureFormat::Rgba8Unorm,
            ),
            texture,
            aspect: wgpu::TextureAspect::All,
            format: wgpu::TextureFormat::Rgba8Unorm,
            width,
            height,
        }],
    ))
}
