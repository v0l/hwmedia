#![cfg(all(feature = "wgpu", target_os = "linux", target_pointer_width = "64"))]

use std::time::{Duration, Instant};

use cudarc::driver::sys::{cuMemcpy2D_v2, CUmemorytype, CUresult, CUDA_MEMCPY2D};
use hwmedia::wgpu_import::read_frame;
use hwmedia::NvidiaBackend;
use hwmedia::{
    import_to_wgpu, Backend, Chunk, Codec, ErrorKind, Event, FrameData, NativeKind,
    OutputPreference, PixelFormat, Plane, SubmitError, VideoDecoderConfig, VideoEncoderConfig,
    VideoEncoderInput, VideoFrame,
};

const W: usize = 320;
const H: usize = 240;
const DEADLINE: Duration = Duration::from_secs(90);

fn watchdog() {
    let pid = std::process::id();
    std::thread::spawn(move || {
        std::thread::sleep(DEADLINE);
        eprintln!("test process {pid} exceeded {DEADLINE:?}, killing it");
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    });
}

fn pattern(n: usize) -> VideoFrame {
    let mut data = vec![128u8; W * H * 3 / 2];
    for y in 0..H {
        for x in 0..W {
            data[y * W + x] = (((x + n * 4) * 3 + y * 2) % 200 + 20) as u8;
        }
    }
    for (i, v) in data[W * H..].iter_mut().enumerate() {
        *v = (100 + (i + n) % 50) as u8;
    }
    VideoFrame {
        width: W as u32,
        height: H as u32,
        pts_us: n as i64 * 1000,
        duration_us: None,
        color: Default::default(),
        hdr: None,
        data: FrameData::Cpu {
            format: PixelFormat::Nv12,
            planes: vec![Plane { data, stride: W }],
        },
    }
}

fn encode(backend: &NvidiaBackend, count: usize) -> Vec<Chunk> {
    let mut encoder = backend
        .open_video_encoder(VideoEncoderConfig {
            codec: Codec::H264,
            width: W as u32,
            height: H as u32,
            frame_rate_num: 30,
            frame_rate_den: 1,
            bitrate_bps: 8_000_000,
            ..Default::default()
        })
        .unwrap();
    let mut out = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    for n in 0..count {
        let mut input = VideoEncoderInput {
            frame: pattern(n),
            key_frame: n == 0,
        };
        loop {
            assert!(Instant::now() < deadline);
            match encoder.submit(input) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => {
                    input = back;
                    if let Some(Event::Output(c)) = encoder.poll() {
                        out.push(c);
                    }
                }
                Err(SubmitError::Failed(e, _)) => panic!("{e}"),
            }
        }
    }
    let id = encoder.flush().unwrap();
    while Instant::now() < deadline {
        match encoder.poll() {
            Some(Event::Output(c)) => out.push(c),
            Some(Event::Flushed(got)) if got == id => break,
            Some(Event::Error(e)) => panic!("{e}"),
            _ => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    out
}

fn decode(backend: &NvidiaBackend, chunks: &[Chunk], output: OutputPreference) -> Vec<VideoFrame> {
    let mut decoder = backend
        .open_video_decoder(VideoDecoderConfig {
            codec: Codec::H264,
            width: W as u32,
            height: H as u32,
            output,
            ..Default::default()
        })
        .unwrap();
    let mut frames = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    for chunk in chunks {
        let mut input = chunk.clone();
        loop {
            assert!(Instant::now() < deadline);
            match decoder.submit(input) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => {
                    input = back;
                    if let Some(Event::Output(f)) = decoder.poll() {
                        frames.push(f);
                    }
                }
                Err(SubmitError::Failed(e, _)) => panic!("{e}"),
            }
        }
    }
    let id = decoder.flush().unwrap();
    while Instant::now() < deadline {
        match decoder.poll() {
            Some(Event::Output(f)) => frames.push(f),
            Some(Event::Flushed(got)) if got == id => break,
            Some(Event::Error(e)) => panic!("{e}"),
            _ => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    frames
}

fn device(bus: &str) -> (wgpu::Device, wgpu::Queue) {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
    let adapter = adapters
        .into_iter()
        .find(|a| a.get_info().device_pci_bus_id == bus)
        .expect("Vulkan adapter for HWMEDIA_VULKAN_PCI");
    let features = wgpu::Features::TEXTURE_FORMAT_NV12
        | wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF
        | wgpu::Features::VULKAN_EXTERNAL_MEMORY_FD;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: features,
        ..Default::default()
    }))
    .unwrap()
}

fn copy_back(frame: &VideoFrame) -> Vec<u8> {
    let FrameData::Native(native) = &frame.data else {
        panic!("native frame expected");
    };
    let cuda = native.cuda().expect("cuda frame");
    let mut out = Vec::new();
    for (index, plane) in cuda.planes.iter().enumerate() {
        let mut host = vec![0u8; plane.width_bytes * plane.rows];
        let copy = CUDA_MEMCPY2D {
            srcXInBytes: 0,
            srcY: 0,
            srcMemoryType: CUmemorytype::CU_MEMORYTYPE_DEVICE,
            srcHost: std::ptr::null(),
            srcDevice: cuda.plane_ptr(index).unwrap(),
            srcArray: std::ptr::null_mut(),
            srcPitch: cuda.pitch,
            dstXInBytes: 0,
            dstY: 0,
            dstMemoryType: CUmemorytype::CU_MEMORYTYPE_HOST,
            dstHost: host.as_mut_ptr().cast(),
            dstDevice: 0,
            dstArray: std::ptr::null_mut(),
            dstPitch: plane.width_bytes,
            WidthInBytes: plane.width_bytes,
            Height: plane.rows,
        };
        assert_eq!(unsafe { cuMemcpy2D_v2(&copy) }, CUresult::CUDA_SUCCESS);
        out.extend_from_slice(&host);
    }
    out
}

#[test]
fn cuda_frame_dmabuf_is_exported_and_vulkan_import_is_decided_by_the_driver() {
    if std::env::var_os("HWMEDIA_GPU_TESTS").is_none() {
        println!("skipped: set HWMEDIA_GPU_TESTS=1 and HWMEDIA_VULKAN_PCI, run under gpu-run 1");
        return;
    }
    watchdog();
    let bus = std::env::var("HWMEDIA_VULKAN_PCI").expect("HWMEDIA_VULKAN_PCI");
    let backend = NvidiaBackend::probe_ordinal(0).expect("NVDEC on GPU1");
    let chunks = encode(&backend, 3);
    let native = decode(&backend, &chunks, OutputPreference::Native);
    assert_eq!(native.len(), 3);
    let (device, queue) = device(&bus);
    let wgpu_identity = hwmedia::wgpu_import::device_identity(&device).expect("Vulkan identity");
    println!("wgpu device {wgpu_identity}");
    for entry in &backend.capabilities().entries {
        let id = entry.device.as_ref().expect("entry names its device");
        assert!(id.same_device(&wgpu_identity), "{id} vs {wgpu_identity}");
    }
    for frame in &native {
        let FrameData::Native(n) = &frame.data else {
            panic!("native frame expected");
        };
        let id = n.device.as_ref().expect("frame names its device");
        assert!(id.same_device(&wgpu_identity), "{id} vs {wgpu_identity}");
    }
    let target = hwmedia::DeviceTarget::from_pci_bus_id(&bus);
    assert!(NvidiaBackend::probe_device(&target).is_ok());
    let other = hwmedia::DeviceTarget::from_uuid([9; 16]);
    assert!(NvidiaBackend::probe_device(&other).is_err());
    for frame in &native {
        let device_bytes = copy_back(frame);
        let exported = backend
            .export_dma_buf(frame)
            .expect("the driver exports a DMABuf for the decoded surface");
        let FrameData::Native(n) = &exported.data else {
            panic!("native frame expected");
        };
        assert_eq!(n.kind, NativeKind::DmaBuf);
        println!(
            "exported fourcc {:#x} modifier {:#x} planes {:?}",
            n.drm_fourcc, n.drm_modifier, n.dma_planes
        );
        match import_to_wgpu(&device, &exported) {
            Ok(imported) => {
                let planes = read_frame(&device, &queue, &imported).unwrap();
                let got: Vec<u8> = planes.into_iter().flat_map(|p| p.data).collect();
                assert_eq!(
                    got, device_bytes,
                    "wgpu readback differs from the device copy"
                );
                println!("imported into wgpu, {} bytes identical", got.len());
            }
            Err(e) => {
                println!("import refused: {e}");
                assert_eq!(e.kind, ErrorKind::Unsupported);
                assert!(
                    e.message.contains("lists no memory type"),
                    "refusal must name the Vulkan memory type query: {}",
                    e.message
                );
            }
        }
    }
}

#[test]
fn only_nv12_cuda_frames_export() {
    let Some(_) = std::env::var_os("HWMEDIA_GPU_TESTS") else {
        return;
    };
    watchdog();
    let backend = NvidiaBackend::probe_ordinal(0).expect("NVDEC on GPU1");
    let err = backend
        .export_dma_buf(&pattern(0))
        .expect_err("a CPU frame has no export");
    assert_eq!(err.kind, ErrorKind::Unsupported);
}
