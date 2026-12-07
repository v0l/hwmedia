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

fn report_capabilities(entry: &ash::Entry, instance: &ash::Instance, physical: vk::PhysicalDevice) {
    let queue = ash::khr::video_queue::Instance::new(entry, instance);
    let h264_profile = vk::VideoDecodeH264ProfileInfoKHR::default()
        .std_profile_idc(vk::native::StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_HIGH)
        .picture_layout(vk::VideoDecodeH264PictureLayoutFlagsKHR::PROGRESSIVE);
    let h265_profile = vk::VideoDecodeH265ProfileInfoKHR::default()
        .std_profile_idc(vk::native::StdVideoH265ProfileIdc_STD_VIDEO_H265_PROFILE_IDC_MAIN);
    let av1_profile = vk::VideoDecodeAV1ProfileInfoKHR::default()
        .std_profile(vk::native::StdVideoAV1Profile_STD_VIDEO_AV1_PROFILE_MAIN);
    let cases: [(
        &str,
        vk::VideoCodecOperationFlagsKHR,
        *const std::ffi::c_void,
    ); 3] = [
        (
            "h264",
            vk::VideoCodecOperationFlagsKHR::DECODE_H264,
            &h264_profile as *const _ as *const _,
        ),
        (
            "hevc",
            vk::VideoCodecOperationFlagsKHR::DECODE_H265,
            &h265_profile as *const _ as *const _,
        ),
        (
            "av1",
            vk::VideoCodecOperationFlagsKHR::DECODE_AV1,
            &av1_profile as *const _ as *const _,
        ),
    ];
    for (name, operation, next) in cases {
        let mut profile = vk::VideoProfileInfoKHR::default()
            .video_codec_operation(operation)
            .chroma_subsampling(vk::VideoChromaSubsamplingFlagsKHR::TYPE_420)
            .luma_bit_depth(vk::VideoComponentBitDepthFlagsKHR::TYPE_8)
            .chroma_bit_depth(vk::VideoComponentBitDepthFlagsKHR::TYPE_8);
        profile.p_next = next;
        let mut decode = vk::VideoDecodeCapabilitiesKHR::default();
        let mut h264 = vk::VideoDecodeH264CapabilitiesKHR::default();
        let mut h265 = vk::VideoDecodeH265CapabilitiesKHR::default();
        let mut av1 = vk::VideoDecodeAV1CapabilitiesKHR::default();
        let mut caps = vk::VideoCapabilitiesKHR::default().push_next(&mut decode);
        caps = match name {
            "h264" => caps.push_next(&mut h264),
            "hevc" => caps.push_next(&mut h265),
            _ => caps.push_next(&mut av1),
        };
        let result = unsafe {
            (queue.fp().get_physical_device_video_capabilities_khr)(physical, &profile, &mut caps)
        };
        if result != vk::Result::SUCCESS {
            println!("{name}: capabilities query answered {result:?}");
            continue;
        }
        let summary = format!(
            "flags {:?} coded {}x{} to {}x{} dpb slots {} active refs {} granularity {}x{} std header {:?}",
            caps.flags,
            caps.min_coded_extent.width,
            caps.min_coded_extent.height,
            caps.max_coded_extent.width,
            caps.max_coded_extent.height,
            caps.max_dpb_slots,
            caps.max_active_reference_pictures,
            caps.picture_access_granularity.width,
            caps.picture_access_granularity.height,
            caps.std_header_version.spec_version,
        );
        println!("{name}: {summary} decode flags {:?}", decode.flags);
        let profiles = [profile];
        let mut list = vk::VideoProfileListInfoKHR::default().profiles(&profiles);
        for usage in [
            vk::ImageUsageFlags::VIDEO_DECODE_DST_KHR,
            vk::ImageUsageFlags::VIDEO_DECODE_DPB_KHR,
            vk::ImageUsageFlags::VIDEO_DECODE_DST_KHR | vk::ImageUsageFlags::VIDEO_DECODE_DPB_KHR,
        ] {
            let info = vk::PhysicalDeviceVideoFormatInfoKHR::default()
                .image_usage(usage)
                .push_next(&mut list);
            let mut count = 0u32;
            let _ = unsafe {
                (queue.fp().get_physical_device_video_format_properties_khr)(
                    physical,
                    &info,
                    &mut count,
                    std::ptr::null_mut(),
                )
            };
            let mut formats = vec![vk::VideoFormatPropertiesKHR::default(); count as usize];
            let _ = unsafe {
                (queue.fp().get_physical_device_video_format_properties_khr)(
                    physical,
                    &info,
                    &mut count,
                    formats.as_mut_ptr(),
                )
            };
            for f in &formats {
                println!(
                    "{name} {usage:?}: {:?} tiling {:?} flags {:?} usage {:?}",
                    f.format, f.image_tiling, f.image_create_flags, f.image_usage_flags
                );
            }
        }
    }
}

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
        if family
            .queue_flags
            .contains(vk::QueueFlags::VIDEO_DECODE_KHR)
            && decode_family.is_none()
        {
            decode_family = Some(index as u32);
        }
    }
    let decode_family = decode_family.expect("a video decode queue family");
    println!("video decode queue family {decode_family}");

    let enabled: Vec<&'static CStr> = VIDEO_EXTENSIONS.to_vec();
    let entry = hal.shared_instance().entry();
    report_capabilities(entry, instance, physical);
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
