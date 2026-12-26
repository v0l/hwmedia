#![cfg(all(feature = "wgpu", target_os = "linux", target_pointer_width = "64"))]

use std::time::{Duration, Instant};

use hwmedia::wgpu_import::{read_frame, ImportedFrame};
use hwmedia::{
    import_to_wgpu, Backend, Chunk, Codec, ErrorKind, Event, FrameData, NativeFrame, NativeKind,
    OutputPreference, PixelFormat, Plane, VideoDecoderConfig, VideoEncoderConfig,
    VideoEncoderInput, VideoFrame,
};
use hwmedia::{NvidiaBackend, VaapiBackend};

const W: usize = 320;
const H: usize = 240;

fn pattern(shift: usize) -> VideoFrame {
    let mut data = vec![128u8; W * H * 3 / 2];
    for y in 0..H {
        for x in 0..W {
            data[y * W + x] = (((x + shift * 4) * 3 + y * 2) % 200 + 20) as u8;
        }
    }
    VideoFrame {
        width: W as u32,
        height: H as u32,
        pts_us: shift as i64 * 1000,
        duration_us: None,
        color: Default::default(),
        hdr: None,
        data: FrameData::Cpu {
            format: PixelFormat::Nv12,
            planes: vec![Plane { data, stride: W }],
        },
    }
}

fn pattern_p010(shift: usize) -> VideoFrame {
    let luma_samples = W * H;
    let chroma_samples = 2 * W.div_ceil(2) * H.div_ceil(2);
    let mut data = Vec::with_capacity(2 * (luma_samples + chroma_samples));
    let mut samples = Vec::with_capacity(luma_samples + chroma_samples);
    for y in 0..H {
        for x in 0..W {
            samples.push((((x + shift * 4) * 3 + y * 2) % 900 + 100) as u16);
        }
    }
    let chroma_row = W.div_ceil(2);
    for y in 0..H.div_ceil(2) {
        for x in 0..chroma_row {
            samples.push(((x * 5 + y * 7 + shift) % 900 + 100) as u16);
            samples.push(((x * 11 + y * 3 + shift) % 900 + 100) as u16);
        }
    }
    for sample in samples {
        let value = sample << 6;
        data.extend_from_slice(&value.to_le_bytes());
    }
    VideoFrame {
        width: W as u32,
        height: H as u32,
        pts_us: shift as i64 * 1000,
        duration_us: None,
        color: Default::default(),
        hdr: None,
        data: FrameData::Cpu {
            format: PixelFormat::P010,
            planes: vec![Plane {
                data,
                stride: W * 2,
            }],
        },
    }
}

fn encode(count: usize) -> Vec<Chunk> {
    let backend = NvidiaBackend::probe().expect("NVENC on GPU1");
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
    for n in 0..count {
        assert!(encoder
            .submit(VideoEncoderInput {
                frame: pattern(n),
                key_frame: n == 0,
            })
            .is_ok());
        while let Some(e) = encoder.poll() {
            if let Event::Output(c) = e {
                out.push(c);
            }
        }
    }
    let id = encoder.flush().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        match encoder.poll() {
            Some(Event::Output(c)) => out.push(c),
            Some(Event::Flushed(got)) if got == id => break,
            Some(Event::Error(e)) => panic!("{e}"),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    out
}

fn decode(
    backend: &VaapiBackend,
    chunks: Vec<Chunk>,
    output: OutputPreference,
) -> (Vec<VideoFrame>, Box<hwmedia::VideoDecoder>) {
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
    for chunk in chunks {
        if let Err(e) = decoder.submit(chunk) {
            panic!("submit: {e:?}");
        }
    }
    let id = decoder.flush().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        match decoder.poll() {
            Some(Event::Output(f)) => frames.push(f),
            Some(Event::Flushed(got)) if got == id => break,
            Some(Event::Error(e)) => panic!("{e}"),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    (frames, decoder)
}

fn device(bus: &str) -> Option<(wgpu::Device, wgpu::Queue, wgpu::AdapterInfo)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
    let adapter = adapters
        .into_iter()
        .find(|a| a.get_info().device_pci_bus_id == bus)?;
    let info = adapter.get_info();
    let features = wgpu::Features::TEXTURE_FORMAT_NV12
        | wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF
        | wgpu::Features::VULKAN_EXTERNAL_MEMORY_FD
        | wgpu::Features::TEXTURE_FORMAT_16BIT_NORM;
    if !adapter.features().contains(features) {
        panic!("{} lacks the DMABuf import features", info.name);
    }
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: features,
        ..Default::default()
    }))
    .unwrap();
    Some((device, queue, info))
}

fn bus() -> Option<String> {
    if std::env::var_os("HWMEDIA_GPU_TESTS").is_none() {
        println!("skipped: set HWMEDIA_GPU_TESTS=1 and HWMEDIA_VULKAN_PCI=0000:21:00.0, run under gpu-run 1");
        return None;
    }
    Some(std::env::var("HWMEDIA_VULKAN_PCI").expect(
        "HWMEDIA_VULKAN_PCI names the bus id of the GPU under test, run as: HWMEDIA_GPU_TESTS=1 HWMEDIA_VULKAN_PCI=0000:21:00.0 NVD_GPU=0 gpu-run 1 -- <test binary>",
    ))
}

static GPU: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    GPU.lock().unwrap_or_else(|e| e.into_inner())
}

fn flatten(frame: &ImportedFrame, device: &wgpu::Device, queue: &wgpu::Queue) -> Vec<u8> {
    read_frame(device, queue, frame)
        .unwrap()
        .into_iter()
        .flat_map(|p| p.data)
        .collect()
}

fn cpu_bytes(frame: &VideoFrame) -> Vec<u8> {
    let FrameData::Cpu { planes, .. } = &frame.data else {
        panic!("cpu frame expected")
    };
    planes[0].data.clone()
}

#[path = "support/dmabuf_export.rs"]
mod dmabuf_export;

#[test]
fn vaapi_dmabuf_is_imported_or_refused_by_modifier() {
    let _serial = serial();
    if std::env::var_os("HWMEDIA_GPU_TESTS").is_none() {
        return;
    }
    let Some(bus) = bus() else { return };
    let dir = std::env::temp_dir().join(format!("hwmedia-vaapi-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let file = dir.join("chunks");
    let mut packed = Vec::new();
    for chunk in encode(2) {
        packed.extend_from_slice(&(chunk.data.len() as u32).to_le_bytes());
        packed.extend_from_slice(&chunk.pts_us.to_le_bytes());
        packed.push(u8::from(chunk.key));
        packed.extend_from_slice(&chunk.data);
    }
    std::fs::write(&file, packed).expect("write chunks");
    let render_index = std::fs::read_link(format!("/dev/dri/by-path/pci-{bus}-render"))
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .and_then(|n| {
            n.strip_prefix("renderD")
                .and_then(|d| d.parse::<u32>().ok())
        })
        .map(|d| d - 128)
        .expect("render node of HWMEDIA_VULKAN_PCI");
    let mut child = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "vaapi_dmabuf_child",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("NVD_GPU", render_index.to_string())
        .env("HWMEDIA_VAAPI_CHILD", &file)
        .env_remove("CUDA_VISIBLE_DEVICES")
        .spawn()
        .expect("spawn the VA-API child");
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = child.try_wait().expect("child status") {
            break status;
        }
        if Instant::now() > deadline {
            let pid = child.id();
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_dir_all(&dir);
            diagnostics();
            panic!("VA-API child {pid} made no progress for 60 s, most likely blocked in vaSyncSurface, killed");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let _ = std::fs::remove_dir_all(&dir);
    if !status.success() {
        diagnostics();
        panic!("VA-API child failed: {status}");
    }
}

fn diagnostics() {
    for name in [
        "CUDA_VISIBLE_DEVICES",
        "NVD_GPU",
        "HWMEDIA_VULKAN_PCI",
        "HWMEDIA_NVIDIA_ORDINAL",
    ] {
        eprintln!("{name}={:?}", std::env::var(name).ok());
    }
    let driver = std::process::Command::new("nvidia-smi")
        .args(["--query-gpu=driver_version", "--format=csv,noheader"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    eprintln!("driver_version={driver:?}");
    eprintln!("libva driver: nvidia-vaapi-driver, see the libva info lines above");
}

fn unpack_chunks(bytes: &[u8]) -> Vec<Chunk> {
    let mut at = 0;
    let mut out = Vec::new();
    while at < bytes.len() {
        let len = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        let pts = i64::from_le_bytes(bytes[at + 4..at + 12].try_into().unwrap());
        let key = bytes[at + 12] != 0;
        out.push(Chunk::new(bytes[at + 13..at + 13 + len].to_vec(), pts, key));
        at += 13 + len;
    }
    out
}

#[test]
fn vaapi_dmabuf_child() {
    let Some(file) = std::env::var_os("HWMEDIA_VAAPI_CHILD") else {
        return;
    };
    let chunks = unpack_chunks(&std::fs::read(file).expect("chunks"));
    vaapi_dmabuf_body(chunks);
}

fn vaapi_dmabuf_body(chunks: Vec<Chunk>) {
    let Some(bus) = bus() else { return };
    let node = format!("/dev/dri/by-path/pci-{bus}-render");
    let backend = VaapiBackend::probe_node(&node);
    assert!(
        !backend.capabilities().entries.is_empty(),
        "{node}: {}",
        backend.status()
    );
    let (device, queue, info) = device(&bus).expect("GPU1 Vulkan adapter");
    println!("adapter {} {}", info.name, info.device_pci_bus_id);
    let (reference, _reference_decoder) = decode(
        &backend,
        chunks.clone(),
        OutputPreference::Cpu(PixelFormat::Nv12),
    );
    let (native, _native_decoder) = decode(&backend, chunks, OutputPreference::Native);
    assert_eq!(reference.len(), 2);
    assert_eq!(native.len(), 2);
    for (want, got) in reference.iter().zip(&native) {
        let FrameData::Native(n) = &got.data else {
            panic!("native frame expected")
        };
        println!(
            "vaapi dmabuf fourcc {:#x} modifier {:#x} planes {:?}",
            n.drm_fourcc, n.drm_modifier, n.dma_planes
        );
        match import_to_wgpu(&device, got) {
            Ok(imported) => {
                println!("vaapi frame imported, comparing pixels");
                assert_eq!(flatten(&imported, &device, &queue), cpu_bytes(want));
            }
            Err(e) => {
                println!("vaapi frame refused: {e}");
                assert_eq!(e.kind, ErrorKind::Unsupported);
                assert!(e.message.contains("modifier"), "{}", e.message);
            }
        }
    }
}

#[test]
fn exported_dmabuf_imports_into_vulkan_and_reads_back_the_generated_pattern() {
    let _serial = serial();
    let Some(bus) = bus() else { return };
    let (device, queue, _) = device(&bus).expect("GPU1 Vulkan adapter");
    let exporter = dmabuf_export::Exporter::new(&bus);
    let modifiers = exporter.common_modifiers();
    assert!(!modifiers.is_empty(), "no shared NV12 plane modifier");
    for modifier in modifiers {
        let source = pattern(1);
        let nv12 = cpu_bytes(&source);
        let native = exporter.export_nv12(W as u32, H as u32, &nv12, modifier);
        let frame = VideoFrame {
            data: FrameData::Native(native),
            ..source
        };
        let imported = import_to_wgpu(&device, &frame).expect("import");
        let planes = read_frame(&device, &queue, &imported).unwrap();
        assert_eq!(planes.len(), 2);
        assert_eq!(
            planes[0].data,
            nv12[..W * H],
            "luma, modifier {modifier:#x}"
        );
        assert_eq!(
            planes[1].data,
            nv12[W * H..],
            "chroma, modifier {modifier:#x}"
        );
        println!("modifier {modifier:#x}: luma and chroma match the generated pattern");
    }
}

#[test]
fn imported_dmabuf_texture_outlives_its_frame_and_exporter_handle() {
    let _serial = serial();
    let Some(bus) = bus() else { return };
    let (device, queue, _) = device(&bus).expect("GPU1 Vulkan adapter");
    let exporter = dmabuf_export::Exporter::new(&bus);
    let modifier = exporter.common_modifiers()[0];
    let source = pattern(2);
    let nv12 = cpu_bytes(&source);
    let native = exporter.export_nv12(W as u32, H as u32, &nv12, modifier);
    let frame = VideoFrame {
        data: FrameData::Native(native),
        ..source
    };
    let imported = import_to_wgpu(&device, &frame).expect("import");
    drop(frame);
    drop(exporter);
    let planes = read_frame(&device, &queue, &imported).unwrap();
    assert_eq!(planes[0].data, nv12[..W * H]);
    assert_eq!(planes[1].data, nv12[W * H..]);
}

#[test]
fn p010_dmabuf_imports_into_vulkan_and_reads_back_the_generated_pattern() {
    let _serial = serial();
    let Some(bus) = bus() else { return };
    let (device, queue, _) = device(&bus).expect("GPU1 Vulkan adapter");
    let exporter = dmabuf_export::Exporter::new(&bus);
    let modifiers = exporter.common_p010_modifiers();
    if modifiers.is_empty() {
        println!("skipped: no shared P010 plane modifier on this device");
        return;
    }
    let source = pattern_p010(1);
    let p010 = cpu_bytes(&source);
    let luma = W * H * 2;
    for modifier in modifiers {
        let native = exporter.export_p010(W as u32, H as u32, &p010, modifier);
        let frame = VideoFrame {
            data: FrameData::Native(native),
            ..source.clone()
        };
        let imported = import_to_wgpu(&device, &frame).expect("import");
        assert_eq!(imported.format, PixelFormat::P010);
        assert_eq!(imported.planes.len(), 2);
        assert_eq!(imported.planes[0].format, wgpu::TextureFormat::R16Unorm);
        assert_eq!(imported.planes[1].format, wgpu::TextureFormat::Rg16Unorm);
        let planes = read_frame(&device, &queue, &imported).unwrap();
        assert_eq!(planes[0].data, p010[..luma], "luma, modifier {modifier:#x}");
        assert_eq!(
            planes[1].data,
            p010[luma..],
            "chroma, modifier {modifier:#x}"
        );
        println!("modifier {modifier:#x}: P010 luma and chroma match the generated pattern");
    }
}

#[test]
fn a_device_without_16_bit_norm_refuses_a_p010_dmabuf() {
    let _serial = serial();
    let Some(bus) = bus() else { return };
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN))
        .into_iter()
        .find(|a| a.get_info().device_pci_bus_id == bus)
        .expect("GPU1 Vulkan adapter");
    let features =
        wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF | wgpu::Features::VULKAN_EXTERNAL_MEMORY_FD;
    let (plain, _) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: features,
        ..Default::default()
    }))
    .unwrap();
    let frame = VideoFrame {
        data: FrameData::Native(NativeFrame {
            kind: NativeKind::DmaBuf,
            handle: 0,
            drm_fourcc: u32::from_le_bytes(*b"P010"),
            drm_modifier: 0,
            device: None,
            dma_planes: Vec::new(),
            owner: None,
        }),
        ..pattern_p010(0)
    };
    let e = import_to_wgpu(&plain, &frame).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unsupported);
    assert!(
        e.message.contains("TEXTURE_FORMAT_16BIT_NORM"),
        "{}",
        e.message
    );
}

#[test]
fn a_p010_dmabuf_without_two_planes_is_refused() {
    let _serial = serial();
    let Some(bus) = bus() else { return };
    let (device, _queue, _) = device(&bus).expect("GPU1 Vulkan adapter");
    let frame = VideoFrame {
        data: FrameData::Native(NativeFrame {
            kind: NativeKind::DmaBuf,
            handle: 0,
            drm_fourcc: u32::from_le_bytes(*b"P010"),
            drm_modifier: 0,
            device: None,
            dma_planes: Vec::new(),
            owner: None,
        }),
        ..pattern_p010(0)
    };
    let e = import_to_wgpu(&device, &frame).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unsupported);
    assert!(e.message.contains("two planes"), "{}", e.message);
}

#[test]
fn refusals_are_unsupported_errors() {
    let _serial = serial();
    let Some(bus) = bus() else { return };
    let (device, _queue, _) = device(&bus).expect("GPU1 Vulkan adapter");
    let cpu = pattern(0);
    let e = import_to_wgpu(&device, &cpu).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unsupported);

    let template = NativeFrame {
        kind: NativeKind::DmaBuf,
        handle: 0,
        drm_fourcc: 0x3231_564e,
        drm_modifier: 0,
        device: None,
        dma_planes: Vec::new(),
        owner: None,
    };
    let wrap = |native: NativeFrame| VideoFrame {
        data: FrameData::Native(native),
        ..pattern(0)
    };
    let wrong_format = NativeFrame {
        drm_fourcc: u32::from_le_bytes(*b"AR24"),
        ..template.clone()
    };
    assert_eq!(
        import_to_wgpu(&device, &wrap(wrong_format))
            .unwrap_err()
            .kind,
        ErrorKind::Unsupported
    );
    assert_eq!(
        import_to_wgpu(&device, &wrap(template.clone()))
            .unwrap_err()
            .kind,
        ErrorKind::Unsupported
    );
    for kind in [
        NativeKind::IoSurface,
        NativeKind::CvPixelBuffer,
        NativeKind::AHardwareBuffer,
        NativeKind::D3d11SharedHandle,
        NativeKind::BrowserVideoFrame,
    ] {
        let foreign = NativeFrame {
            kind,
            ..template.clone()
        };
        let e = import_to_wgpu(&device, &wrap(foreign)).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Unsupported, "{kind:?}");
    }
}

#[test]
fn readback_returns_the_texels_written_to_an_ordinary_texture() {
    let _serial = serial();
    let Some(bus) = bus() else { return };
    let (device, queue, _) = device(&bus).expect("GPU1 Vulkan adapter");
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: 37,
            height: 5,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let texels: Vec<u8> = (0..37 * 5).map(|i| (i * 7 % 251) as u8).collect();
    queue.write_texture(
        texture.as_image_copy(),
        &texels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(37),
            rows_per_image: Some(5),
        },
        wgpu::Extent3d {
            width: 37,
            height: 5,
            depth_or_array_layers: 1,
        },
    );
    let view = texture.create_view(&Default::default());
    let plane = hwmedia::wgpu_import::ImportedPlane {
        texture,
        view,
        aspect: wgpu::TextureAspect::All,
        format: wgpu::TextureFormat::R8Unorm,
        width: 37,
        height: 5,
    };
    let read = hwmedia::wgpu_import::read_plane(&device, &queue, &plane).unwrap();
    assert_eq!(read.data, texels);
}

#[test]
fn a_device_without_the_import_features_is_refused() {
    let _serial = serial();
    let Some(bus) = bus() else { return };
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN))
        .into_iter()
        .find(|a| a.get_info().device_pci_bus_id == bus)
        .expect("GPU1 Vulkan adapter");
    let (plain, _) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let frame = VideoFrame {
        data: FrameData::Native(NativeFrame {
            kind: NativeKind::DmaBuf,
            handle: 0,
            drm_fourcc: 0x3231_564e,
            drm_modifier: 0,
            device: None,
            dma_planes: Vec::new(),
            owner: None,
        }),
        ..pattern(0)
    };
    let e = import_to_wgpu(&plain, &frame).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unsupported);
    assert!(e.message.contains("features"), "{}", e.message);
}
