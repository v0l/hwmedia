use crate::{NativeFrame, PixelFormat, VideoFrame};
use wgpu::web_sys;
use wgpu::web_sys::wasm_bindgen::JsCast;

use super::{plane_view, unsupported, ImportedPlane, Result};

fn copy_source(
    video: &web_sys::VideoFrame,
    width: u32,
    height: u32,
) -> Result<wgpu::ExternalImageSource> {
    if !crate::web::is_firefox() {
        return Ok(wgpu::ExternalImageSource::VideoFrame(
            <web_sys::VideoFrame as Clone>::clone(video),
        ));
    }
    let failed = |_| unsupported("the browser could not draw the VideoFrame to a canvas");
    let canvas = web_sys::OffscreenCanvas::new(width, height).map_err(failed)?;
    let context = canvas
        .get_context("2d")
        .map_err(failed)?
        .ok_or_else(|| unsupported("the browser has no 2d OffscreenCanvas"))?
        .unchecked_into::<web_sys::OffscreenCanvasRenderingContext2d>();
    context
        .draw_image_with_video_frame(video, 0.0, 0.0)
        .map_err(failed)?;
    Ok(wgpu::ExternalImageSource::OffscreenCanvas(canvas))
}

pub(crate) fn import(
    device: &wgpu::Device,
    queue: Option<&wgpu::Queue>,
    frame: &VideoFrame,
    native: &NativeFrame,
) -> Result<(PixelFormat, Vec<ImportedPlane>)> {
    let queue = queue.ok_or_else(|| {
        unsupported("a browser VideoFrame is copied with the queue, use import_to_wgpu_with_queue")
    })?;
    let video = crate::web::browser_video_frame(native)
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
    let source = copy_source(&video, width, height).inspect_err(|_| video.close())?;
    queue.copy_external_image_to_texture(
        &wgpu::CopyExternalImageSourceInfo {
            source,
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
