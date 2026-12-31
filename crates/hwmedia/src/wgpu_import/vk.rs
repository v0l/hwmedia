use crate::{Error, ErrorKind, Layer};
use ash::vk;
use wgpu::hal::api::Vulkan;
use wgpu::hal::vulkan::Device as HalDevice;

use super::Result;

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
        luid: (id.device_luid_valid == vk::TRUE).then(|| u64::from_le_bytes(id.device_luid)),
        registry_id: None,
    })
}

pub(crate) fn os(code: vk::Result, what: &str) -> Error {
    Error::new(
        Layer::Os,
        ErrorKind::Platform(i64::from(code.as_raw())),
        format!("{what}: {code}"),
    )
}

pub(crate) fn acquire(hal: &HalDevice, image: vk::Image, from_family: u32) -> Result<()> {
    let raw = hal.raw_device();
    let family = hal.queue_family_index();
    let pool_info = vk::CommandPoolCreateInfo::default()
        .queue_family_index(family)
        .flags(vk::CommandPoolCreateFlags::TRANSIENT);
    let pool = unsafe { raw.create_command_pool(&pool_info, None) }
        .map_err(|e| os(e, "vkCreateCommandPool"))?;
    let result = record_acquire(hal, pool, image, from_family);
    unsafe { raw.destroy_command_pool(pool, None) };
    result
}

fn record_acquire(
    hal: &HalDevice,
    pool: vk::CommandPool,
    image: vk::Image,
    from_family: u32,
) -> Result<()> {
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
        .src_queue_family_index(from_family)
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
    waited.map_err(|e| os(e, "acquire imported image"))
}
