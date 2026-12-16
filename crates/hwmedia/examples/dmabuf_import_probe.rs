#[cfg(all(target_os = "linux", feature = "wgpu"))]
fn main() {
    use hwmedia::wgpu_import::dma_heap::{heap_names, probe_heap};

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
    let mut failed = false;
    let heaps = heap_names();
    println!("heaps: {heaps:?}");
    for adapter in adapters {
        let info = adapter.get_info();
        println!(
            "adapter: {} driver {} {} type {:?}",
            info.name, info.driver, info.driver_info, info.device_type
        );
        let features = adapter.features()
            & (wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF
                | wgpu::Features::VULKAN_EXTERNAL_MEMORY_FD);
        let device = match pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: features,
            ..Default::default()
        })) {
            Ok((device, _)) => device,
            Err(e) => {
                println!("  device refused: {e}");
                failed = true;
                continue;
            }
        };
        for heap in &heaps {
            let probe = probe_heap(&device, heap);
            println!("  heap {heap}: ok={} refusal={:?}", probe.ok, probe.refusal);
            println!("    {}", probe.detail);
            failed |= !probe.ok;
        }
    }
    std::process::exit(i32::from(failed));
}

#[cfg(not(all(target_os = "linux", feature = "wgpu")))]
fn main() {}
