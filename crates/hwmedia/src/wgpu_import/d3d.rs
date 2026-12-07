use hwmedia_core::{Error, ErrorKind, Layer, NativeFrame, PixelFormat, VideoFrame};
use wgpu::hal::api::Dx12;
use wgpu::hal::dx12::Device as HalDevice;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_FORMAT_P010};

use super::{plane_view, unsupported, ImportedPlane, Result};

pub(crate) fn identity(device: &wgpu::Device) -> Option<hwmedia_core::DeviceIdentity> {
    let hal = unsafe { device.as_hal::<Dx12>() }?;
    let luid = unsafe { hal.raw_device().GetAdapterLuid() };
    Some(hwmedia_core::DeviceIdentity {
        luid: Some((u64::from(luid.HighPart as u32) << 32) | u64::from(luid.LowPart)),
        ..Default::default()
    })
}

pub(crate) fn import(
    device: &wgpu::Device,
    frame: &VideoFrame,
    native: &NativeFrame,
) -> Result<(PixelFormat, Vec<ImportedPlane>)> {
    if native.handle == 0 {
        return Err(unsupported("the frame has no shared handle"));
    }
    let hal = unsafe { device.as_hal::<Dx12>() }
        .ok_or_else(|| unsupported("the wgpu device is not a Direct3D 12 device"))?;
    let mut opened: Option<ID3D12Resource> = None;
    unsafe {
        hal.raw_device()
            .OpenSharedHandle(HANDLE(native.handle as *mut _), &mut opened)
    }
    .map_err(|e| {
        Error::new(
            Layer::Os,
            ErrorKind::Unsupported,
            format!(
                "Direct3D 12 cannot open this handle on the wgpu device (it must be an NT handle from the same adapter): {e}"
            ),
        )
    })?;
    let resource = opened.ok_or_else(|| unsupported("the shared handle opened to nothing"))?;
    let desc = unsafe { resource.GetDesc() };
    let (pixel, format, texel_luma, texel_chroma) = match desc.Format {
        f if f == DXGI_FORMAT_NV12 => (
            PixelFormat::Nv12,
            wgpu::TextureFormat::NV12,
            (wgpu::TextureFormat::R8Unorm, 1),
            (wgpu::TextureFormat::Rg8Unorm, 2),
        ),
        f if f == DXGI_FORMAT_P010 => (
            PixelFormat::P010,
            wgpu::TextureFormat::P010,
            (wgpu::TextureFormat::R16Unorm, 1),
            (wgpu::TextureFormat::Rg16Unorm, 2),
        ),
        other => {
            return Err(unsupported(format!(
                "shared texture format {} has no import route, only NV12 and P010 do",
                other.0
            )))
        }
    };
    let needed = if pixel == PixelFormat::Nv12 {
        wgpu::Features::TEXTURE_FORMAT_NV12
    } else {
        wgpu::Features::TEXTURE_FORMAT_P010
    };
    if !device.features().contains(needed) {
        return Err(unsupported(format!(
            "the wgpu device was created without {needed:?}"
        )));
    }
    let width = desc.Width as u32;
    let height = desc.Height;
    if width < frame.width || height < frame.height {
        return Err(unsupported(
            "the shared texture is smaller than the frame size",
        ));
    }
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let hal_texture = unsafe {
        HalDevice::texture_from_raw(resource, format, wgpu::TextureDimension::D2, size, 1, 1)
    };
    drop(hal);
    let texture = unsafe {
        device.create_texture_from_hal::<Dx12>(
            hal_texture,
            &wgpu::TextureDescriptor {
                label: Some("hwmedia shared handle"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            },
            wgpu::TextureUses::UNINITIALIZED,
        )
    };
    let planes = [
        (wgpu::TextureAspect::Plane0, texel_luma),
        (wgpu::TextureAspect::Plane1, texel_chroma),
    ]
    .into_iter()
    .map(|(aspect, (plane_format, shrink))| ImportedPlane {
        view: plane_view(&texture, aspect, plane_format),
        texture: texture.clone(),
        aspect,
        format: plane_format,
        width: frame.width.div_ceil(shrink),
        height: frame.height.div_ceil(shrink),
    })
    .collect();
    Ok((pixel, planes))
}
