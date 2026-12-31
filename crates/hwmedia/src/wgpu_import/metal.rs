use std::ptr::NonNull;

use crate::{Error, ErrorKind, Layer, NativeFrame, NativeKind, PixelFormat, VideoFrame};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_io_surface::IOSurfaceRef;
use objc2_metal::{
    MTLDevice, MTLPixelFormat, MTLTexture, MTLTextureDescriptor, MTLTextureType, MTLTextureUsage,
};
use wgpu::hal::api::Metal;
use wgpu::hal::metal::Device as HalDevice;

use super::{plane_view, unsupported, ImportedPlane, Result};

pub(crate) fn identity(device: &wgpu::Device) -> Option<crate::DeviceIdentity> {
    let hal = unsafe { device.as_hal::<Metal>() }?;
    let id = hal.raw_device().registryID();
    Some(crate::DeviceIdentity {
        registry_id: Some(id),
        ..Default::default()
    })
}

const NV12_VIDEO: u32 = 0x3432_3076;
const NV12_FULL: u32 = 0x3432_3066;
const P010_VIDEO: u32 = 0x7834_3230;
const P210_VIDEO: u32 = 0x7834_3232;

struct PlaneLayout {
    metal: MTLPixelFormat,
    wgpu: wgpu::TextureFormat,
}

fn layouts(code: u32) -> Option<(PixelFormat, [PlaneLayout; 2])> {
    match code {
        NV12_VIDEO | NV12_FULL => Some((
            PixelFormat::Nv12,
            [
                PlaneLayout {
                    metal: MTLPixelFormat::R8Unorm,
                    wgpu: wgpu::TextureFormat::R8Unorm,
                },
                PlaneLayout {
                    metal: MTLPixelFormat::RG8Unorm,
                    wgpu: wgpu::TextureFormat::Rg8Unorm,
                },
            ],
        )),
        P010_VIDEO | P210_VIDEO => Some((
            if code == P210_VIDEO {
                PixelFormat::P210
            } else {
                PixelFormat::P010
            },
            [
                PlaneLayout {
                    metal: MTLPixelFormat::R16Unorm,
                    wgpu: wgpu::TextureFormat::R16Unorm,
                },
                PlaneLayout {
                    metal: MTLPixelFormat::RG16Unorm,
                    wgpu: wgpu::TextureFormat::Rg16Unorm,
                },
            ],
        )),
        _ => None,
    }
}

fn surface_of(native: &NativeFrame) -> Result<NonNull<IOSurfaceRef>> {
    let handle = match native.kind {
        NativeKind::IoSurface => Some(native.handle),
        NativeKind::CvPixelBuffer => crate::apple::io_surface_handle(native),
        _ => None,
    };
    handle
        .and_then(|h| NonNull::new(h as *mut IOSurfaceRef))
        .ok_or_else(|| unsupported("the frame has no IOSurface behind it"))
}

pub(crate) fn import(
    device: &wgpu::Device,
    _frame: &VideoFrame,
    native: &NativeFrame,
) -> Result<(PixelFormat, Vec<ImportedPlane>)> {
    let surface = surface_of(native)?;
    let surface = unsafe { surface.as_ref() };
    let (format, layout) = layouts(surface.pixel_format()).ok_or_else(|| {
        unsupported(format!(
            "IOSurface pixel format {:#x} has no Metal plane import, only NV12, P010 and P210 do",
            surface.pixel_format()
        ))
    })?;
    if surface.plane_count() != 2 {
        return Err(unsupported("the IOSurface is not a two plane YUV surface"));
    }
    let needed = match format {
        PixelFormat::P010 | PixelFormat::P210 => wgpu::Features::TEXTURE_FORMAT_16BIT_NORM,
        _ => wgpu::Features::empty(),
    };
    if !device.features().contains(needed) {
        return Err(unsupported(format!(
            "the wgpu device was created without {needed:?}"
        )));
    }
    let hal = unsafe { device.as_hal::<Metal>() }
        .ok_or_else(|| unsupported("the wgpu device is not a Metal device"))?;
    let raw = hal.raw_device().clone();
    let mut planes = Vec::new();
    for (index, plane) in layout.into_iter().enumerate() {
        let width = surface.width_of_plane(index) as u32;
        let height = surface.height_of_plane(index) as u32;
        let descriptor = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                plane.metal,
                width as usize,
                height as usize,
                false,
            )
        };
        descriptor.setUsage(MTLTextureUsage::ShaderRead);
        let texture: Retained<ProtocolObject<dyn MTLTexture>> = raw
            .newTextureWithDescriptor_iosurface_plane(&descriptor, surface, index)
            .ok_or_else(|| {
                Error::new(
                    Layer::Os,
                    ErrorKind::Platform(0),
                    "Metal refused to wrap the IOSurface plane",
                )
            })?;
        let owner = native.owner.clone();
        let hal_texture = unsafe {
            HalDevice::texture_from_raw(
                texture,
                plane.wgpu,
                MTLTextureType::Type2D,
                1,
                1,
                wgpu::hal::CopyExtent {
                    width,
                    height,
                    depth: 1,
                },
                Some(Box::new(move || drop(owner))),
            )
        };
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let wgpu_texture = unsafe {
            device.create_texture_from_hal::<Metal>(
                hal_texture,
                &wgpu::TextureDescriptor {
                    label: Some("hwmedia iosurface plane"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: plane.wgpu,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                },
                wgpu::TextureUses::RESOURCE,
            )
        };
        planes.push(ImportedPlane {
            view: plane_view(&wgpu_texture, wgpu::TextureAspect::All, plane.wgpu),
            texture: wgpu_texture,
            aspect: wgpu::TextureAspect::All,
            format: plane.wgpu,
            width,
            height,
        });
    }
    Ok((format, planes))
}
