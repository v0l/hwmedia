#![cfg(all(feature = "wgpu", target_os = "linux", target_pointer_width = "64"))]

use std::os::fd::{FromRawFd, OwnedFd};

use ash::vk;
use cudarc::driver::sys::*;
use cudarc::driver::CudaContext;
use wgpu::hal::api::Vulkan;

fn device(bus: &str) -> wgpu::Device {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
    let adapter = adapters
        .into_iter()
        .find(|a| a.get_info().device_pci_bus_id == bus)
        .expect("Vulkan adapter for HWMEDIA_VULKAN_PCI");
    let features =
        wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF | wgpu::Features::VULKAN_EXTERNAL_MEMORY_FD;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: features,
        ..Default::default()
    }))
    .unwrap()
    .0
}

fn dma_buf_type_bits(device: &wgpu::Device, fd: &OwnedFd) -> u32 {
    use std::os::fd::AsRawFd;
    let hal = unsafe { device.as_hal::<Vulkan>() }.expect("vulkan");
    let memory_fd = ash::khr::external_memory_fd::Device::new(
        hal.shared_instance().raw_instance(),
        hal.raw_device(),
    );
    let mut properties = vk::MemoryFdPropertiesKHR::default();
    unsafe {
        memory_fd.get_memory_fd_properties(
            vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
            fd.as_raw_fd(),
            &mut properties,
        )
    }
    .expect("vkGetMemoryFdPropertiesKHR");
    properties.memory_type_bits
}

fn export(range: CUdeviceptr, size: usize) -> OwnedFd {
    let mut raw: i32 = -1;
    let result = unsafe {
        cuMemGetHandleForAddressRange(
            (&mut raw as *mut i32).cast(),
            range,
            size,
            CUmemRangeHandleType::CU_MEM_RANGE_HANDLE_TYPE_DMA_BUF_FD,
            0,
        )
    };
    assert_eq!(result, CUresult::CUDA_SUCCESS);
    unsafe { OwnedFd::from_raw_fd(raw) }
}

#[test]
fn measure_cuda_dmabuf_routes_against_vulkan() {
    if std::env::var_os("HWMEDIA_GPU_TESTS").is_none() {
        println!("skipped: set HWMEDIA_GPU_TESTS=1 and HWMEDIA_VULKAN_PCI, run under gpu-run 1");
        return;
    }
    let bus = std::env::var("HWMEDIA_VULKAN_PCI").expect("HWMEDIA_VULKAN_PCI");
    let context = CudaContext::new(0).expect("cuda context");
    context.bind_to_thread().unwrap();
    let device = device(&bus);
    let size = 1usize << 21;

    let mut plain = 0u64;
    assert_eq!(
        unsafe { cuMemAlloc_v2(&mut plain, size) },
        CUresult::CUDA_SUCCESS
    );
    let plain_fd = export(plain, size);
    let plain_bits = dma_buf_type_bits(&device, &plain_fd);
    println!("cuMemAlloc range as DMABuf: Vulkan memoryTypeBits {plain_bits:#x}");

    let mut prop: CUmemAllocationProp = unsafe { std::mem::zeroed() };
    prop.type_ = CUmemAllocationType::CU_MEM_ALLOCATION_TYPE_PINNED;
    prop.requestedHandleTypes = CUmemAllocationHandleType::CU_MEM_HANDLE_TYPE_POSIX_FILE_DESCRIPTOR;
    prop.location.type_ = CUmemLocationType::CU_MEM_LOCATION_TYPE_DEVICE;
    prop.location.id = context.cu_device();
    let mut handle = 0u64;
    assert_eq!(
        unsafe { cuMemCreate(&mut handle, size, &prop, 0) },
        CUresult::CUDA_SUCCESS
    );
    let mut va = 0u64;
    assert_eq!(
        unsafe { cuMemAddressReserve(&mut va, size, 0, 0, 0) },
        CUresult::CUDA_SUCCESS
    );
    assert_eq!(
        unsafe { cuMemMap(va, size, 0, handle, 0) },
        CUresult::CUDA_SUCCESS
    );
    let vmm_fd = export(va, size);
    let vmm_bits = dma_buf_type_bits(&device, &vmm_fd);
    println!("cuMemCreate range as DMABuf: Vulkan memoryTypeBits {vmm_bits:#x}");

    let mut shareable: i32 = -1;
    assert_eq!(
        unsafe {
            cuMemExportToShareableHandle(
                (&mut shareable as *mut i32).cast(),
                handle,
                CUmemAllocationHandleType::CU_MEM_HANDLE_TYPE_POSIX_FILE_DESCRIPTOR,
                0,
            )
        },
        CUresult::CUDA_SUCCESS
    );
    let shareable = unsafe { OwnedFd::from_raw_fd(shareable) };
    let opaque = opaque_import(&device, shareable, size);
    println!("cuMemExportToShareableHandle fd imported as Vulkan OPAQUE_FD memory: {opaque}");
}

fn opaque_import(device: &wgpu::Device, fd: OwnedFd, size: usize) -> String {
    use std::os::fd::IntoRawFd;
    let hal = unsafe { device.as_hal::<Vulkan>() }.expect("vulkan");
    let raw = hal.raw_device();
    let instance = hal.shared_instance().raw_instance();
    let properties =
        unsafe { instance.get_physical_device_memory_properties(hal.raw_physical_device()) };
    let raw_fd = fd.into_raw_fd();
    let mut import = vk::ImportMemoryFdInfoKHR::default()
        .handle_type(vk::ExternalMemoryHandleTypeFlags::OPAQUE_FD)
        .fd(raw_fd);
    let mut outcomes = Vec::new();
    for index in 0..properties.memory_type_count {
        let info = vk::MemoryAllocateInfo::default()
            .allocation_size(size as u64)
            .memory_type_index(index)
            .push_next(&mut import);
        match unsafe { raw.allocate_memory(&info, None) } {
            Ok(memory) => {
                outcomes.push(format!("type {index} ok"));
                unsafe { raw.free_memory(memory, None) };
                return outcomes.join(", ");
            }
            Err(e) => outcomes.push(format!("type {index} {e}")),
        }
    }
    unsafe { libc::close(raw_fd) };
    outcomes.join(", ")
}
