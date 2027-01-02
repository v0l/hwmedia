#![cfg(all(feature = "wgpu", target_os = "windows"))]

use std::sync::Arc;
use std::time::{Duration, Instant};

use hwmedia::wgpu_import::read_frame;
use hwmedia::{
    import_to_wgpu, Chunk, Codec, ErrorKind, Event, FrameData, NativeFrame, NativeKind,
    OutputPreference, PixelFormat, Plane, RateControl, VideoDecoderConfig, VideoEncoderConfig,
    VideoEncoderInput, VideoFrame,
};
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE, LUID};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11Texture2D, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_RESOURCE_MISC_SHARED, D3D11_RESOURCE_MISC_SHARED_NTHANDLE, D3D11_SDK_VERSION,
    D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_NV12, DXGI_FORMAT_P010, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4, IDXGIResource1, DXGI_SHARED_RESOURCE_READ,
    DXGI_SHARED_RESOURCE_WRITE,
};

#[allow(dead_code)]
#[path = "support/windows_hardware.rs"]
mod windows_hardware;

#[path = "support/streams.rs"]
mod streams;

const W: usize = 320;
const H: usize = 240;

fn luma(x: usize, y: usize) -> u8 {
    ((x * 3 + y * 2) % 200 + 20) as u8
}

fn chroma(x: usize, y: usize) -> u8 {
    ((x * 5 + y * 7) % 200 + 30) as u8
}

fn pattern() -> Vec<u8> {
    let mut data = vec![0u8; W * H * 3 / 2];
    for y in 0..H {
        for x in 0..W {
            data[y * W + x] = luma(x, y);
        }
    }
    for y in 0..H / 2 {
        for x in 0..W {
            data[W * H + y * W + x] = chroma(x, y);
        }
    }
    data
}

struct NtHandle {
    _texture: ID3D11Texture2D,
    handle: HANDLE,
}

unsafe impl Send for NtHandle {}
unsafe impl Sync for NtHandle {}

impl Drop for NtHandle {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.handle) };
    }
}

fn d3d11_device(luid: u64) -> ID3D11Device {
    let factory: IDXGIFactory4 = unsafe { CreateDXGIFactory1() }.expect("DXGI factory");
    let adapter: IDXGIAdapter = unsafe {
        factory.EnumAdapterByLuid(LUID {
            LowPart: luid as u32,
            HighPart: (luid >> 32) as i32,
        })
    }
    .expect("the wgpu adapter by luid");
    let mut device = None;
    unsafe {
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
    }
    .expect("D3D11 device");
    device.expect("device")
}

fn shared_nv12(device: &ID3D11Device, data: &[u8], nt: bool) -> NativeFrame {
    shared_texture(device, DXGI_FORMAT_NV12, (W, H), W, data, nt)
}

fn shared_texture(
    device: &ID3D11Device,
    format: DXGI_FORMAT,
    (width, height): (usize, usize),
    pitch: usize,
    data: &[u8],
    nt: bool,
) -> NativeFrame {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width as u32,
        Height: height as u32,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: 0,
        CPUAccessFlags: 0,
        MiscFlags: if nt {
            (D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0 | D3D11_RESOURCE_MISC_SHARED.0) as u32
        } else {
            D3D11_RESOURCE_MISC_SHARED.0 as u32
        },
    };
    let init = D3D11_SUBRESOURCE_DATA {
        pSysMem: data.as_ptr() as *const _,
        SysMemPitch: pitch as u32,
        SysMemSlicePitch: 0,
    };
    let mut texture = None;
    unsafe { device.CreateTexture2D(&desc, Some(&init), Some(&mut texture)) }
        .expect("shared texture");
    let texture = texture.expect("texture");
    let resource: windows::Win32::Graphics::Dxgi::IDXGIResource = texture.cast().unwrap();
    let handle = if nt {
        let resource1: IDXGIResource1 = texture.cast().unwrap();
        unsafe {
            resource1.CreateSharedHandle(
                None,
                (DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE).0,
                PCWSTR::null(),
            )
        }
        .expect("NT handle")
    } else {
        unsafe { resource.GetSharedHandle() }.expect("legacy handle")
    };
    let context = unsafe { device.GetImmediateContext() }.expect("context");
    unsafe { context.Flush() };
    NativeFrame {
        kind: NativeKind::D3d11SharedHandle,
        handle: handle.0 as usize,
        drm_fourcc: 0,
        drm_modifier: 0,
        device: None,
        dma_planes: Vec::new(),
        owner: Some(Arc::new(NtHandle {
            _texture: texture,
            handle: if nt { handle } else { HANDLE::default() },
        })),
    }
}

fn frame_of(native: NativeFrame) -> VideoFrame {
    VideoFrame {
        width: W as u32,
        height: H as u32,
        pts_us: 0,
        duration_us: None,
        color: Default::default(),
        hdr: None,
        data: FrameData::Native(native),
    }
}

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    luid: u64,
}

fn open(test: &str, backend: wgpu::Backend, want_luid: Option<u64>) -> Option<Gpu> {
    open_with(
        test,
        backend,
        want_luid,
        wgpu::Features::TEXTURE_FORMAT_NV12,
    )
}

fn open_with(
    test: &str,
    backend: wgpu::Backend,
    want_luid: Option<u64>,
    mut features: wgpu::Features,
) -> Option<Gpu> {
    let (adapter, luid) = match windows_hardware::hardware(backend, want_luid) {
        Ok(found) => found,
        Err(reason) => {
            windows_hardware::report_skip(test, &reason);
            return None;
        }
    };
    println!(
        "{backend:?} adapter {} luid {luid:#x}",
        adapter.get_info().name
    );
    if backend == wgpu::Backend::Vulkan {
        features |= wgpu::Features::VULKAN_EXTERNAL_MEMORY_WIN32;
    }
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: features,
        ..Default::default()
    }))
    .expect("device");
    Some(Gpu {
        device,
        queue,
        luid,
    })
}

fn media_foundation_device(test: &str, backend: wgpu::Backend) -> Option<Gpu> {
    match windows_hardware::media_foundation(&Codec::H264) {
        Ok(luid) => open(test, backend, luid),
        Err(reason) => {
            windows_hardware::report_skip(test, &reason);
            None
        }
    }
}

fn nt_shared_nv12_imports_and_reads_back_the_pattern(backend: wgpu::Backend) {
    let Some(Gpu {
        device,
        queue,
        luid,
    }) = open(
        "nt_shared_nv12_imports_and_reads_back_the_pattern",
        backend,
        None,
    )
    else {
        return;
    };
    let d3d11 = d3d11_device(luid);
    let source = pattern();
    let imported =
        import_to_wgpu(&device, &frame_of(shared_nv12(&d3d11, &source, true))).expect("import");
    assert_eq!(imported.format, PixelFormat::Nv12);
    let planes = read_frame(&device, &queue, &imported).expect("read back");
    assert_eq!(planes.len(), 2);
    assert_eq!(planes[0].data, source[..W * H], "luma");
    assert_eq!(planes[1].data, source[W * H..], "chroma");
}

fn device_reports_its_luid_and_a_frame_from_another_adapter_is_refused(backend: wgpu::Backend) {
    let Some(Gpu {
        device,
        queue,
        luid: adapter_luid,
    }) = open(
        "device_reports_its_luid_and_a_frame_from_another_adapter_is_refused",
        backend,
        None,
    )
    else {
        return;
    };
    let identity = hwmedia::wgpu_import::device_identity(&device).expect("device identity");
    let luid = identity.luid.expect("adapter luid");
    assert_eq!(luid, adapter_luid);
    println!("importing device {identity}");
    let d3d11 = d3d11_device(luid);
    let source = pattern();
    let make = |id: Option<hwmedia::DeviceIdentity>| {
        let mut native = shared_nv12(&d3d11, &source, true);
        native.device = id;
        frame_of(native)
    };
    let imported = import_to_wgpu(&device, &make(None)).expect("unknown device is not checked");
    assert_eq!(
        read_frame(&device, &queue, &imported).unwrap()[0].data,
        source[..W * H]
    );
    let same = make(Some(hwmedia::DeviceIdentity {
        luid: Some(luid),
        ..Default::default()
    }));
    import_to_wgpu(&device, &same).expect("the same adapter");
    let other = luid ^ 0xdead;
    let foreign = make(Some(hwmedia::DeviceIdentity {
        luid: Some(other),
        ..Default::default()
    }));
    let error = import_to_wgpu(&device, &foreign).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unsupported);
    assert!(
        error.message.contains(&format!("{luid:#x}")),
        "{}",
        error.message
    );
    assert!(
        error.message.contains(&format!("{other:#x}")),
        "{}",
        error.message
    );
}

fn legacy_shared_handles_are_imported_with_exact_pixels_or_refused(backend: wgpu::Backend) {
    let Some(Gpu {
        device,
        queue,
        luid,
    }) = open(
        "legacy_shared_handles_are_imported_with_exact_pixels_or_refused",
        backend,
        None,
    )
    else {
        return;
    };
    let d3d11 = d3d11_device(luid);
    let source = pattern();
    let native = shared_nv12(&d3d11, &source, false);
    match import_to_wgpu(&device, &frame_of(native)) {
        Ok(imported) => {
            println!("legacy handle imported, comparing pixels");
            let planes = read_frame(&device, &queue, &imported).expect("read back");
            assert_eq!(planes[0].data, source[..W * H], "luma");
            assert_eq!(planes[1].data, source[W * H..], "chroma");
        }
        Err(e) => {
            println!("legacy handle refused: {e}");
            assert_eq!(e.kind, ErrorKind::Unsupported);
        }
    }
}

fn nt_shared_p010_imports_and_reads_back_the_pattern(backend: wgpu::Backend) {
    let test = "nt_shared_p010_imports_and_reads_back_the_pattern";
    let Some(Gpu {
        device,
        queue,
        luid,
    }) = open_with(
        test,
        backend,
        None,
        wgpu::Features::TEXTURE_FORMAT_P010 | wgpu::Features::TEXTURE_FORMAT_16BIT_NORM,
    )
    else {
        return;
    };
    let d3d11 = d3d11_device(luid);
    let source: Vec<u8> = pattern()
        .into_iter()
        .flat_map(|byte| (u16::from(byte) << 8).to_le_bytes())
        .collect();
    let native = shared_texture(&d3d11, DXGI_FORMAT_P010, (W, H), W * 2, &source, true);
    let imported = import_to_wgpu(&device, &frame_of(native)).expect("import");
    assert_eq!(imported.format, PixelFormat::P010);
    let planes = read_frame(&device, &queue, &imported).expect("read back");
    assert_eq!(planes.len(), 2);
    assert_eq!(planes[0].data, source[..W * H * 2], "luma");
    assert_eq!(planes[1].data, source[W * H * 2..], "chroma");
}

fn frames_of_every_size_import_with_exact_planes(backend: wgpu::Backend) {
    let test = "frames_of_every_size_import_with_exact_planes";
    let Some(Gpu {
        device,
        queue,
        luid,
    }) = open_with(
        test,
        backend,
        None,
        wgpu::Features::TEXTURE_FORMAT_NV12
            | wgpu::Features::TEXTURE_FORMAT_P010
            | wgpu::Features::TEXTURE_FORMAT_16BIT_NORM,
    )
    else {
        return;
    };
    let d3d11 = d3d11_device(luid);
    for (w, h) in [
        (64, 64),
        (256, 256),
        (320, 240),
        (640, 360),
        (1280, 720),
        (1920, 1080),
        (1920, 1088),
        (3840, 2160),
    ] {
        for (format, bytes) in [(DXGI_FORMAT_NV12, 1), (DXGI_FORMAT_P010, 2)] {
            let source: Vec<u8> = (0..w * h * 3 / 2 * bytes)
                .map(|i| (i % 251) as u8)
                .collect();
            let native = shared_texture(&d3d11, format, (w, h), w * bytes, &source, true);
            let frame = VideoFrame {
                width: w as u32,
                height: h as u32,
                ..frame_of(native)
            };
            let imported = import_to_wgpu(&device, &frame).expect("import");
            let planes = read_frame(&device, &queue, &imported).expect("read back");
            let luma = w * h * bytes;
            assert!(planes[0].data == source[..luma], "{w}x{h} x{bytes} luma");
            assert!(planes[1].data == source[luma..], "{w}x{h} x{bytes} chroma");
        }
    }
}

fn a_device_without_the_needed_features_is_refused_by_name(backend: wgpu::Backend) {
    let test = "a_device_without_the_needed_features_is_refused_by_name";
    let Ok((adapter, luid)) = windows_hardware::hardware(backend, None) else {
        windows_hardware::report_skip(test, "no hardware adapter");
        return;
    };
    let (device, _queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("device");
    let d3d11 = d3d11_device(luid);
    let native = shared_nv12(&d3d11, &pattern(), true);
    let error = import_to_wgpu(&device, &frame_of(native)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unsupported);
    let feature = if backend == wgpu::Backend::Vulkan {
        "VULKAN_EXTERNAL_MEMORY_WIN32"
    } else {
        "TEXTURE_FORMAT_NV12"
    };
    assert!(error.message.contains(feature), "{}", error.message);
}

fn frames_that_cannot_be_imported_are_refused(backend: wgpu::Backend) {
    let Some(adapter) = windows_hardware::adapters(backend).into_iter().next() else {
        windows_hardware::report_skip("frames_that_cannot_be_imported_are_refused", "no adapter");
        return;
    };
    println!("adapter {:?}", adapter.get_info());
    let (device, _queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("device");
    let cpu = VideoFrame {
        data: FrameData::Cpu {
            format: PixelFormat::Nv12,
            planes: vec![Plane {
                data: pattern(),
                stride: W,
            }],
        },
        ..frame_of(NativeFrame {
            kind: NativeKind::D3d11SharedHandle,
            handle: 0,
            drm_fourcc: 0,
            drm_modifier: 0,
            device: None,
            dma_planes: Vec::new(),
            owner: None,
        })
    };
    assert_eq!(
        import_to_wgpu(&device, &cpu).unwrap_err().kind,
        ErrorKind::Unsupported
    );
    for kind in [
        NativeKind::D3d11SharedHandle,
        NativeKind::DmaBuf,
        NativeKind::IoSurface,
        NativeKind::CvPixelBuffer,
        NativeKind::AHardwareBuffer,
        NativeKind::BrowserVideoFrame,
    ] {
        let foreign = frame_of(NativeFrame {
            kind,
            handle: 0,
            drm_fourcc: 0,
            drm_modifier: 0,
            device: None,
            dma_planes: Vec::new(),
            owner: None,
        });
        let e = import_to_wgpu(&device, &foreign).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Unsupported, "{kind:?}");
    }
}

fn gradient(pts: i64) -> VideoFrame {
    let (w, h) = (640usize, 360usize);
    let mut data = vec![128u8; w * h * 3 / 2];
    for y in 0..h {
        for x in 0..w {
            data[y * w + x] = (20 + x * 120 / w + y * 60 / h) as u8;
        }
    }
    VideoFrame {
        width: w as u32,
        height: h as u32,
        pts_us: pts,
        duration_us: None,
        color: Default::default(),
        hdr: None,
        data: FrameData::Cpu {
            format: PixelFormat::Nv12,
            planes: vec![Plane { data, stride: w }],
        },
    }
}

fn key_chunk() -> Chunk {
    let mut encoder = hwmedia::windows::backend()
        .open_video_encoder(VideoEncoderConfig {
            codec: Codec::H264,
            width: 640,
            height: 360,
            frame_rate_num: 30,
            frame_rate_den: 1,
            bitrate_bps: 4_000_000,
            rate_control: RateControl::Cbr,
            ..Default::default()
        })
        .expect("open encoder");
    assert!(encoder
        .submit(VideoEncoderInput {
            frame: gradient(0),
            key_frame: true
        })
        .is_ok());
    let id = encoder.flush().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut chunk = None;
    while Instant::now() < deadline {
        match encoder.poll() {
            Some(Event::Output(c)) => chunk = Some(c),
            Some(Event::Flushed(got)) if got == id => break,
            Some(Event::Error(e)) => panic!("{e}"),
            _ => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    encoder.close();
    chunk.expect("key chunk")
}

fn decode_one(chunk: Chunk, output: OutputPreference) -> VideoFrame {
    decode_with(
        VideoDecoderConfig {
            codec: Codec::H264,
            width: 640,
            height: 360,
            output,
            ..Default::default()
        },
        chunk,
    )
}

fn decode_with(config: VideoDecoderConfig, chunk: Chunk) -> VideoFrame {
    let mut decoder = hwmedia::windows::backend()
        .open_video_decoder(config)
        .expect("open decoder");
    assert!(decoder.submit(chunk).is_ok());
    let id = decoder.flush().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut frame = None;
    while Instant::now() < deadline {
        match decoder.poll() {
            Some(Event::Output(f)) => frame = Some(f),
            Some(Event::Flushed(got)) if got == id => break,
            Some(Event::Error(e)) => panic!("{e}"),
            _ => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    decoder.close();
    frame.expect("a frame")
}

fn media_foundation_p010_frames_import_and_match_the_cpu_decode(backend: wgpu::Backend) {
    let test = "media_foundation_p010_frames_import_and_match_the_cpu_decode";
    let caps = hwmedia::windows::backend().capabilities();
    for (codec, chunk) in [
        (
            Codec::Hevc,
            streams::hevc_units(include_bytes!("fixtures/hevc_10.h265"), streams::FRAME_US)
                .remove(0),
        ),
        (
            Codec::Vp9,
            streams::ivf_units(include_bytes!("fixtures/vp9_10.ivf")).remove(0),
        ),
    ] {
        let offered = caps
            .find(hwmedia::Media::Video, hwmedia::Direction::Decode, &codec)
            .iter()
            .any(|entry| entry.bit_depths.contains(&10));
        if !offered {
            println!("skipped {codec}: no 10 bit hardware decode here");
            continue;
        }
        let Ok(luid) = windows_hardware::media_foundation(&codec) else {
            continue;
        };
        let Some(Gpu { device, queue, .. }) = open_with(
            test,
            backend,
            luid,
            wgpu::Features::TEXTURE_FORMAT_P010 | wgpu::Features::TEXTURE_FORMAT_16BIT_NORM,
        ) else {
            continue;
        };
        let config = |output| VideoDecoderConfig {
            codec: codec.clone(),
            width: 192,
            height: 160,
            bit_depth: 10,
            output,
            ..Default::default()
        };
        let cpu = decode_with(
            config(OutputPreference::Cpu(PixelFormat::P010)),
            chunk.clone(),
        );
        let native = decode_with(config(OutputPreference::Native), chunk);
        let imported = import_to_wgpu(&device, &native).expect("import");
        assert_eq!(imported.format, PixelFormat::P010, "{codec}");
        let got: Vec<u8> = read_frame(&device, &queue, &imported)
            .expect("read back")
            .into_iter()
            .flat_map(|plane| plane.data)
            .collect();
        let FrameData::Cpu { planes, .. } = cpu.data else {
            panic!("cpu frame expected")
        };
        let want: Vec<u8> = planes.into_iter().flat_map(|plane| plane.data).collect();
        assert!(
            got == want,
            "{codec}: imported pixels differ from the CPU decode"
        );
        println!("{codec} 10 bit: {} bytes match", got.len());
    }
}

fn media_foundation_native_frame_imports_and_matches_the_cpu_decode(backend: wgpu::Backend) {
    let Some(Gpu { device, queue, .. }) = media_foundation_device(
        "media_foundation_native_frame_imports_and_matches_the_cpu_decode",
        backend,
    ) else {
        return;
    };
    let chunk = key_chunk();
    let cpu = decode_one(chunk.clone(), OutputPreference::Cpu(PixelFormat::Nv12));
    let native = decode_one(chunk, OutputPreference::Native);
    let imported = import_to_wgpu(&device, &native).expect("import");
    let planes = read_frame(&device, &queue, &imported).expect("read back");
    let FrameData::Cpu { planes: want, .. } = &cpu.data else {
        panic!("cpu frame expected")
    };
    let (w, h) = (native.width as usize, native.height as usize);
    assert_eq!(planes[0].data.len(), w * h);
    let luma_want = &want[0].data;
    let stride = want[0].stride;
    let mut worst = 0u8;
    for y in 0..h {
        for x in 0..w {
            let a = planes[0].data[y * w + x];
            let b = luma_want[y * stride + x];
            worst = worst.max(a.abs_diff(b));
        }
    }
    println!("worst luma difference between imported and CPU decode: {worst}");
    assert_eq!(worst, 0, "imported luma differs from the CPU decode");
}

macro_rules! on_backend {
    ($module:ident, $backend:expr, $($test:ident),* $(,)?) => {
        mod $module {
            $(
                #[test]
                fn $test() {
                    super::$test($backend);
                }
            )*
        }
    };
}

macro_rules! on_both_backends {
    ($($test:ident),* $(,)?) => {
        on_backend!(dx12, wgpu::Backend::Dx12, $($test),*);
        on_backend!(vulkan, wgpu::Backend::Vulkan, $($test),*);
    };
}

on_both_backends!(
    nt_shared_nv12_imports_and_reads_back_the_pattern,
    device_reports_its_luid_and_a_frame_from_another_adapter_is_refused,
    legacy_shared_handles_are_imported_with_exact_pixels_or_refused,
    frames_that_cannot_be_imported_are_refused,
    media_foundation_p010_frames_import_and_match_the_cpu_decode,
    media_foundation_native_frame_imports_and_matches_the_cpu_decode,
    nt_shared_p010_imports_and_reads_back_the_pattern,
    frames_of_every_size_import_with_exact_planes,
    a_device_without_the_needed_features_is_refused_by_name,
);
