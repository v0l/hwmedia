use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};

use crate::{Error, ErrorKind, Layer, NativeFrame, PixelFormat, VideoFrame};
use ash::vk;
use wgpu::hal::api::Vulkan;
use wgpu::hal::vulkan::{Device as HalDevice, TextureMemory};

use super::{plane_view, unsupported, ImportedPlane, Result};

const DRM_FORMAT_NV12: u32 = u32::from_le_bytes(*b"NV12");
const DRM_FORMAT_P010: u32 = u32::from_le_bytes(*b"P010");

#[derive(Debug)]
pub(crate) struct PlaneFormat {
    pub(crate) vk: vk::Format,
    pub(crate) wgpu: wgpu::TextureFormat,
    pub(crate) shrink: u32,
}

#[derive(Debug)]
pub(crate) struct Planes {
    pub(crate) pixel: PixelFormat,
    pub(crate) luma: PlaneFormat,
    pub(crate) chroma: PlaneFormat,
    pub(crate) feature: wgpu::Features,
}

pub(crate) const NV12: Planes = Planes {
    pixel: PixelFormat::Nv12,
    luma: PlaneFormat {
        vk: vk::Format::R8_UNORM,
        wgpu: wgpu::TextureFormat::R8Unorm,
        shrink: 1,
    },
    chroma: PlaneFormat {
        vk: vk::Format::R8G8_UNORM,
        wgpu: wgpu::TextureFormat::Rg8Unorm,
        shrink: 2,
    },
    feature: wgpu::Features::empty(),
};

pub(crate) const P010: Planes = Planes {
    pixel: PixelFormat::P010,
    luma: PlaneFormat {
        vk: vk::Format::R16_UNORM,
        wgpu: wgpu::TextureFormat::R16Unorm,
        shrink: 1,
    },
    chroma: PlaneFormat {
        vk: vk::Format::R16G16_UNORM,
        wgpu: wgpu::TextureFormat::Rg16Unorm,
        shrink: 2,
    },
    feature: wgpu::Features::TEXTURE_FORMAT_16BIT_NORM,
};

#[cfg(all(target_pointer_width = "64", feature = "nvidia"))]
pub(crate) fn planes_of(pixel: PixelFormat) -> Option<&'static Planes> {
    [&NV12, &P010]
        .into_iter()
        .find(|route| route.pixel == pixel)
}

fn route(fourcc: u32) -> Result<&'static Planes> {
    match fourcc {
        DRM_FORMAT_NV12 => Ok(&NV12),
        DRM_FORMAT_P010 => Ok(&P010),
        other => Err(unsupported(format!(
            "DMABuf format {other:#x} has no Vulkan import route, only NV12 and P010 do"
        ))),
    }
}

pub(crate) fn identity(device: &wgpu::Device) -> Option<crate::DeviceIdentity> {
    let hal = unsafe { device.as_hal::<Vulkan>() }?;
    let instance = hal.shared_instance().raw_instance();
    let physical = hal.raw_physical_device();
    let mut id = vk::PhysicalDeviceIDProperties::default();
    let mut pci = vk::PhysicalDevicePCIBusInfoPropertiesEXT::default();
    let mut props = vk::PhysicalDeviceProperties2::default()
        .push_next(&mut id)
        .push_next(&mut pci);
    unsafe { instance.get_physical_device_properties2(physical, &mut props) };
    let has_pci = unsafe { instance.enumerate_device_extension_properties(physical) }
        .unwrap_or_default()
        .iter()
        .any(|e| {
            e.extension_name_as_c_str()
                .is_ok_and(|n| n == ash::ext::pci_bus_info::NAME)
        });
    Some(crate::DeviceIdentity {
        uuid: Some(id.device_uuid),
        pci_bus_id: has_pci.then(|| {
            format!(
                "{:04x}:{:02x}:{:02x}.{}",
                pci.pci_domain, pci.pci_bus, pci.pci_device, pci.pci_function
            )
        }),
        luid: None,
        registry_id: None,
    })
}

fn os(code: vk::Result, what: &str) -> Error {
    Error::new(
        Layer::Os,
        ErrorKind::Platform(i64::from(code.as_raw())),
        format!("{what}: {code}"),
    )
}

fn duplicate(fd: i32) -> Result<OwnedFd> {
    let raw = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
    if raw < 0 {
        return Err(Error::platform(
            i64::from(raw),
            "the DMABuf descriptor cannot be duplicated",
        ));
    }
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

fn acquire_from_foreign(hal: &HalDevice, image: vk::Image) -> Result<()> {
    let raw = hal.raw_device();
    let family = hal.queue_family_index();
    let pool_info = vk::CommandPoolCreateInfo::default()
        .queue_family_index(family)
        .flags(vk::CommandPoolCreateFlags::TRANSIENT);
    let pool = unsafe { raw.create_command_pool(&pool_info, None) }
        .map_err(|e| os(e, "vkCreateCommandPool"))?;
    let result = record_acquire(hal, pool, image);
    unsafe { raw.destroy_command_pool(pool, None) };
    result
}

fn record_acquire(hal: &HalDevice, pool: vk::CommandPool, image: vk::Image) -> Result<()> {
    let raw = hal.raw_device();
    let allocate = vk::CommandBufferAllocateInfo::default()
        .command_pool(pool)
        .level(vk::CommandBufferLevel::PRIMARY)
        .command_buffer_count(1);
    let buffer = unsafe { raw.allocate_command_buffers(&allocate) }
        .map_err(|e| os(e, "vkAllocateCommandBuffers"))?[0];
    let barrier = vk::ImageMemoryBarrier::default()
        .src_access_mask(vk::AccessFlags::empty())
        .dst_access_mask(vk::AccessFlags::SHADER_READ | vk::AccessFlags::TRANSFER_READ)
        .old_layout(vk::ImageLayout::GENERAL)
        .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
        .src_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
        .dst_queue_family_index(hal.queue_family_index())
        .image(image)
        .subresource_range(vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: 1,
        });
    unsafe {
        raw.begin_command_buffer(
            buffer,
            &vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
        )
        .map_err(|e| os(e, "vkBeginCommandBuffer"))?;
        raw.cmd_pipeline_barrier(
            buffer,
            vk::PipelineStageFlags::TOP_OF_PIPE,
            vk::PipelineStageFlags::ALL_COMMANDS,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[barrier],
        );
        raw.end_command_buffer(buffer)
            .map_err(|e| os(e, "vkEndCommandBuffer"))?;
    }
    let fence = unsafe { raw.create_fence(&vk::FenceCreateInfo::default(), None) }
        .map_err(|e| os(e, "vkCreateFence"))?;
    let buffers = [buffer];
    let submit = vk::SubmitInfo::default().command_buffers(&buffers);
    let waited = unsafe {
        raw.queue_submit(hal.raw_queue(), &[submit], fence)
            .and_then(|_| raw.wait_for_fences(&[fence], true, u64::MAX))
    };
    unsafe { raw.destroy_fence(fence, None) };
    waited.map_err(|e| os(e, "acquire from foreign queue"))
}

fn modifier_supported(hal: &HalDevice, format: vk::Format, modifier: u64) -> bool {
    let instance = hal.shared_instance().raw_instance();
    let physical = hal.raw_physical_device();
    let mut count = vk::DrmFormatModifierPropertiesListEXT::default();
    let mut props = vk::FormatProperties2::default().push_next(&mut count);
    unsafe { instance.get_physical_device_format_properties2(physical, format, &mut props) };
    let total = count.drm_format_modifier_count as usize;
    let mut listed = vec![vk::DrmFormatModifierPropertiesEXT::default(); total];
    let mut list = vk::DrmFormatModifierPropertiesListEXT::default()
        .drm_format_modifier_properties(&mut listed);
    let mut props = vk::FormatProperties2::default().push_next(&mut list);
    unsafe { instance.get_physical_device_format_properties2(physical, format, &mut props) };
    listed.iter().any(|m| {
        m.drm_format_modifier == modifier
            && m.drm_format_modifier_plane_count == 1
            && m.drm_format_modifier_tiling_features
                .contains(vk::FormatFeatureFlags::SAMPLED_IMAGE)
    })
}

struct PlaneSpec {
    fd: i32,
    offset: u32,
    stride: u32,
    modifier: u64,
    vk_format: vk::Format,
    format: wgpu::TextureFormat,
    width: u32,
    height: u32,
}

pub(crate) fn import(
    device: &wgpu::Device,
    frame: &VideoFrame,
    native: &NativeFrame,
) -> Result<(PixelFormat, Vec<ImportedPlane>)> {
    let route = route(native.drm_fourcc)?;
    let needed = wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF
        | wgpu::Features::VULKAN_EXTERNAL_MEMORY_FD
        | route.feature;
    if !device.features().contains(needed) {
        return Err(unsupported(format!(
            "the wgpu device was created without {needed:?}"
        )));
    }
    if native.dma_planes.len() != 2 {
        return Err(unsupported(format!(
            "a {:?} DMABuf needs exactly two planes, this one has {}",
            route.pixel,
            native.dma_planes.len()
        )));
    }
    let hal = unsafe { device.as_hal::<Vulkan>() }
        .ok_or_else(|| unsupported("the wgpu device is not a Vulkan device"))?;
    let specs = [&route.luma, &route.chroma];
    let mut planes = Vec::new();
    for (index, plane_format) in specs.into_iter().enumerate() {
        let PlaneFormat {
            vk: vk_format,
            wgpu: format,
            shrink,
        } = *plane_format;
        if !modifier_supported(&hal, vk_format, native.drm_modifier) {
            return Err(unsupported(format!(
                "Vulkan on this device cannot sample DRM modifier {:#x} for {vk_format:?}, so this DMABuf is not imported",
                native.drm_modifier
            )));
        }
        let source = &native.dma_planes[index];
        let spec = PlaneSpec {
            fd: source.fd,
            offset: source.offset,
            stride: source.stride,
            modifier: native.drm_modifier,
            vk_format,
            format,
            width: frame.width.div_ceil(shrink),
            height: frame.height.div_ceil(shrink),
        };
        let texture = import_plane(device, &hal, &spec, native)?;
        planes.push(ImportedPlane {
            view: plane_view(&texture, wgpu::TextureAspect::All, format),
            texture,
            aspect: wgpu::TextureAspect::All,
            format,
            width: spec.width,
            height: spec.height,
        });
    }
    Ok((route.pixel, planes))
}

pub(crate) fn allocate_at_first_accepted_size<T>(
    required: u64,
    fd_size: u64,
    mut allocate: impl FnMut(u64) -> std::result::Result<T, vk::Result>,
) -> std::result::Result<T, vk::Result> {
    let padded = required.max(fd_size);
    match allocate(padded) {
        Ok(memory) => Ok(memory),
        Err(_) if fd_size != padded => allocate(fd_size),
        Err(e) => Err(e),
    }
}

pub(crate) fn import_buffer(
    device: &wgpu::Device,
    plane: &crate::DmaBufPlane,
    owner: Option<std::sync::Arc<dyn std::any::Any + Send + Sync>>,
) -> Result<wgpu::Buffer> {
    let hal = unsafe { device.as_hal::<Vulkan>() }
        .ok_or_else(|| unsupported("the wgpu device is not a Vulkan device"))?;
    let enabled = hal.enabled_device_extensions();
    let missing: Vec<String> = [
        ash::ext::external_memory_dma_buf::NAME,
        ash::khr::external_memory_fd::NAME,
    ]
    .into_iter()
    .filter(|name| !enabled.contains(name))
    .map(|name| name.to_string_lossy().into_owned())
    .collect();
    if !missing.is_empty() {
        return Err(unsupported(format!(
            "the Vulkan device has no {} enabled, so a DMABuf cannot back a buffer",
            missing.join(" or ")
        )));
    }
    let size = unsafe { libc::lseek(plane.fd, 0, libc::SEEK_END) };
    if size <= 0 {
        return Err(Error::platform(
            i64::from(size as i32),
            "the DMABuf does not report its size through lseek",
        ));
    }
    let size = size as u64;
    let raw = hal.raw_device().clone();
    let instance = hal.shared_instance().raw_instance();
    let physical = hal.raw_physical_device();
    let memory_fd = ash::khr::external_memory_fd::Device::new(instance, &raw);
    let mut external = vk::ExternalMemoryBufferCreateInfo::default()
        .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
    let info = vk::BufferCreateInfo::default()
        .size(size)
        .usage(vk::BufferUsageFlags::STORAGE_BUFFER)
        .sharing_mode(vk::SharingMode::EXCLUSIVE)
        .push_next(&mut external);
    let buffer = unsafe { raw.create_buffer(&info, None) }.map_err(|e| os(e, "vkCreateBuffer"))?;
    let destroy_buffer = || unsafe { raw.destroy_buffer(buffer, None) };
    let requirements = unsafe { raw.get_buffer_memory_requirements(buffer) };
    let fd = duplicate(plane.fd).inspect_err(|_| destroy_buffer())?;
    let mut fd_properties = vk::MemoryFdPropertiesKHR::default();
    unsafe {
        memory_fd.get_memory_fd_properties(
            vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
            fd.as_raw_fd(),
            &mut fd_properties,
        )
    }
    .map_err(|e| {
        destroy_buffer();
        os(e, "vkGetMemoryFdPropertiesKHR")
    })?;
    let types = requirements.memory_type_bits & fd_properties.memory_type_bits;
    let properties = unsafe { instance.get_physical_device_memory_properties(physical) };
    let Some(type_index) = (0..properties.memory_type_count).find(|i| types & (1 << i) != 0) else {
        destroy_buffer();
        return Err(unsupported(format!(
            "no Vulkan memory type accepts this DMABuf as a storage buffer (buffer types {:#x}, descriptor types {:#x})",
            requirements.memory_type_bits, fd_properties.memory_type_bits
        )));
    };
    let raw_fd = fd.into_raw_fd();
    let memory = allocate_at_first_accepted_size(requirements.size, size, |allocation_size| {
        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().buffer(buffer);
        let mut import_fd = vk::ImportMemoryFdInfoKHR::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT)
            .fd(raw_fd);
        let allocate = vk::MemoryAllocateInfo::default()
            .allocation_size(allocation_size)
            .memory_type_index(type_index)
            .push_next(&mut import_fd)
            .push_next(&mut dedicated);
        unsafe { raw.allocate_memory(&allocate, None) }
    });
    let memory = memory.map_err(|e| {
        unsafe { libc::close(raw_fd) };
        destroy_buffer();
        os(e, "vkAllocateMemory import")
    })?;
    unsafe { raw.bind_buffer_memory(buffer, memory, 0) }.map_err(|e| {
        unsafe { raw.free_memory(memory, None) };
        destroy_buffer();
        os(e, "vkBindBufferMemory")
    })?;
    let cleanup_device = raw.clone();
    let cleanup: wgpu::hal::DropCallback = Box::new(move || {
        unsafe {
            cleanup_device.destroy_buffer(buffer, None);
            cleanup_device.free_memory(memory, None);
        }
        drop(owner);
    });
    let hal_buffer =
        unsafe { wgpu::hal::vulkan::Buffer::from_raw_externally_owned(buffer, cleanup) };
    Ok(unsafe {
        device.create_buffer_from_hal::<Vulkan>(
            hal_buffer,
            &wgpu::BufferDescriptor {
                label: Some("hwmedia dmabuf buffer"),
                size,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            },
        )
    })
}

fn import_plane(
    device: &wgpu::Device,
    hal: &HalDevice,
    spec: &PlaneSpec,
    native: &NativeFrame,
) -> Result<wgpu::Texture> {
    let raw = hal.raw_device().clone();
    let instance = hal.shared_instance().raw_instance();
    let physical = hal.raw_physical_device();
    let memory_fd = ash::khr::external_memory_fd::Device::new(instance, &raw);

    let layout = [vk::SubresourceLayout {
        offset: u64::from(spec.offset),
        row_pitch: u64::from(spec.stride),
        size: 0,
        array_pitch: 0,
        depth_pitch: 0,
    }];
    let mut modifier = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
        .drm_format_modifier(spec.modifier)
        .plane_layouts(&layout);
    let mut external = vk::ExternalMemoryImageCreateInfo::default()
        .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
    let info = vk::ImageCreateInfo::default()
        .image_type(vk::ImageType::TYPE_2D)
        .format(spec.vk_format)
        .extent(vk::Extent3D {
            width: spec.width,
            height: spec.height,
            depth: 1,
        })
        .mip_levels(1)
        .array_layers(1)
        .samples(vk::SampleCountFlags::TYPE_1)
        .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
        .usage(vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_SRC)
        .sharing_mode(vk::SharingMode::EXCLUSIVE)
        .initial_layout(vk::ImageLayout::UNDEFINED)
        .push_next(&mut external)
        .push_next(&mut modifier);
    let image = unsafe { raw.create_image(&info, None) }.map_err(|e| {
        Error::unsupported(
            Layer::Os,
            format!(
                "Vulkan refused a {:?} image with DRM modifier {:#x}: {e}",
                spec.vk_format, spec.modifier
            ),
        )
    })?;
    let destroy_image = || unsafe { raw.destroy_image(image, None) };
    let requirements = unsafe { raw.get_image_memory_requirements(image) };
    let fd = duplicate(spec.fd).inspect_err(|_| destroy_image())?;
    let mut fd_properties = vk::MemoryFdPropertiesKHR::default();
    unsafe {
        memory_fd.get_memory_fd_properties(
            vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
            fd.as_raw_fd(),
            &mut fd_properties,
        )
    }
    .map_err(|e| {
        destroy_image();
        os(e, "vkGetMemoryFdPropertiesKHR")
    })?;
    let types = requirements.memory_type_bits & fd_properties.memory_type_bits;
    if fd_properties.memory_type_bits == 0 {
        destroy_image();
        return Err(unsupported(format!(
            "Vulkan lists no memory type for this DMABuf descriptor (vkGetMemoryFdPropertiesKHR memoryTypeBits is 0), so the {:?} plane cannot be imported",
            spec.vk_format
        )));
    }
    let properties = unsafe { instance.get_physical_device_memory_properties(physical) };
    let local = vk::MemoryPropertyFlags::DEVICE_LOCAL;
    let candidates = || (0..properties.memory_type_count).filter(|i| types & (1 << i) != 0);
    let Some(type_index) = candidates()
        .find(|i| {
            properties.memory_types[*i as usize]
                .property_flags
                .contains(local)
        })
        .or_else(|| candidates().next())
    else {
        destroy_image();
        return Err(unsupported(
            "no Vulkan memory type accepts this DMABuf for the image",
        ));
    };
    let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
    let raw_fd = fd.into_raw_fd();
    let mut import_fd = vk::ImportMemoryFdInfoKHR::default()
        .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT)
        .fd(raw_fd);
    let allocate = vk::MemoryAllocateInfo::default()
        .allocation_size(requirements.size)
        .memory_type_index(type_index)
        .push_next(&mut import_fd)
        .push_next(&mut dedicated);
    let memory = unsafe { raw.allocate_memory(&allocate, None) }.map_err(|e| {
        unsafe { libc::close(raw_fd) };
        destroy_image();
        os(e, "vkAllocateMemory import")
    })?;
    unsafe { raw.bind_image_memory(image, memory, 0) }.map_err(|e| {
        unsafe { raw.free_memory(memory, None) };
        destroy_image();
        os(e, "vkBindImageMemory")
    })?;

    let size = wgpu::Extent3d {
        width: spec.width,
        height: spec.height,
        depth_or_array_layers: 1,
    };
    let hal_desc = wgpu::hal::TextureDescriptor {
        label: Some("hwmedia dmabuf plane"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: spec.format,
        usage: wgpu::TextureUses::RESOURCE | wgpu::TextureUses::COPY_SRC,
        memory_flags: wgpu::hal::MemoryFlags::empty(),
        view_formats: Vec::new(),
    };
    let owner = native.owner.clone();
    let cleanup_device = raw.clone();
    let cleanup: wgpu::hal::DropCallback = Box::new(move || {
        unsafe {
            cleanup_device.destroy_image(image, None);
            cleanup_device.free_memory(memory, None);
        }
        drop(owner);
    });
    let hal_texture =
        unsafe { hal.texture_from_raw(image, &hal_desc, Some(cleanup), TextureMemory::External) };
    acquire_from_foreign(hal, image)?;
    Ok(unsafe {
        device.create_texture_from_hal::<Vulkan>(
            hal_texture,
            &wgpu::TextureDescriptor {
                label: Some("hwmedia dmabuf plane"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: spec.format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            },
            wgpu::TextureUses::RESOURCE,
        )
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DmabufProbe {
    pub ok: bool,
    pub refusal: Option<String>,
    pub detail: String,
}

pub fn dmabuf_probe(device: &wgpu::Device, fd: i32) -> DmabufProbe {
    let hal = match unsafe { device.as_hal::<Vulkan>() } {
        Some(hal) => hal,
        None => {
            return DmabufProbe {
                ok: false,
                refusal: Some("the wgpu device is not a Vulkan device".into()),
                detail: String::new(),
            }
        }
    };
    let raw = hal.raw_device().clone();
    let instance = hal.shared_instance().raw_instance();
    let physical = hal.raw_physical_device();
    let mut detail = String::new();
    let refuse = |what: String, detail: String| DmabufProbe {
        ok: false,
        refusal: Some(what),
        detail,
    };
    let enabled = hal.enabled_device_extensions();
    let missing: Vec<String> = [
        ash::ext::external_memory_dma_buf::NAME,
        ash::khr::external_memory_fd::NAME,
    ]
    .into_iter()
    .filter(|name| !enabled.contains(name))
    .map(|name| name.to_string_lossy().into_owned())
    .collect();
    if !missing.is_empty() {
        return refuse(
            format!(
                "the Vulkan device has no {} enabled, so a DMABuf cannot back a buffer",
                missing.join(" or ")
            ),
            detail,
        );
    }
    let size = unsafe { libc::lseek(fd, 0, libc::SEEK_END) };
    if size <= 0 {
        return refuse(
            "the DMABuf does not report its size through lseek".into(),
            detail,
        );
    }
    let size = size as u64;
    let mut external = vk::ExternalMemoryBufferCreateInfo::default()
        .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
    let info = vk::BufferCreateInfo::default()
        .size(size)
        .usage(vk::BufferUsageFlags::STORAGE_BUFFER)
        .sharing_mode(vk::SharingMode::EXCLUSIVE)
        .push_next(&mut external);
    let buffer = match unsafe { raw.create_buffer(&info, None) } {
        Ok(buffer) => buffer,
        Err(e) => return refuse(format!("vkCreateBuffer: {e}"), detail),
    };
    let requirements = unsafe { raw.get_buffer_memory_requirements(buffer) };
    let fd = match duplicate(fd) {
        Ok(fd) => fd,
        Err(e) => {
            unsafe { raw.destroy_buffer(buffer, None) };
            return refuse(e.message, detail);
        }
    };
    let memory_fd = ash::khr::external_memory_fd::Device::new(instance, &raw);
    let mut fd_properties = vk::MemoryFdPropertiesKHR::default();
    if let Err(e) = unsafe {
        memory_fd.get_memory_fd_properties(
            vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
            fd.as_raw_fd(),
            &mut fd_properties,
        )
    } {
        unsafe { raw.destroy_buffer(buffer, None) };
        return refuse(format!("vkGetMemoryFdPropertiesKHR: {e}"), detail);
    }
    let types = requirements.memory_type_bits & fd_properties.memory_type_bits;
    let properties = unsafe { instance.get_physical_device_memory_properties(physical) };
    detail.push_str(&format!(
        "lseek size {size}, buffer requirements size {} alignment {} memory types {:#x}, vkGetMemoryFdPropertiesKHR DMA_BUF memory types {:#x}, intersection {types:#x}; ",
        requirements.size, requirements.alignment, requirements.memory_type_bits, fd_properties.memory_type_bits
    ));
    let Some(type_index) = (0..properties.memory_type_count).find(|i| types & (1 << i) != 0) else {
        unsafe { raw.destroy_buffer(buffer, None) };
        return refuse(
            format!(
                "no Vulkan memory type accepts this DMABuf as a storage buffer (buffer types {:#x}, descriptor types {:#x})",
                requirements.memory_type_bits, fd_properties.memory_type_bits
            ),
            detail,
        );
    };
    let raw_fd = fd.into_raw_fd();
    let attempts: [(u64, bool); 4] = [
        (requirements.size.max(size), true),
        (size, true),
        (requirements.size.max(size), false),
        (size, false),
    ];
    let mut memory = None;
    for (allocation_size, with_dedicated) in attempts {
        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().buffer(buffer);
        let mut import_fd = vk::ImportMemoryFdInfoKHR::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT)
            .fd(raw_fd);
        let mut allocate = vk::MemoryAllocateInfo::default()
            .allocation_size(allocation_size)
            .memory_type_index(type_index)
            .push_next(&mut import_fd);
        if with_dedicated {
            allocate = allocate.push_next(&mut dedicated);
        }
        match unsafe { raw.allocate_memory(&allocate, None) } {
            Ok(m) => {
                detail.push_str(&format!(
                    "vkAllocateMemory DMA_BUF_EXT memory type {type_index} size {allocation_size} dedicated {with_dedicated}: SUCCESS; "
                ));
                memory = Some(m);
                break;
            }
            Err(e) => detail.push_str(&format!(
                "vkAllocateMemory DMA_BUF_EXT memory type {type_index} size {allocation_size} dedicated {with_dedicated}: {e}; "
            )),
        }
    }
    let Some(memory) = memory else {
        unsafe { libc::close(raw_fd) };
        unsafe { raw.destroy_buffer(buffer, None) };
        return refuse(
            "vkAllocateMemory import: ERROR_INVALID_EXTERNAL_HANDLE".into(),
            detail,
        );
    };
    if let Err(e) = unsafe { raw.bind_buffer_memory(buffer, memory, 0) } {
        unsafe { raw.free_memory(memory, None) };
        unsafe { raw.destroy_buffer(buffer, None) };
        return refuse(format!("vkBindBufferMemory: {e}"), detail);
    }
    unsafe { raw.free_memory(memory, None) };
    unsafe { raw.destroy_buffer(buffer, None) };
    let flags = properties
        .memory_types
        .get(type_index as usize)
        .map(|t| t.property_flags)
        .unwrap_or_default();
    detail.push_str(&format!(
        "device {flags:?} storage buffer {size} bytes, memory type {type_index}, fd memory types {:#x}, allocation {}",
        fd_properties.memory_type_bits,
        requirements.size.max(size),
    ));
    DmabufProbe {
        ok: true,
        refusal: None,
        detail,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_import_retries_at_the_fd_size_when_the_padded_requirement_is_refused() {
        let mut asked = Vec::new();
        let got = allocate_at_first_accepted_size(16640, 16384, |size| {
            asked.push(size);
            if size == 16384 {
                Ok(size)
            } else {
                Err(vk::Result::ERROR_INVALID_EXTERNAL_HANDLE)
            }
        });
        assert_eq!(got, Ok(16384));
        assert_eq!(asked, vec![16640, 16384]);
    }

    #[test]
    fn a_refusal_at_the_fd_size_is_the_error_and_is_not_retried() {
        let mut asked = Vec::new();
        let got: std::result::Result<u64, vk::Result> =
            allocate_at_first_accepted_size(16384, 16384, |size| {
                asked.push(size);
                Err(vk::Result::ERROR_INVALID_EXTERNAL_HANDLE)
            });
        assert_eq!(got, Err(vk::Result::ERROR_INVALID_EXTERNAL_HANDLE));
        assert_eq!(asked, vec![16384]);
    }

    #[test]
    fn a_driver_that_takes_the_padded_size_is_asked_once() {
        let mut asked = Vec::new();
        let got = allocate_at_first_accepted_size(16640, 16384, |size| {
            asked.push(size);
            Ok::<u64, vk::Result>(size)
        });
        assert_eq!(got, Ok(16640));
        assert_eq!(asked, vec![16640]);
    }

    #[test]
    fn each_fourcc_routes_to_its_plane_formats_and_feature() {
        let nv12 = route(u32::from_le_bytes(*b"NV12")).unwrap();
        assert_eq!(nv12.pixel, PixelFormat::Nv12);
        assert_eq!(nv12.luma.vk, vk::Format::R8_UNORM);
        assert_eq!(nv12.luma.wgpu, wgpu::TextureFormat::R8Unorm);
        assert_eq!(nv12.chroma.vk, vk::Format::R8G8_UNORM);
        assert_eq!(nv12.chroma.wgpu, wgpu::TextureFormat::Rg8Unorm);
        assert!(nv12.feature.is_empty());
        let p010 = route(u32::from_le_bytes(*b"P010")).unwrap();
        assert_eq!(p010.pixel, PixelFormat::P010);
        assert_eq!(p010.luma.vk, vk::Format::R16_UNORM);
        assert_eq!(p010.luma.wgpu, wgpu::TextureFormat::R16Unorm);
        assert_eq!(p010.chroma.vk, vk::Format::R16G16_UNORM);
        assert_eq!(p010.chroma.wgpu, wgpu::TextureFormat::Rg16Unorm);
        assert_eq!(p010.feature, wgpu::Features::TEXTURE_FORMAT_16BIT_NORM);
        for plane in [&p010.luma, &p010.chroma] {
            assert_eq!(plane.wgpu.block_copy_size(None), Some(2 * plane.shrink));
            assert!(plane
                .wgpu
                .sample_type(None, Some(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM))
                .is_some());
        }
    }

    #[test]
    fn other_fourccs_have_no_route_and_name_the_two_that_do() {
        let e = match route(u32::from_le_bytes(*b"AR24")) {
            Ok(_) => panic!("AR24 must not have a route"),
            Err(e) => e,
        };
        assert_eq!(e.kind, ErrorKind::Unsupported);
        assert!(e.message.contains("NV12 and P010"), "{}", e.message);
    }
}
