use std::ffi::CStr;
use std::sync::{Arc, Mutex};

use ash::vk;
use wgpu::hal::api::Vulkan;

use crate::{DeviceIdentity, Error, ErrorKind, Layer, Result};

pub(crate) const VIDEO_EXTENSIONS: [&CStr; 5] = [
    c"VK_KHR_video_queue",
    c"VK_KHR_video_decode_queue",
    c"VK_KHR_video_decode_h264",
    c"VK_KHR_video_decode_h265",
    c"VK_KHR_video_decode_av1",
];

pub(crate) fn os(code: vk::Result, what: &str) -> Error {
    Error::new(
        Layer::Os,
        ErrorKind::Platform(i64::from(code.as_raw())),
        format!("{what}: {code}"),
    )
}

pub(crate) fn unsupported(message: impl Into<String>) -> Error {
    Error::unsupported(Layer::Backend, message)
}

pub(crate) struct Context {
    pub device: ash::Device,
    pub physical: vk::PhysicalDevice,
    pub graphics_family: u32,
    pub decode_family: u32,
    pub decode_queue: Mutex<vk::Queue>,
    pub graphics_queue: vk::Queue,
    pub queue_fns: ash::khr::video_queue::Device,
    pub queue_instance: ash::khr::video_queue::Instance,
    pub decode_fns: ash::khr::video_decode_queue::Device,
    pub memory: vk::PhysicalDeviceMemoryProperties,
    pub identity: DeviceIdentity,
}

unsafe impl Send for Context {}
unsafe impl Sync for Context {}

pub(crate) fn decode_family(instance: &ash::Instance, physical: vk::PhysicalDevice) -> Option<u32> {
    unsafe { instance.get_physical_device_queue_family_properties(physical) }
        .iter()
        .position(|f| f.queue_flags.contains(vk::QueueFlags::VIDEO_DECODE_KHR))
        .map(|i| i as u32)
}

impl Context {
    pub fn from_device(device: &wgpu::Device) -> Result<Arc<Context>> {
        let hal = unsafe { device.as_hal::<Vulkan>() }
            .ok_or_else(|| unsupported("the wgpu device is not a Vulkan device"))?;
        let enabled = hal.enabled_device_extensions();
        for needed in [VIDEO_EXTENSIONS[0], VIDEO_EXTENSIONS[1]] {
            if !enabled.contains(&needed) {
                return Err(unsupported(format!(
                    "the wgpu device was not opened with {}, open it with hwmedia::vkvideo::request_device",
                    needed.to_string_lossy()
                )));
            }
        }
        let shared = hal.shared_instance();
        let instance = shared.raw_instance().clone();
        let physical = hal.raw_physical_device();
        let family = decode_family(&instance, physical)
            .ok_or_else(|| unsupported("the device has no video decode queue family"))?;
        let raw = hal.raw_device().clone();
        let queue = unsafe { raw.get_device_queue(family, 0) };
        let memory = unsafe { instance.get_physical_device_memory_properties(physical) };
        let identity = super::super::wgpu_import::device_identity(device)
            .ok_or_else(|| unsupported("the wgpu device has no identity"))?;
        let graphics_queue = unsafe { raw.get_device_queue(hal.queue_family_index(), 1) };
        Ok(Arc::new(Context {
            queue_fns: ash::khr::video_queue::Device::new(&instance, &raw),
            queue_instance: ash::khr::video_queue::Instance::new(shared.entry(), &instance),
            decode_fns: ash::khr::video_decode_queue::Device::new(&instance, &raw),
            device: raw,
            physical,
            graphics_family: hal.queue_family_index(),
            decode_family: family,
            decode_queue: Mutex::new(queue),
            graphics_queue,
            memory,
            identity,
        }))
    }

    pub fn memory_type(&self, bits: u32, wanted: vk::MemoryPropertyFlags) -> Option<u32> {
        (0..self.memory.memory_type_count).find(|i| {
            bits & (1 << i) != 0
                && self.memory.memory_types[*i as usize]
                    .property_flags
                    .contains(wanted)
        })
    }

    pub fn same_device(&self, other: &wgpu::Device) -> bool {
        unsafe { other.as_hal::<Vulkan>() }
            .is_some_and(|hal| hal.raw_device().handle() == self.device.handle())
    }
}

pub fn request_device(
    adapter: &wgpu::Adapter,
    descriptor: &wgpu::DeviceDescriptor<'_>,
) -> Result<(wgpu::Device, wgpu::Queue)> {
    let hal = unsafe { adapter.as_hal::<Vulkan>() }
        .ok_or_else(|| unsupported("the wgpu adapter is not a Vulkan adapter"))?;
    let bus = Some(adapter.get_info().device_pci_bus_id).filter(|b| !b.is_empty());
    crate::gpu_guard::global().check(crate::gpu_guard::Kind::Vulkan, &bus)?;
    let instance = hal.shared_instance().raw_instance();
    let physical = hal.raw_physical_device();
    let family = decode_family(instance, physical)
        .ok_or_else(|| unsupported("the adapter has no video decode queue family"))?;
    let present: Vec<String> = unsafe { instance.enumerate_device_extension_properties(physical) }
        .map_err(|e| os(e, "vkEnumerateDeviceExtensionProperties"))?
        .iter()
        .filter_map(|e| e.extension_name_as_c_str().ok())
        .map(|n| n.to_string_lossy().into_owned())
        .collect();
    let wanted: Vec<&'static CStr> = VIDEO_EXTENSIONS
        .iter()
        .copied()
        .filter(|w| present.iter().any(|p| p.as_bytes() == w.to_bytes()))
        .collect();
    if !wanted.contains(&VIDEO_EXTENSIONS[0]) || !wanted.contains(&VIDEO_EXTENSIONS[1]) {
        return Err(unsupported(
            "the adapter does not expose VK_KHR_video_queue and VK_KHR_video_decode_queue",
        ));
    }
    let mut descriptor = descriptor.clone();
    descriptor.required_features |= wgpu::Features::TEXTURE_FORMAT_NV12;
    let open = unsafe {
        hal.open_with_callback(
            descriptor.required_features,
            &descriptor.required_limits,
            &descriptor.memory_hints,
            Some(Box::new(move |args| {
                for ext in &wanted {
                    if !args.extensions.contains(ext) {
                        args.extensions.push(ext);
                    }
                }
                if let Some(first) = args.queue_create_infos.first_mut() {
                    *first = first.queue_priorities(&[1.0, 1.0]);
                }
                args.queue_create_infos.push(
                    vk::DeviceQueueCreateInfo::default()
                        .queue_family_index(family)
                        .queue_priorities(&[1.0]),
                );
            })),
        )
    }
    .map_err(|e| {
        unsupported(format!(
            "the Vulkan device was not opened with a decode queue: {e:?}"
        ))
    })?;
    drop(hal);
    unsafe { adapter.create_device_from_hal::<Vulkan>(open, &descriptor) }
        .map_err(|e| unsupported(format!("wgpu refused the Vulkan device: {e}")))
}
