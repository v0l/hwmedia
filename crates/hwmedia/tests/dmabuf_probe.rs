#![cfg(all(feature = "wgpu", target_os = "linux"))]

use std::os::fd::AsRawFd;

use hwmedia::wgpu_import::dma_heap::{heap_alloc, heap_names, page_size, probe_heap};
use hwmedia::wgpu_import::dmabuf_probe;

fn lavapipe() -> wgpu::Device {
    std::env::set_var("VK_ICD_FILENAMES", "/usr/share/vulkan/icd.d/lvp_icd.json");
    std::env::set_var("__EGL_VENDOR_LIBRARY_FILENAMES", "/nonexistent");
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .expect("lavapipe adapter");
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features()
            & (wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF
                | wgpu::Features::VULKAN_EXTERNAL_MEMORY_FD),
        ..Default::default()
    }))
    .expect("lavapipe device")
    .0
}

#[test]
fn a_page_that_is_not_a_dmabuf_is_refused_with_the_vulkan_call_that_failed() {
    let device = lavapipe();
    let file = std::fs::File::open("/dev/null").expect("dev null");
    let probe = dmabuf_probe(&device, file.as_raw_fd());
    assert!(!probe.ok);
    let refusal = probe.refusal.expect("a refusal");
    assert!(
        refusal.contains("vk") || refusal.contains("lseek"),
        "{refusal}"
    );
}

#[test]
fn every_dma_heap_page_gets_a_verdict_naming_the_heap() {
    let device = lavapipe();
    for heap in heap_names() {
        let Ok(fd) = heap_alloc(&heap, page_size()) else {
            continue;
        };
        drop(fd);
        let probe = probe_heap(&device, &heap);
        assert!(
            probe.ok || probe.refusal.as_deref().is_some_and(|r| r.contains(&heap)),
            "{heap}: {probe:?}"
        );
    }
}
