use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::Arc;

use ash::vk;
use hwmedia::{DmaBufPlane, NativeFrame, NativeKind};

const DRM_FORMAT_NV12: u32 = u32::from_le_bytes(*b"NV12");
const DRM_FORMAT_P010: u32 = u32::from_le_bytes(*b"P010");

pub struct Planes<'a> {
    fourcc: u32,
    luma_format: vk::Format,
    chroma_format: vk::Format,
    luma: &'a [u8],
    chroma: &'a [u8],
}

pub struct Exporter {
    _entry: ash::Entry,
    instance: ash::Instance,
    device: ash::Device,
    queue: vk::Queue,
    family: u32,
    memory_fd: ash::khr::external_memory_fd::Device,
    properties: vk::PhysicalDeviceMemoryProperties,
    physical: vk::PhysicalDevice,
}

struct Exported {
    exporter: Arc<Exporter>,
    images: Vec<(vk::Image, vk::DeviceMemory)>,
    _fds: Vec<OwnedFd>,
}

impl Drop for Exported {
    fn drop(&mut self) {
        unsafe {
            for (image, memory) in &self.images {
                self.exporter.device.destroy_image(*image, None);
                self.exporter.device.free_memory(*memory, None);
            }
        }
    }
}

impl Drop for Exporter {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

impl Exporter {
    pub fn new(bus: &str) -> Arc<Exporter> {
        let entry = unsafe { ash::Entry::load() }.expect("vulkan loader");
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
        let instance = unsafe {
            entry.create_instance(
                &vk::InstanceCreateInfo::default().application_info(&app),
                None,
            )
        }
        .expect("instance");
        let physical = unsafe { instance.enumerate_physical_devices() }
            .expect("devices")
            .into_iter()
            .find(|p| pci_bus(&instance, *p) == bus)
            .expect("exporter GPU");
        let family = unsafe { instance.get_physical_device_queue_family_properties(physical) }
            .iter()
            .position(|f| f.queue_flags.contains(vk::QueueFlags::TRANSFER))
            .expect("queue family") as u32;
        let extensions = [
            ash::khr::external_memory_fd::NAME.as_ptr(),
            ash::ext::external_memory_dma_buf::NAME.as_ptr(),
            ash::ext::image_drm_format_modifier::NAME.as_ptr(),
            ash::khr::image_format_list::NAME.as_ptr(),
        ];
        let priorities = [1.0];
        let queues = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(family)
            .queue_priorities(&priorities)];
        let device = unsafe {
            instance.create_device(
                physical,
                &vk::DeviceCreateInfo::default()
                    .queue_create_infos(&queues)
                    .enabled_extension_names(&extensions),
                None,
            )
        }
        .expect("device");
        let queue = unsafe { device.get_device_queue(family, 0) };
        let memory_fd = ash::khr::external_memory_fd::Device::new(&instance, &device);
        let properties = unsafe { instance.get_physical_device_memory_properties(physical) };
        Arc::new(Exporter {
            _entry: entry,
            instance,
            device,
            queue,
            family,
            memory_fd,
            properties,
            physical,
        })
    }

    pub fn common_p010_modifiers(&self) -> Vec<u64> {
        let chroma = self.sample_modifiers(vk::Format::R16G16_UNORM);
        self.sample_modifiers(vk::Format::R16_UNORM)
            .into_iter()
            .filter(|m| chroma.contains(m))
            .collect()
    }

    fn sample_modifiers(&self, format: vk::Format) -> Vec<u64> {
        let mut count = vk::DrmFormatModifierPropertiesListEXT::default();
        let mut props = vk::FormatProperties2::default().push_next(&mut count);
        unsafe {
            self.instance
                .get_physical_device_format_properties2(self.physical, format, &mut props)
        };
        let mut listed = vec![
            vk::DrmFormatModifierPropertiesEXT::default();
            count.drm_format_modifier_count as usize
        ];
        let mut list = vk::DrmFormatModifierPropertiesListEXT::default()
            .drm_format_modifier_properties(&mut listed);
        let mut props = vk::FormatProperties2::default().push_next(&mut list);
        unsafe {
            self.instance
                .get_physical_device_format_properties2(self.physical, format, &mut props)
        };
        listed
            .iter()
            .filter(|m| {
                m.drm_format_modifier_plane_count == 1
                    && m.drm_format_modifier_tiling_features.contains(
                        vk::FormatFeatureFlags::SAMPLED_IMAGE
                            | vk::FormatFeatureFlags::TRANSFER_DST,
                    )
            })
            .map(|m| m.drm_format_modifier)
            .collect()
    }

    pub fn common_modifiers(&self) -> Vec<u64> {
        let chroma = self.sample_modifiers(vk::Format::R8G8_UNORM);
        self.sample_modifiers(vk::Format::R8_UNORM)
            .into_iter()
            .filter(|m| chroma.contains(m))
            .collect()
    }

    pub fn export(
        self: &Arc<Self>,
        layout: Planes<'_>,
        width: u32,
        height: u32,
        modifier: u64,
    ) -> NativeFrame {
        let planes = [
            (layout.luma_format, width, height, layout.luma),
            (layout.chroma_format, width / 2, height / 2, layout.chroma),
        ];
        let mut images = Vec::new();
        let mut fds = Vec::new();
        let mut dma_planes = Vec::new();
        for (format, w, h, bytes) in planes {
            let (image, memory, stride) = self.upload_plane(format, w, h, bytes, modifier);
            let info = vk::MemoryGetFdInfoKHR::default()
                .memory(memory)
                .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
            let raw = unsafe { self.memory_fd.get_memory_fd(&info) }.expect("export fd");
            let fd = unsafe { OwnedFd::from_raw_fd(raw) };
            dma_planes.push(DmaBufPlane {
                fd: raw,
                offset: 0,
                stride,
            });
            fds.push(fd);
            images.push((image, memory));
        }
        NativeFrame {
            kind: NativeKind::DmaBuf,
            handle: 0,
            drm_fourcc: layout.fourcc,
            drm_modifier: modifier,
            device: None,
            dma_planes,
            owner: Some(Arc::new(Exported {
                exporter: self.clone(),
                images,
                _fds: fds,
            })),
        }
    }

    pub fn export_nv12(
        self: &Arc<Self>,
        width: u32,
        height: u32,
        nv12: &[u8],
        modifier: u64,
    ) -> NativeFrame {
        let luma = (width * height) as usize;
        let chroma = luma / 2;
        assert_eq!(nv12.len(), luma + chroma);
        self.export(
            Planes {
                fourcc: DRM_FORMAT_NV12,
                luma_format: vk::Format::R8_UNORM,
                chroma_format: vk::Format::R8G8_UNORM,
                luma: &nv12[..luma],
                chroma: &nv12[luma..],
            },
            width,
            height,
            modifier,
        )
    }

    pub fn export_p010(
        self: &Arc<Self>,
        width: u32,
        height: u32,
        p010: &[u8],
        modifier: u64,
    ) -> NativeFrame {
        let luma = (width * height * 2) as usize;
        let chroma = (width / 2 * height / 2 * 4) as usize;
        assert_eq!(p010.len(), luma + chroma);
        self.export(
            Planes {
                fourcc: DRM_FORMAT_P010,
                luma_format: vk::Format::R16_UNORM,
                chroma_format: vk::Format::R16G16_UNORM,
                luma: &p010[..luma],
                chroma: &p010[luma..],
            },
            width,
            height,
            modifier,
        )
    }

    fn memory_type(&self, bits: u32, wanted: vk::MemoryPropertyFlags) -> u32 {
        (0..self.properties.memory_type_count)
            .find(|i| {
                bits & (1 << i) != 0
                    && self.properties.memory_types[*i as usize]
                        .property_flags
                        .contains(wanted)
            })
            .expect("memory type")
    }

    fn upload_plane(
        &self,
        format: vk::Format,
        width: u32,
        height: u32,
        bytes: &[u8],
        modifier: u64,
    ) -> (vk::Image, vk::DeviceMemory, u32) {
        let device = &self.device;
        let modifiers = [modifier];
        let mut list =
            vk::ImageDrmFormatModifierListCreateInfoEXT::default().drm_format_modifiers(&modifiers);
        let mut external = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
            .usage(vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .push_next(&mut external)
            .push_next(&mut list);
        let image = unsafe { device.create_image(&info, None) }.expect("export image");
        let requirements = unsafe { device.get_image_memory_requirements(image) };
        let mut export = vk::ExportMemoryAllocateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
        let memory = unsafe {
            device.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(requirements.size)
                    .memory_type_index(self.memory_type(
                        requirements.memory_type_bits,
                        vk::MemoryPropertyFlags::DEVICE_LOCAL,
                    ))
                    .push_next(&mut export)
                    .push_next(&mut dedicated),
                None,
            )
        }
        .expect("export memory");
        unsafe { device.bind_image_memory(image, memory, 0) }.expect("bind");

        let staging_info = vk::BufferCreateInfo::default()
            .size(bytes.len() as u64)
            .usage(vk::BufferUsageFlags::TRANSFER_SRC);
        let staging = unsafe { device.create_buffer(&staging_info, None) }.expect("staging");
        let staging_requirements = unsafe { device.get_buffer_memory_requirements(staging) };
        let staging_memory = unsafe {
            device.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(staging_requirements.size)
                    .memory_type_index(self.memory_type(
                        staging_requirements.memory_type_bits,
                        vk::MemoryPropertyFlags::HOST_VISIBLE
                            | vk::MemoryPropertyFlags::HOST_COHERENT,
                    )),
                None,
            )
        }
        .expect("staging memory");
        unsafe {
            device
                .bind_buffer_memory(staging, staging_memory, 0)
                .unwrap();
            let mapped = device
                .map_memory(
                    staging_memory,
                    0,
                    vk::WHOLE_SIZE,
                    vk::MemoryMapFlags::empty(),
                )
                .unwrap();
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), mapped as *mut u8, bytes.len());
            device.unmap_memory(staging_memory);
        }

        let pool = unsafe {
            device.create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(self.family),
                None,
            )
        }
        .unwrap();
        let buffer = unsafe {
            device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .command_buffer_count(1),
            )
        }
        .unwrap()[0];
        let range = vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: 1,
        };
        let to_dst = vk::ImageMemoryBarrier::default()
            .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .old_layout(vk::ImageLayout::UNDEFINED)
            .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(image)
            .subresource_range(range);
        let to_general = vk::ImageMemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
            .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
            .new_layout(vk::ImageLayout::GENERAL)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(image)
            .subresource_range(range);
        let region = vk::BufferImageCopy::default()
            .image_subresource(vk::ImageSubresourceLayers {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                mip_level: 0,
                base_array_layer: 0,
                layer_count: 1,
            })
            .image_extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            });
        unsafe {
            device
                .begin_command_buffer(buffer, &vk::CommandBufferBeginInfo::default())
                .unwrap();
            device.cmd_pipeline_barrier(
                buffer,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[to_dst],
            );
            device.cmd_copy_buffer_to_image(
                buffer,
                staging,
                image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[region],
            );
            device.cmd_pipeline_barrier(
                buffer,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[to_general],
            );
            device.end_command_buffer(buffer).unwrap();
            let fence = device
                .create_fence(&vk::FenceCreateInfo::default(), None)
                .unwrap();
            let buffers = [buffer];
            device
                .queue_submit(
                    self.queue,
                    &[vk::SubmitInfo::default().command_buffers(&buffers)],
                    fence,
                )
                .unwrap();
            device.wait_for_fences(&[fence], true, u64::MAX).unwrap();
            device.destroy_fence(fence, None);
            device.destroy_command_pool(pool, None);
            device.destroy_buffer(staging, None);
            device.free_memory(staging_memory, None);
        }
        let layout = unsafe {
            device.get_image_subresource_layout(
                image,
                vk::ImageSubresource {
                    aspect_mask: vk::ImageAspectFlags::MEMORY_PLANE_0_EXT,
                    mip_level: 0,
                    array_layer: 0,
                },
            )
        };
        (image, memory, layout.row_pitch as u32)
    }
}

fn pci_bus(instance: &ash::Instance, physical: vk::PhysicalDevice) -> String {
    let mut pci = vk::PhysicalDevicePCIBusInfoPropertiesEXT::default();
    let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut pci);
    unsafe { instance.get_physical_device_properties2(physical, &mut properties) };
    format!(
        "{:04x}:{:02x}:{:02x}.{}",
        pci.pci_domain, pci.pci_bus, pci.pci_device, pci.pci_function
    )
}
