use std::sync::Mutex;

use crate::{Error, ErrorKind, Layer, NativeFrame, PixelFormat, VideoFrame};
use ash::vk;
use wgpu::hal::api::{Dx12, Vulkan};
use wgpu::hal::dx12::Device as Dx12Device;
use wgpu::hal::vulkan::Device as VulkanDevice;
use windows::core::Interface;
use windows::Win32::Foundation::{HANDLE, HMODULE, LUID};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11Device1, ID3D11Texture2D, D3D11_CREATE_DEVICE_FLAG,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
};
use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_NV12, DXGI_FORMAT_P010};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4};

use super::vk::{acquire, os};
use super::{plane_view, unsupported, ImportedPlane, Result};

struct Shape {
    pixel: PixelFormat,
    format: wgpu::TextureFormat,
    luma: wgpu::TextureFormat,
    chroma: wgpu::TextureFormat,
    size: wgpu::Extent3d,
}

struct Opener(ID3D11Device);

unsafe impl Send for Opener {}

static OPENERS: Mutex<Vec<(u64, Opener)>> = Mutex::new(Vec::new());

pub(crate) fn identity(device: &wgpu::Device) -> Option<crate::DeviceIdentity> {
    let Some(hal) = (unsafe { device.as_hal::<Dx12>() }) else {
        return super::vk::identity(device);
    };
    let luid = unsafe { hal.raw_device().GetAdapterLuid() };
    Some(crate::DeviceIdentity {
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
    let handle = HANDLE(native.handle as *mut _);
    let (texture, shape) = if let Some(hal) = unsafe { device.as_hal::<Dx12>() } {
        import_dx12(device, &hal, frame, handle)?
    } else if let Some(hal) = unsafe { device.as_hal::<Vulkan>() } {
        import_vulkan(device, &hal, frame, handle)?
    } else {
        return Err(unsupported(
            "the wgpu device is neither a Direct3D 12 nor a Vulkan device",
        ));
    };
    let planes = [
        (wgpu::TextureAspect::Plane0, shape.luma, 1),
        (wgpu::TextureAspect::Plane1, shape.chroma, 2),
    ]
    .into_iter()
    .map(|(aspect, format, shrink)| ImportedPlane {
        view: plane_view(&texture, aspect, format),
        texture: texture.clone(),
        aspect,
        format,
        width: frame.width.div_ceil(shrink),
        height: frame.height.div_ceil(shrink),
    })
    .collect();
    Ok((shape.pixel, planes))
}

fn shape(
    device: &wgpu::Device,
    frame: &VideoFrame,
    dxgi: DXGI_FORMAT,
    width: u32,
    height: u32,
) -> Result<Shape> {
    let (pixel, format, luma, chroma, feature) = match dxgi {
        f if f == DXGI_FORMAT_NV12 => (
            PixelFormat::Nv12,
            wgpu::TextureFormat::NV12,
            wgpu::TextureFormat::R8Unorm,
            wgpu::TextureFormat::Rg8Unorm,
            wgpu::Features::TEXTURE_FORMAT_NV12,
        ),
        f if f == DXGI_FORMAT_P010 => (
            PixelFormat::P010,
            wgpu::TextureFormat::P010,
            wgpu::TextureFormat::R16Unorm,
            wgpu::TextureFormat::Rg16Unorm,
            wgpu::Features::TEXTURE_FORMAT_P010,
        ),
        other => {
            return Err(unsupported(format!(
                "shared texture format {} has no import route, only NV12 and P010 do",
                other.0
            )))
        }
    };
    let feature = if pixel == PixelFormat::P010 {
        feature | wgpu::Features::TEXTURE_FORMAT_16BIT_NORM
    } else {
        feature
    };
    if !device.features().contains(feature) {
        return Err(unsupported(format!(
            "the wgpu device was created without {feature:?}"
        )));
    }
    if width < frame.width || height < frame.height {
        return Err(unsupported(format!(
            "the shared texture is {width}x{height}, smaller than the {}x{} frame",
            frame.width, frame.height
        )));
    }
    Ok(Shape {
        pixel,
        format,
        luma,
        chroma,
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    })
}

fn descriptor(shape: &Shape) -> wgpu::TextureDescriptor<'static> {
    wgpu::TextureDescriptor {
        label: Some("hwmedia shared texture"),
        size: shape.size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: shape.format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    }
}

fn refused(what: &str, error: windows::core::Error) -> Error {
    Error::new(
        Layer::Os,
        ErrorKind::Unsupported,
        format!(
            "{what} cannot open this handle on the wgpu device (it must be an NT handle from the same adapter): {error}"
        ),
    )
}

fn import_dx12(
    device: &wgpu::Device,
    hal: &Dx12Device,
    frame: &VideoFrame,
    handle: HANDLE,
) -> Result<(wgpu::Texture, Shape)> {
    let mut opened: Option<ID3D12Resource> = None;
    unsafe { hal.raw_device().OpenSharedHandle(handle, &mut opened) }
        .map_err(|e| refused("Direct3D 12", e))?;
    let resource = opened.ok_or_else(|| unsupported("the shared handle opened to nothing"))?;
    let desc = unsafe { resource.GetDesc() };
    let shape = shape(device, frame, desc.Format, desc.Width as u32, desc.Height)?;
    let hal_texture = unsafe {
        Dx12Device::texture_from_raw(
            resource,
            shape.format,
            wgpu::TextureDimension::D2,
            shape.size,
            1,
            1,
        )
    };
    let texture = unsafe {
        device.create_texture_from_hal::<Dx12>(
            hal_texture,
            &descriptor(&shape),
            wgpu::TextureUses::UNINITIALIZED,
        )
    };
    Ok((texture, shape))
}

fn opener(luid: u64) -> Result<ID3D11Device> {
    let mut openers = OPENERS.lock().unwrap_or_else(|e| e.into_inner());
    openers.retain(|(_, o)| unsafe { o.0.GetDeviceRemovedReason() }.is_ok());
    if let Some((_, o)) = openers.iter().find(|(known, _)| *known == luid) {
        return Ok(o.0.clone());
    }
    let factory: IDXGIFactory4 = unsafe { CreateDXGIFactory1() }.map_err(|e| refused("DXGI", e))?;
    let adapter: IDXGIAdapter = unsafe {
        factory.EnumAdapterByLuid(LUID {
            LowPart: luid as u32,
            HighPart: (luid >> 32) as i32,
        })
    }
    .map_err(|e| refused("DXGI", e))?;
    let mut device = None;
    unsafe {
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_FLAG(0),
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
    }
    .map_err(|e| refused("Direct3D 11", e))?;
    let device = device.ok_or_else(|| unsupported("no Direct3D 11 device on the wgpu adapter"))?;
    openers.push((luid, Opener(device.clone())));
    Ok(device)
}

fn describe(luid: u64, handle: HANDLE) -> Result<D3D11_TEXTURE2D_DESC> {
    let device: ID3D11Device1 = opener(luid)?
        .cast()
        .map_err(|e| refused("Direct3D 11.1", e))?;
    let texture: ID3D11Texture2D =
        unsafe { device.OpenSharedResource1(handle) }.map_err(|e| refused("Direct3D 11", e))?;
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { texture.GetDesc(&mut desc) };
    Ok(desc)
}

fn importable(hal: &VulkanDevice, format: vk::Format) -> bool {
    let instance = hal.shared_instance().raw_instance();
    let mut handle = vk::PhysicalDeviceExternalImageFormatInfo::default()
        .handle_type(vk::ExternalMemoryHandleTypeFlags::D3D11_TEXTURE);
    let info = vk::PhysicalDeviceImageFormatInfo2::default()
        .format(format)
        .ty(vk::ImageType::TYPE_2D)
        .tiling(vk::ImageTiling::OPTIMAL)
        .usage(vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_SRC)
        .flags(vk::ImageCreateFlags::MUTABLE_FORMAT | vk::ImageCreateFlags::EXTENDED_USAGE)
        .push_next(&mut handle);
    let mut external = vk::ExternalImageFormatProperties::default();
    let mut properties = vk::ImageFormatProperties2::default().push_next(&mut external);
    let answered = unsafe {
        instance.get_physical_device_image_format_properties2(
            hal.raw_physical_device(),
            &info,
            &mut properties,
        )
    };
    answered.is_ok()
        && external
            .external_memory_properties
            .external_memory_features
            .contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE)
}

fn import_vulkan(
    device: &wgpu::Device,
    hal: &VulkanDevice,
    frame: &VideoFrame,
    handle: HANDLE,
) -> Result<(wgpu::Texture, Shape)> {
    let memory = wgpu::Features::VULKAN_EXTERNAL_MEMORY_WIN32;
    if !device.features().contains(memory) {
        return Err(unsupported(format!(
            "the wgpu device was created without {memory:?}"
        )));
    }
    let luid = super::vk::identity(device)
        .and_then(|identity| identity.luid)
        .ok_or_else(|| {
            unsupported("Vulkan reports no adapter LUID, so the handle cannot be matched to it")
        })?;
    let desc = describe(luid, handle)?;
    if desc.ArraySize != 1 || desc.MipLevels != 1 {
        return Err(unsupported(format!(
            "a shared texture with {} layers and {} mip levels has no import route",
            desc.ArraySize, desc.MipLevels
        )));
    }
    let shape = shape(device, frame, desc.Format, desc.Width, desc.Height)?;
    let format = if shape.pixel == PixelFormat::P010 {
        vk::Format::G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16
    } else {
        vk::Format::G8_B8R8_2PLANE_420_UNORM
    };
    if !importable(hal, format) {
        return Err(unsupported(format!(
            "Vulkan on this device cannot import a Direct3D 11 texture as {format:?}"
        )));
    }
    let wgpu_desc = descriptor(&shape);
    let hal_desc = wgpu::hal::TextureDescriptor {
        label: wgpu_desc.label,
        size: shape.size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: shape.format,
        usage: wgpu::TextureUses::RESOURCE | wgpu::TextureUses::COPY_SRC,
        memory_flags: wgpu::hal::MemoryFlags::empty(),
        view_formats: Vec::new(),
    };
    let hal_texture =
        unsafe { hal.texture_from_d3d11_shared_handle(handle, &hal_desc) }.map_err(|e| {
            os(
                vk::Result::ERROR_INVALID_EXTERNAL_HANDLE,
                &format!("import of the shared texture: {e}"),
            )
        })?;
    let image = unsafe { hal_texture.raw_handle() };
    let texture = unsafe {
        device.create_texture_from_hal::<Vulkan>(
            hal_texture,
            &wgpu_desc,
            wgpu::TextureUses::RESOURCE,
        )
    };
    acquire(hal, image, vk::QUEUE_FAMILY_EXTERNAL)?;
    Ok((texture, shape))
}
