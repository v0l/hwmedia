#![cfg(all(feature = "wgpu", target_os = "linux"))]

use std::ffi::CStr;
use std::time::Duration;

use ash::vk;
use wgpu::hal::api::Vulkan;

const DEADLINE: Duration = Duration::from_secs(60);

fn watchdog() {
    let pid = std::process::id();
    std::thread::spawn(move || {
        std::thread::sleep(DEADLINE);
        eprintln!("test process {pid} exceeded {DEADLINE:?}, killing it");
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    });
}

fn adapter(bus: &str) -> wgpu::Adapter {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN))
        .into_iter()
        .find(|a| a.get_info().device_pci_bus_id == bus)
        .expect("Vulkan adapter for HWMEDIA_VULKAN_PCI")
}

const VIDEO_EXTENSIONS: [&CStr; 7] = [
    c"VK_KHR_video_queue",
    c"VK_KHR_video_decode_queue",
    c"VK_KHR_video_decode_h264",
    c"VK_KHR_video_decode_h265",
    c"VK_KHR_video_decode_av1",
    c"VK_KHR_video_maintenance1",
    c"VK_KHR_sampler_ycbcr_conversion",
];

#[test]
fn print_vulkan_video_decode_support_and_wgpu_device_route() {
    if std::env::var_os("HWMEDIA_GPU_TESTS").is_none() {
        println!("skipped: set HWMEDIA_GPU_TESTS=1 and HWMEDIA_VULKAN_PCI, run under gpu-run 1");
        return;
    }
    watchdog();
    let bus = std::env::var("HWMEDIA_VULKAN_PCI").expect("HWMEDIA_VULKAN_PCI");
    let adapter = adapter(&bus);
    let hal = unsafe { adapter.as_hal::<Vulkan>() }.expect("vulkan adapter");
    let instance = hal.shared_instance().raw_instance();
    let physical = hal.raw_physical_device();

    let extensions = unsafe { instance.enumerate_device_extension_properties(physical) }.unwrap();
    let mut names: Vec<String> = extensions
        .iter()
        .filter_map(|e| e.extension_name_as_c_str().ok())
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| n.contains("video"))
        .collect();
    names.sort();
    println!("device {bus} video extensions: {names:?}");
    for wanted in VIDEO_EXTENSIONS {
        let present = names.iter().any(|n| n.as_bytes() == wanted.to_bytes());
        println!("{}: {present}", wanted.to_string_lossy());
    }

    let families = unsafe { instance.get_physical_device_queue_family_properties(physical) };
    let mut decode_family = None;
    for (index, family) in families.iter().enumerate() {
        println!(
            "queue family {index}: flags {:?} count {}",
            family.queue_flags, family.queue_count
        );
        if family.queue_flags.contains(vk::QueueFlags::VIDEO_DECODE_KHR) && decode_family.is_none()
        {
            decode_family = Some(index as u32);
        }
    }
    let decode_family = decode_family.expect("a video decode queue family");
    println!("video decode queue family {decode_family}");

    let enabled: Vec<&'static CStr> = VIDEO_EXTENSIONS.to_vec();
    let features = wgpu::Features::TEXTURE_FORMAT_NV12
        | wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF
        | wgpu::Features::VULKAN_EXTERNAL_MEMORY_FD;
    let mut priorities = [1.0f32];
    let _ = &mut priorities;
    let open = unsafe {
        hal.open_with_callback(
            features,
            &wgpu::Limits::default(),
            &wgpu::MemoryHints::default(),
            Some(Box::new(move |args| {
                for ext in &enabled {
                    if !args.extensions.contains(ext) {
                        args.extensions.push(ext);
                    }
                }
                args.queue_create_infos.push(
                    vk::DeviceQueueCreateInfo::default()
                        .queue_family_index(decode_family)
                        .queue_priorities(&[1.0]),
                );
            })),
        )
    };
    match open {
        Ok(open) => {
            let raw = open.device.raw_device().clone();
            let queue = unsafe { raw.get_device_queue(decode_family, 0) };
            println!("wgpu hal device opened with video extensions and a decode queue: {queue:?}");
            let result = unsafe {
                adapter.create_device_from_hal::<Vulkan>(
                    open,
                    &wgpu::DeviceDescriptor {
                        required_features: features,
                        ..Default::default()
                    },
                )
            };
            println!("wgpu device from that hal device: {}", result.is_ok());
            assert!(result.is_ok());
        }
        Err(e) => panic!("open_with_callback refused: {e:?}"),
    }
}
