use std::sync::Mutex;

use crate::{Error, ErrorKind, Layer, NativeFrame, PixelFormat, VideoFrame};
use ash::vk;
use wgpu::hal::api::{Dx12, Vulkan};
use wgpu::hal::dx12::Device as Dx12Device;
use wgpu::hal::vulkan::Device as VulkanDevice;
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE, LUID};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11Texture2D, D3D11_CREATE_DEVICE_FLAG,
    D3D11_RESOURCE_MISC_SHARED, D3D11_RESOURCE_MISC_SHARED_NTHANDLE, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Direct3D12::{
    D3D12CreateDevice, ID3D12CommandAllocator, ID3D12CommandList, ID3D12CommandQueue, ID3D12Device,
    ID3D12Fence, ID3D12GraphicsCommandList, ID3D12Resource, D3D12_BOX,
    D3D12_COMMAND_LIST_TYPE_COPY, D3D12_COMMAND_QUEUE_DESC, D3D12_FENCE_FLAG_NONE,
    D3D12_TEXTURE_COPY_LOCATION, D3D12_TEXTURE_COPY_LOCATION_0,
    D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_NV12, DXGI_FORMAT_P010, DXGI_FORMAT_R16G16_UNORM,
    DXGI_FORMAT_R16_UNORM, DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4, IDXGIResource1, DXGI_SHARED_RESOURCE_READ,
    DXGI_SHARED_RESOURCE_WRITE,
};

use super::vk::{acquire, os};
use super::{plane_view, unsupported, ImportedPlane, Result};

struct Shape {
    pixel: PixelFormat,
    format: wgpu::TextureFormat,
    planes: [PlaneShape; 2],
    size: wgpu::Extent3d,
}

#[derive(Clone, Copy)]
struct PlaneShape {
    wgpu: wgpu::TextureFormat,
    dxgi: DXGI_FORMAT,
    shrink: u32,
}

const fn plane(wgpu: wgpu::TextureFormat, dxgi: DXGI_FORMAT, shrink: u32) -> PlaneShape {
    PlaneShape { wgpu, dxgi, shrink }
}

#[derive(Clone)]
struct Splitter {
    d3d11: ID3D11Device,
    d3d12: ID3D12Device,
    queue: ID3D12CommandQueue,
}

unsafe impl Send for Splitter {}

static SPLITTERS: Mutex<Vec<(u64, Splitter)>> = Mutex::new(Vec::new());

struct Shared(HANDLE);

impl Drop for Shared {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

struct PlaneCopy {
    _texture: ID3D11Texture2D,
    handle: Shared,
    resource: ID3D12Resource,
    shape: PlaneShape,
    width: u32,
    height: u32,
}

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
    if let Some(hal) = unsafe { device.as_hal::<Dx12>() } {
        import_dx12(device, &hal, frame, handle)
    } else if let Some(hal) = unsafe { device.as_hal::<Vulkan>() } {
        import_vulkan(device, &hal, frame, handle)
    } else {
        Err(unsupported(
            "the wgpu device is neither a Direct3D 12 nor a Vulkan device",
        ))
    }
}

fn shape(frame: &VideoFrame, dxgi: DXGI_FORMAT, width: u32, height: u32) -> Result<Shape> {
    let (pixel, format, planes) = match dxgi {
        f if f == DXGI_FORMAT_NV12 => (
            PixelFormat::Nv12,
            wgpu::TextureFormat::NV12,
            [
                plane(wgpu::TextureFormat::R8Unorm, DXGI_FORMAT_R8_UNORM, 1),
                plane(wgpu::TextureFormat::Rg8Unorm, DXGI_FORMAT_R8G8_UNORM, 2),
            ],
        ),
        f if f == DXGI_FORMAT_P010 => (
            PixelFormat::P010,
            wgpu::TextureFormat::P010,
            [
                plane(wgpu::TextureFormat::R16Unorm, DXGI_FORMAT_R16_UNORM, 1),
                plane(wgpu::TextureFormat::Rg16Unorm, DXGI_FORMAT_R16G16_UNORM, 2),
            ],
        ),
        other => {
            return Err(unsupported(format!(
                "shared texture format {} has no import route, only NV12 and P010 do",
                other.0
            )))
        }
    };
    if width < frame.width || height < frame.height {
        return Err(unsupported(format!(
            "the shared texture is {width}x{height}, smaller than the {}x{} frame",
            frame.width, frame.height
        )));
    }
    Ok(Shape {
        pixel,
        format,
        planes,
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    })
}

fn require(device: &wgpu::Device, features: wgpu::Features) -> Result<()> {
    if !device.features().contains(features) {
        return Err(unsupported(format!(
            "the wgpu device was created without {features:?}"
        )));
    }
    Ok(())
}

fn descriptor(
    format: wgpu::TextureFormat,
    size: wgpu::Extent3d,
) -> wgpu::TextureDescriptor<'static> {
    wgpu::TextureDescriptor {
        label: Some("hwmedia shared texture"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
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

fn open_shared(
    d3d12: &ID3D12Device,
    frame: &VideoFrame,
    handle: HANDLE,
) -> Result<(ID3D12Resource, Shape)> {
    let mut opened: Option<ID3D12Resource> = None;
    unsafe { d3d12.OpenSharedHandle(handle, &mut opened) }
        .map_err(|e| refused("Direct3D 12", e))?;
    let resource = opened.ok_or_else(|| unsupported("the shared handle opened to nothing"))?;
    let desc = unsafe { resource.GetDesc() };
    if desc.DepthOrArraySize != 1 || desc.MipLevels != 1 {
        return Err(unsupported(format!(
            "a shared texture with {} layers and {} mip levels has no import route",
            desc.DepthOrArraySize, desc.MipLevels
        )));
    }
    let shape = shape(frame, desc.Format, desc.Width as u32, desc.Height)?;
    Ok((resource, shape))
}

fn import_dx12(
    device: &wgpu::Device,
    hal: &Dx12Device,
    frame: &VideoFrame,
    handle: HANDLE,
) -> Result<(PixelFormat, Vec<ImportedPlane>)> {
    let (resource, shape) = open_shared(hal.raw_device(), frame, handle)?;
    require(
        device,
        if shape.pixel == PixelFormat::P010 {
            wgpu::Features::TEXTURE_FORMAT_P010 | wgpu::Features::TEXTURE_FORMAT_16BIT_NORM
        } else {
            wgpu::Features::TEXTURE_FORMAT_NV12
        },
    )?;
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
            &descriptor(shape.format, shape.size),
            wgpu::TextureUses::UNINITIALIZED,
        )
    };
    let planes = [wgpu::TextureAspect::Plane0, wgpu::TextureAspect::Plane1]
        .into_iter()
        .zip(shape.planes)
        .map(|(aspect, plane)| ImportedPlane {
            view: plane_view(&texture, aspect, plane.wgpu),
            texture: texture.clone(),
            aspect,
            format: plane.wgpu,
            width: frame.width.div_ceil(plane.shrink),
            height: frame.height.div_ceil(plane.shrink),
        })
        .collect();
    Ok((shape.pixel, planes))
}

fn new_splitter(luid: u64) -> windows::core::Result<Splitter> {
    let factory: IDXGIFactory4 = unsafe { CreateDXGIFactory1() }?;
    let adapter: IDXGIAdapter = unsafe {
        factory.EnumAdapterByLuid(LUID {
            LowPart: luid as u32,
            HighPart: (luid >> 32) as i32,
        })
    }?;
    let mut d3d11 = None;
    unsafe {
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_FLAG(0),
            None,
            D3D11_SDK_VERSION,
            Some(&mut d3d11),
            None,
            None,
        )
    }?;
    let mut d3d12: Option<ID3D12Device> = None;
    unsafe { D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut d3d12) }?;
    let (Some(d3d11), Some(d3d12)) = (d3d11, d3d12) else {
        return Err(windows::core::Error::empty());
    };
    let queue = unsafe {
        d3d12.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_COPY,
            ..Default::default()
        })
    }?;
    Ok(Splitter {
        d3d11,
        d3d12,
        queue,
    })
}

fn splitter(luid: u64) -> Result<Splitter> {
    let mut splitters = SPLITTERS.lock().unwrap_or_else(|e| e.into_inner());
    splitters.retain(|(_, s)| unsafe { s.d3d12.GetDeviceRemovedReason() }.is_ok());
    if let Some((_, s)) = splitters.iter().find(|(known, _)| *known == luid) {
        return Ok(s.clone());
    }
    let made = new_splitter(luid).map_err(|e| refused("Direct3D on the wgpu adapter", e))?;
    splitters.push((luid, made.clone()));
    Ok(made)
}

fn plane_copy(
    splitter: &Splitter,
    frame: &VideoFrame,
    shape: PlaneShape,
) -> windows::core::Result<PlaneCopy> {
    let width = frame.width.div_ceil(shape.shrink);
    let height = frame.height.div_ceil(shape.shrink);
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: shape.dxgi,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: 0,
        CPUAccessFlags: 0,
        MiscFlags: (D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0 | D3D11_RESOURCE_MISC_SHARED.0) as u32,
    };
    let mut texture = None;
    unsafe {
        splitter
            .d3d11
            .CreateTexture2D(&desc, None, Some(&mut texture))
    }?;
    let texture = texture.ok_or_else(windows::core::Error::empty)?;
    let shared: IDXGIResource1 = texture.cast()?;
    let handle = Shared(unsafe {
        shared.CreateSharedHandle(
            None,
            (DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE).0,
            PCWSTR::null(),
        )
    }?);
    let mut opened: Option<ID3D12Resource> = None;
    unsafe { splitter.d3d12.OpenSharedHandle(handle.0, &mut opened) }?;
    Ok(PlaneCopy {
        _texture: texture,
        handle,
        resource: opened.ok_or_else(windows::core::Error::empty)?,
        shape,
        width,
        height,
    })
}

fn location(resource: &ID3D12Resource, subresource: u32) -> D3D12_TEXTURE_COPY_LOCATION {
    D3D12_TEXTURE_COPY_LOCATION {
        pResource: unsafe { std::mem::transmute_copy(resource) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            SubresourceIndex: subresource,
        },
    }
}

fn copy_planes(
    splitter: &Splitter,
    source: &ID3D12Resource,
    planes: &[PlaneCopy],
) -> windows::core::Result<()> {
    let d3d12 = &splitter.d3d12;
    let allocator: ID3D12CommandAllocator =
        unsafe { d3d12.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY) }?;
    let list: ID3D12GraphicsCommandList =
        unsafe { d3d12.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &allocator, None) }?;
    for (index, plane) in (0..).zip(planes) {
        let region = D3D12_BOX {
            left: 0,
            top: 0,
            front: 0,
            right: plane.width,
            bottom: plane.height,
            back: 1,
        };
        unsafe {
            list.CopyTextureRegion(
                &location(&plane.resource, 0),
                0,
                0,
                0,
                &location(source, index),
                Some(&region),
            )
        };
    }
    unsafe { list.Close() }?;
    let fence: ID3D12Fence = unsafe { d3d12.CreateFence(0, D3D12_FENCE_FLAG_NONE) }?;
    let lists = [Some(list.cast::<ID3D12CommandList>()?)];
    unsafe {
        splitter.queue.ExecuteCommandLists(&lists);
        splitter.queue.Signal(&fence, 1)?;
        fence.SetEventOnCompletion(1, HANDLE::default())
    }
}

fn import_vulkan(
    device: &wgpu::Device,
    hal: &VulkanDevice,
    frame: &VideoFrame,
    handle: HANDLE,
) -> Result<(PixelFormat, Vec<ImportedPlane>)> {
    require(device, wgpu::Features::VULKAN_EXTERNAL_MEMORY_WIN32)?;
    let luid = super::vk::identity(device)
        .and_then(|identity| identity.luid)
        .ok_or_else(|| {
            unsupported("Vulkan reports no adapter LUID, so the handle cannot be matched to it")
        })?;
    let splitter = splitter(luid)?;
    let (source, shape) = open_shared(&splitter.d3d12, frame, handle)?;
    if shape.pixel == PixelFormat::P010 {
        require(device, wgpu::Features::TEXTURE_FORMAT_16BIT_NORM)?;
    }
    let copies = shape
        .planes
        .into_iter()
        .map(|plane| plane_copy(&splitter, frame, plane))
        .collect::<windows::core::Result<Vec<_>>>()
        .map_err(|e| refused("Direct3D plane copy", e))?;
    copy_planes(&splitter, &source, &copies).map_err(|e| refused("Direct3D plane copy", e))?;
    let planes = copies
        .iter()
        .map(|copy| import_plane(device, hal, copy))
        .collect::<Result<Vec<_>>>()?;
    Ok((shape.pixel, planes))
}

fn import_plane(
    device: &wgpu::Device,
    hal: &VulkanDevice,
    copy: &PlaneCopy,
) -> Result<ImportedPlane> {
    let format = copy.shape.wgpu;
    let size = wgpu::Extent3d {
        width: copy.width,
        height: copy.height,
        depth_or_array_layers: 1,
    };
    let wgpu_desc = descriptor(format, size);
    let hal_desc = wgpu::hal::TextureDescriptor {
        label: wgpu_desc.label,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUses::RESOURCE | wgpu::TextureUses::COPY_SRC,
        memory_flags: wgpu::hal::MemoryFlags::empty(),
        view_formats: Vec::new(),
    };
    let hal_texture = unsafe { hal.texture_from_d3d11_shared_handle(copy.handle.0, &hal_desc) }
        .map_err(|e| {
            os(
                vk::Result::ERROR_INVALID_EXTERNAL_HANDLE,
                &format!("import of the shared plane: {e}"),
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
    Ok(ImportedPlane {
        view: plane_view(&texture, wgpu::TextureAspect::All, format),
        texture,
        aspect: wgpu::TextureAspect::All,
        format,
        width: copy.width,
        height: copy.height,
    })
}
