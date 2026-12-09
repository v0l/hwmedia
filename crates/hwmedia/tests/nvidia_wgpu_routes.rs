#![cfg(all(feature = "wgpu", target_os = "linux"))]

use std::os::fd::{FromRawFd, OwnedFd};
use std::process::Command;
use std::time::{Duration, Instant};

use ash::vk;
use cudarc::driver::sys::*;
use cudarc::driver::CudaContext;
use hwmedia::wgpu_import::{read_frame, ImportedFrame, ImportedPlane};
use hwmedia::NvidiaBackend;
use hwmedia::{
    Backend, Chunk, Codec, Event, FrameData, OutputPreference, PixelFormat, SubmitError,
    VideoDecoder, VideoDecoderConfig, VideoFrame,
};
use wgpu::hal::api::Vulkan;

const DEADLINE: Duration = Duration::from_secs(420);
const FRAMES: usize = 30;
const REPEATS: usize = 10;
const SIZES: [(u32, u32); 3] = [(1920, 1080), (2176, 1632), (3840, 2160)];

fn watchdog() {
    let pid = std::process::id();
    std::thread::spawn(move || {
        std::thread::sleep(DEADLINE);
        eprintln!("test process {pid} exceeded {DEADLINE:?}, killing it");
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    });
}

fn stream(width: u32, height: u32) -> Vec<Chunk> {
    let path = format!("/tmp/hwmedia-bench-{width}x{height}.h264");
    if !std::path::Path::new(&path).exists() {
        let status = Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .arg(format!("testsrc2=size={width}x{height}:rate=30"))
            .args(["-frames:v", &FRAMES.to_string(), "-pix_fmt", "yuv420p"])
            .args([
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-bf",
                "0",
                "-g",
                "15",
            ])
            .args(["-x264-params", "aud=1", "-f", "h264", &path])
            .status()
            .expect("ffmpeg on the host");
        assert!(status.success());
    }
    let data = std::fs::read(&path).unwrap();
    let mut starts = Vec::new();
    let mut at = 0;
    while at + 4 <= data.len() {
        if data[at..at + 3] == [0, 0, 1] {
            if data[at + 3] & 0x1f == 9 {
                starts.push(if at > 0 && data[at - 1] == 0 {
                    at - 1
                } else {
                    at
                });
            }
            at += 3;
        } else {
            at += 1;
        }
    }
    (0..starts.len())
        .map(|n| {
            let end = starts.get(n + 1).copied().unwrap_or(data.len());
            Chunk::new(
                data[starts[n]..end].to_vec(),
                n as i64 * 33_333,
                n % 15 == 0,
            )
        })
        .collect()
}

fn open(backend: &NvidiaBackend, width: u32, height: u32, cpu: bool) -> Box<VideoDecoder> {
    backend
        .open_video_decoder(VideoDecoderConfig {
            codec: Codec::H264,
            width,
            height,
            output: if cpu {
                OutputPreference::Cpu(PixelFormat::Nv12)
            } else {
                OutputPreference::Native
            },
            ..Default::default()
        })
        .expect("open decoder")
}

fn run(
    decoder: &mut Box<VideoDecoder>,
    chunks: &[Chunk],
    mut each: impl FnMut(VideoFrame),
) -> usize {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut count = 0;
    let mut take = |event: Event<VideoFrame>, count: &mut usize| match event {
        Event::Output(frame) => {
            *count += 1;
            each(frame);
        }
        Event::Error(e) => panic!("{e}"),
        _ => {}
    };
    for chunk in chunks {
        let mut input = chunk.clone();
        loop {
            assert!(Instant::now() < deadline, "decode timed out");
            match decoder.submit(input) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => {
                    input = back;
                    match decoder.poll() {
                        Some(event) => take(event, &mut count),
                        None => std::thread::yield_now(),
                    }
                }
                Err(SubmitError::Failed(e, _)) => panic!("{e}"),
            }
        }
    }
    let id = decoder.flush().unwrap();
    loop {
        assert!(Instant::now() < deadline, "decode timed out");
        match decoder.poll() {
            Some(Event::Flushed(got)) if got == id => break,
            Some(event) => take(event, &mut count),
            None => std::thread::yield_now(),
        }
    }
    count
}

fn wgpu_device(bus: &str) -> (wgpu::Device, wgpu::Queue) {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN))
        .into_iter()
        .find(|a| a.get_info().device_pci_bus_id == bus)
        .expect("Vulkan adapter for HWMEDIA_VULKAN_PCI");
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: wgpu::Features::TEXTURE_FORMAT_NV12
            | wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF
            | wgpu::Features::VULKAN_EXTERNAL_MEMORY_FD,
        ..Default::default()
    }))
    .unwrap()
}

struct OpaquePlane {
    texture: wgpu::Texture,
    va: CUdeviceptr,
    pitch: usize,
    width_bytes: usize,
    rows: usize,
}

fn check(result: CUresult, what: &str) {
    assert_eq!(result, CUresult::CUDA_SUCCESS, "{what}");
}

fn opaque_plane(
    device: &wgpu::Device,
    context: &CudaContext,
    format: wgpu::TextureFormat,
    vk_format: vk::Format,
    width: u32,
    height: u32,
    texel: usize,
) -> Result<OpaquePlane, String> {
    let hal = unsafe { device.as_hal::<Vulkan>() }.ok_or("not a Vulkan device")?;
    let raw = hal.raw_device().clone();
    let instance = hal.shared_instance().raw_instance();
    let mut external = vk::ExternalMemoryImageCreateInfo::default()
        .handle_types(vk::ExternalMemoryHandleTypeFlags::OPAQUE_FD);
    let info = vk::ImageCreateInfo::default()
        .image_type(vk::ImageType::TYPE_2D)
        .format(vk_format)
        .extent(vk::Extent3D {
            width,
            height,
            depth: 1,
        })
        .mip_levels(1)
        .array_layers(1)
        .samples(vk::SampleCountFlags::TYPE_1)
        .tiling(vk::ImageTiling::LINEAR)
        .usage(vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_SRC)
        .sharing_mode(vk::SharingMode::EXCLUSIVE)
        .initial_layout(vk::ImageLayout::PREINITIALIZED)
        .push_next(&mut external);
    let image = unsafe { raw.create_image(&info, None) }
        .map_err(|e| format!("vkCreateImage linear {vk_format:?}: {e}"))?;
    let requirements = unsafe { raw.get_image_memory_requirements(image) };
    let layout = unsafe {
        raw.get_image_subresource_layout(
            image,
            vk::ImageSubresource {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                mip_level: 0,
                array_layer: 0,
            },
        )
    };

    let mut prop: CUmemAllocationProp = unsafe { std::mem::zeroed() };
    prop.type_ = CUmemAllocationType::CU_MEM_ALLOCATION_TYPE_PINNED;
    prop.requestedHandleTypes = CUmemAllocationHandleType::CU_MEM_HANDLE_TYPE_POSIX_FILE_DESCRIPTOR;
    prop.location.type_ = CUmemLocationType::CU_MEM_LOCATION_TYPE_DEVICE;
    prop.location.id = context.cu_device();
    let mut granularity = 0usize;
    check(
        unsafe {
            cuMemGetAllocationGranularity(
                &mut granularity,
                &prop,
                CUmemAllocationGranularity_flags::CU_MEM_ALLOC_GRANULARITY_MINIMUM,
            )
        },
        "granularity",
    );
    let size = (requirements.size as usize).next_multiple_of(granularity);
    let mut handle = 0u64;
    check(
        unsafe { cuMemCreate(&mut handle, size, &prop, 0) },
        "cuMemCreate",
    );
    let mut va = 0u64;
    check(
        unsafe { cuMemAddressReserve(&mut va, size, 0, 0, 0) },
        "cuMemAddressReserve",
    );
    check(unsafe { cuMemMap(va, size, 0, handle, 0) }, "cuMemMap");
    let access = CUmemAccessDesc {
        location: prop.location,
        flags: CUmemAccess_flags::CU_MEM_ACCESS_FLAGS_PROT_READWRITE,
    };
    check(
        unsafe { cuMemSetAccess(va, size, &access, 1) },
        "cuMemSetAccess",
    );
    let mut shareable: i32 = -1;
    check(
        unsafe {
            cuMemExportToShareableHandle(
                (&mut shareable as *mut i32).cast(),
                handle,
                CUmemAllocationHandleType::CU_MEM_HANDLE_TYPE_POSIX_FILE_DESCRIPTOR,
                0,
            )
        },
        "cuMemExportToShareableHandle",
    );
    let fd = unsafe { OwnedFd::from_raw_fd(shareable) };

    let properties =
        unsafe { instance.get_physical_device_memory_properties(hal.raw_physical_device()) };
    let local = vk::MemoryPropertyFlags::DEVICE_LOCAL;
    let types: Vec<u32> = (0..properties.memory_type_count)
        .filter(|i| requirements.memory_type_bits & (1 << i) != 0)
        .collect();
    let ordered = types
        .iter()
        .copied()
        .filter(|i| {
            properties.memory_types[*i as usize]
                .property_flags
                .contains(local)
        })
        .chain(types.iter().copied());
    let mut memory = None;
    let mut errors = Vec::new();
    for index in ordered {
        let duplicate = unsafe {
            libc::fcntl(
                std::os::fd::AsRawFd::as_raw_fd(&fd),
                libc::F_DUPFD_CLOEXEC,
                0,
            )
        };
        let mut import = vk::ImportMemoryFdInfoKHR::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::OPAQUE_FD)
            .fd(duplicate);
        let allocate = vk::MemoryAllocateInfo::default()
            .allocation_size(size as u64)
            .memory_type_index(index)
            .push_next(&mut import);
        match unsafe { raw.allocate_memory(&allocate, None) } {
            Ok(m) => {
                memory = Some(m);
                break;
            }
            Err(e) => {
                unsafe { libc::close(duplicate) };
                errors.push(format!("type {index}: {e}"));
            }
        }
    }
    let memory = memory.ok_or_else(|| format!("no memory type imports the fd: {errors:?}"))?;
    unsafe { raw.bind_image_memory(image, memory, 0) }
        .map_err(|e| format!("vkBindImageMemory: {e}"))?;
    let range = vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
    };
    let barrier = vk::ImageMemoryBarrier::default()
        .src_access_mask(vk::AccessFlags::empty())
        .dst_access_mask(vk::AccessFlags::SHADER_READ | vk::AccessFlags::TRANSFER_READ)
        .old_layout(vk::ImageLayout::PREINITIALIZED)
        .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .image(image)
        .subresource_range(range);
    unsafe {
        let pool = raw
            .create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(hal.queue_family_index()),
                None,
            )
            .unwrap();
        let buffer = raw
            .allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .command_buffer_count(1),
            )
            .unwrap()[0];
        raw.begin_command_buffer(buffer, &vk::CommandBufferBeginInfo::default())
            .unwrap();
        raw.cmd_pipeline_barrier(
            buffer,
            vk::PipelineStageFlags::TOP_OF_PIPE,
            vk::PipelineStageFlags::ALL_COMMANDS,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[barrier],
        );
        raw.end_command_buffer(buffer).unwrap();
        let fence = raw
            .create_fence(&vk::FenceCreateInfo::default(), None)
            .unwrap();
        let buffers = [buffer];
        raw.queue_submit(
            hal.raw_queue(),
            &[vk::SubmitInfo::default().command_buffers(&buffers)],
            fence,
        )
        .unwrap();
        raw.wait_for_fences(&[fence], true, u64::MAX).unwrap();
        raw.destroy_fence(fence, None);
        raw.destroy_command_pool(pool, None);
    }
    let extent = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let hal_desc = wgpu::hal::TextureDescriptor {
        label: Some("opaque plane"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUses::RESOURCE | wgpu::TextureUses::COPY_SRC,
        memory_flags: wgpu::hal::MemoryFlags::empty(),
        view_formats: Vec::new(),
    };
    let cleanup_device = raw.clone();
    let cleanup: wgpu::hal::DropCallback = Box::new(move || unsafe {
        cleanup_device.destroy_image(image, None);
        cleanup_device.free_memory(memory, None);
    });
    let hal_texture = unsafe {
        hal.texture_from_raw(
            image,
            &hal_desc,
            Some(cleanup),
            wgpu::hal::vulkan::TextureMemory::External,
        )
    };
    let texture = unsafe {
        device.create_texture_from_hal::<Vulkan>(
            hal_texture,
            &wgpu::TextureDescriptor {
                label: Some("opaque plane"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            },
            wgpu::TextureUses::RESOURCE,
        )
    };
    Ok(OpaquePlane {
        texture,
        va,
        pitch: layout.row_pitch as usize,
        width_bytes: width as usize * texel,
        rows: height as usize,
    })
}

fn imported(
    width: u32,
    height: u32,
    planes: &[(&wgpu::Texture, wgpu::TextureFormat, u32, u32)],
) -> ImportedFrame {
    ImportedFrame {
        format: PixelFormat::Nv12,
        width,
        height,
        planes: planes
            .iter()
            .map(|(texture, format, w, h)| ImportedPlane {
                view: texture.create_view(&wgpu::TextureViewDescriptor::default()),
                texture: (*texture).clone(),
                aspect: wgpu::TextureAspect::All,
                format: *format,
                width: *w,
                height: *h,
            })
            .collect(),
    }
}

fn copy_plane(
    source: u64,
    source_pitch: usize,
    plane: &OpaquePlane,
    width_bytes: usize,
    rows: usize,
) {
    let copy = CUDA_MEMCPY2D {
        srcXInBytes: 0,
        srcY: 0,
        srcMemoryType: CUmemorytype::CU_MEMORYTYPE_DEVICE,
        srcHost: std::ptr::null(),
        srcDevice: source,
        srcArray: std::ptr::null_mut(),
        srcPitch: source_pitch,
        dstXInBytes: 0,
        dstY: 0,
        dstMemoryType: CUmemorytype::CU_MEMORYTYPE_DEVICE,
        dstHost: std::ptr::null_mut(),
        dstDevice: plane.va,
        dstArray: std::ptr::null_mut(),
        dstPitch: plane.pitch,
        WidthInBytes: width_bytes,
        Height: rows,
    };
    check(
        unsafe { cuMemcpy2D_v2(&copy) },
        "cuMemcpy2D device to device",
    );
}

fn to_opaque(frame: &VideoFrame, luma: &OpaquePlane, chroma: &OpaquePlane) {
    let FrameData::Native(native) = &frame.data else {
        panic!("native frame");
    };
    let cuda = native.cuda().expect("cuda frame");
    copy_plane(
        cuda.plane_ptr(0).unwrap(),
        cuda.pitch,
        luma,
        cuda.planes[0].width_bytes,
        cuda.planes[0].rows,
    );
    copy_plane(
        cuda.plane_ptr(1).unwrap(),
        cuda.pitch,
        chroma,
        cuda.planes[1].width_bytes,
        cuda.planes[1].rows,
    );
    check(unsafe { cuCtxSynchronize() }, "cuCtxSynchronize");
}

fn upload(queue: &wgpu::Queue, frame: &VideoFrame, luma: &wgpu::Texture, chroma: &wgpu::Texture) {
    let FrameData::Cpu { planes, .. } = &frame.data else {
        panic!("cpu frame");
    };
    let stride = planes[0].stride;
    let (luma_data, chroma_data) = planes[0].data.split_at(stride * luma.height() as usize);
    for (data, texture) in [(luma_data, luma), (chroma_data, chroma)] {
        queue.write_texture(
            texture.as_image_copy(),
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride as u32),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width: texture.width(),
                height: texture.height(),
                depth_or_array_layers: 1,
            },
        );
    }
}

fn plain(device: &wgpu::Device, format: wgpu::TextureFormat, w: u32, h: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("plain"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

fn summary(name: &str, mut ms: Vec<f64>) -> (f64, f64) {
    ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median = (ms[ms.len() / 2 - 1] + ms[ms.len() / 2]) / 2.0;
    let (min, max) = (ms[0], ms[ms.len() - 1]);
    println!(
        "  {name:<44} median {median:7.3} ms/frame  min {min:7.3}  max {max:7.3}  spread {:6.3}",
        max - min
    );
    (median, max - min)
}

fn measure(mut one: impl FnMut() -> usize) -> Vec<f64> {
    one();
    (0..REPEATS)
        .map(|_| {
            let start = Instant::now();
            let frames = one();
            assert_eq!(frames, FRAMES);
            start.elapsed().as_secs_f64() * 1000.0 / frames as f64
        })
        .collect()
}

#[test]
fn decode_to_wgpu_texture_routes_on_gpu1() {
    if std::env::var_os("HWMEDIA_GPU_TESTS").is_none() {
        println!("skipped: set HWMEDIA_GPU_TESTS=1 and HWMEDIA_VULKAN_PCI, run under gpu-run 1");
        return;
    }
    watchdog();
    let bus = std::env::var("HWMEDIA_VULKAN_PCI").expect("HWMEDIA_VULKAN_PCI");
    let backend = NvidiaBackend::probe_ordinal(0).expect("NVDEC on GPU1");
    let context = CudaContext::new(0).unwrap();
    context.bind_to_thread().unwrap();
    let (device, queue) = wgpu_device(&bus);
    let identity = hwmedia::wgpu_import::device_identity(&device).unwrap();
    println!("wgpu device {identity}");
    for (width, height) in SIZES {
        let chunks = stream(width, height);
        assert_eq!(chunks.len(), FRAMES);
        println!("{width}x{height}, {FRAMES} frames per repeat, {REPEATS} repeats, H.264");

        let mut cpu = open(&backend, width, height, true);
        let mut reference = Vec::new();
        run(&mut cpu, &chunks, |f| reference.push(f));
        reference.sort_by_key(|f| f.pts_us);
        cpu.close();

        let luma = opaque_plane(
            &device,
            &context,
            wgpu::TextureFormat::R8Unorm,
            vk::Format::R8_UNORM,
            width,
            height,
            1,
        );
        let chroma = opaque_plane(
            &device,
            &context,
            wgpu::TextureFormat::Rg8Unorm,
            vk::Format::R8G8_UNORM,
            width / 2,
            height / 2,
            2,
        );
        let opaque = match (luma, chroma) {
            (Ok(l), Ok(c)) => Some((l, c)),
            (l, c) => {
                println!("  opaque fd route refused: {:?} {:?}", l.err(), c.err());
                None
            }
        };

        let mut native = open(&backend, width, height, false);
        let a1 = measure(|| run(&mut native, &chunks, |_| {}));
        let (m_a1, s_a1) = summary("NVDEC native decode only (A1)", a1);
        let a2 = measure(|| run(&mut native, &chunks, |_| {}));
        let (m_a2, s_a2) = summary("NVDEC native decode only (A2, A/A control)", a2);
        let spread = s_a1.max(s_a2).max((m_a1 - m_a2).abs());
        println!("  A/A spread for this run: {spread:.3} ms/frame");

        let host_luma = plain(&device, wgpu::TextureFormat::R8Unorm, width, height);
        let host_chroma = plain(
            &device,
            wgpu::TextureFormat::Rg8Unorm,
            width / 2,
            height / 2,
        );
        let mut cpu = open(&backend, width, height, true);
        let host = measure(|| {
            let count = run(&mut cpu, &chunks, |f| {
                upload(&queue, &f, &host_luma, &host_chroma)
            });
            queue.submit([]);
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            count
        });
        let (m_host, _) = summary("NVDEC to host to wgpu write_texture", host);
        cpu.close();

        if let Some((l, c)) = &opaque {
            let copy = measure(|| run(&mut native, &chunks, |f| to_opaque(&f, l, c)));
            let (m_copy, _) = summary("NVDEC plus device to device copy to opaque fd", copy);
            println!(
                "  device to device copy cost: {:.3} ms/frame ({:.3} over decode only, A/A spread {spread:.3})",
                m_copy, m_copy - m_a1
            );
            println!(
                "  host route minus opaque route: {:.3} ms/frame",
                m_host - m_copy
            );
            let mut checked = 0;
            let mut again = open(&backend, width, height, false);
            let mut frames = Vec::new();
            run(&mut again, &chunks, |f| frames.push(f));
            frames.sort_by_key(|f| f.pts_us);
            for (index, frame) in frames.iter().take(3).enumerate() {
                to_opaque(frame, l, c);
                let planes = read_frame(
                    &device,
                    &queue,
                    &imported(
                        width,
                        height,
                        &[
                            (&l.texture, wgpu::TextureFormat::R8Unorm, width, height),
                            (
                                &c.texture,
                                wgpu::TextureFormat::Rg8Unorm,
                                width / 2,
                                height / 2,
                            ),
                        ],
                    ),
                )
                .unwrap();
                let FrameData::Cpu { planes: want, .. } = &reference[index].data else {
                    panic!("cpu reference");
                };
                let got: Vec<u8> = planes.iter().flat_map(|p| p.data.iter().copied()).collect();
                let want = &want[0].data;
                let bad = got.iter().zip(want).filter(|(a, b)| a != b).count();
                println!("  frame {index}: {} bytes, {bad} differ", got.len());
                assert!(
                    bad == 0 && got.len() == want.len(),
                    "frame {index} differs from the CPU decode"
                );
                let _ = (l.width_bytes, l.rows, c.width_bytes, c.rows);
                checked += 1;
            }
            println!(
                "  readback of {checked} frames through wgpu equals the CPU decode byte for byte"
            );
            again.close();
        }
        native.close();
    }
}

fn load() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .unwrap_or_default()
        .split_whitespace()
        .take(3)
        .collect::<Vec<_>>()
        .join(" ")
}

fn fps(ms: &[f64]) -> f64 {
    let mut sorted = ms.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    1000.0 / sorted[sorted.len() / 2]
}

fn once(mut one: impl FnMut() -> usize) -> f64 {
    let start = Instant::now();
    let frames = one();
    assert_eq!(frames, FRAMES);
    start.elapsed().as_secs_f64() * 1000.0 / frames as f64
}

#[test]
fn native_route_against_pinned_cpu_route_alternating_on_gpu1() {
    if std::env::var_os("HWMEDIA_GPU_TESTS").is_none() {
        println!("skipped: set HWMEDIA_GPU_TESTS=1 and HWMEDIA_VULKAN_PCI, run under gpu-run 1");
        return;
    }
    watchdog();
    let bus = std::env::var("HWMEDIA_VULKAN_PCI").expect("HWMEDIA_VULKAN_PCI");
    let backend = NvidiaBackend::probe_ordinal(0).expect("NVDEC on GPU1");
    let context = CudaContext::new(0).unwrap();
    context.bind_to_thread().unwrap();
    let (device, queue) = wgpu_device(&bus);
    let (width, height) = (1920, 1080);
    let chunks = stream(width, height);
    let mut native = open(&backend, width, height, false);
    let mut cpu = open(&backend, width, height, true);
    let host_luma = plain(&device, wgpu::TextureFormat::R8Unorm, width, height);
    let host_chroma = plain(
        &device,
        wgpu::TextureFormat::Rg8Unorm,
        width / 2,
        height / 2,
    );
    let luma = opaque_plane(
        &device,
        &context,
        wgpu::TextureFormat::R8Unorm,
        vk::Format::R8_UNORM,
        width,
        height,
        1,
    )
    .expect("opaque luma");
    let chroma = opaque_plane(
        &device,
        &context,
        wgpu::TextureFormat::Rg8Unorm,
        vk::Format::R8G8_UNORM,
        width / 2,
        height / 2,
        2,
    )
    .expect("opaque chroma");
    let mut host_a = Vec::new();
    let mut host_b = Vec::new();
    let mut export = Vec::new();
    let mut copy = Vec::new();
    let mut refusal = String::new();
    let host = |cpu: &mut Box<VideoDecoder>| {
        once(|| {
            let count = run(cpu, &chunks, |f| {
                upload(&queue, &f, &host_luma, &host_chroma)
            });
            queue.submit([]);
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            count
        })
    };
    host(&mut cpu);
    for round in 0..5 {
        let load_before = load();
        let a = host(&mut cpu);
        let e = once(|| {
            run(&mut native, &chunks, |f| match backend.export_dma_buf(&f) {
                Ok(exported) => {
                    if let Err(e) = hwmedia::import_to_wgpu(&device, &exported) {
                        refusal = e.to_string();
                    }
                }
                Err(e) => refusal = e.to_string(),
            })
        });
        let c = once(|| run(&mut native, &chunks, |f| to_opaque(&f, &luma, &chroma)));
        let b = host(&mut cpu);
        println!(
            "round {round} load {load_before} -> {}: pinned cpu {a:.3} ms, native export+import {e:.3} ms, native d2d opaque {c:.3} ms, pinned cpu again {b:.3} ms",
            load()
        );
        host_a.push(a);
        host_b.push(b);
        export.push(e);
        copy.push(c);
    }
    println!("last dmabuf import answer: {refusal}");
    let spread = (fps(&host_a) - fps(&host_b)).abs() / fps(&host_a) * 100.0;
    println!(
        "{width}x{height} median fps: pinned cpu A {:.0}, pinned cpu B {:.0} (A/A {spread:.1} percent), native export then import {:.0}, native d2d opaque {:.0}",
        fps(&host_a),
        fps(&host_b),
        fps(&export),
        fps(&copy)
    );
    native.close();
    cpu.close();
}
