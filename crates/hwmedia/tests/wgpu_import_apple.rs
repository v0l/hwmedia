#![cfg(all(feature = "wgpu", any(target_os = "macos", target_os = "ios")))]

#[path = "support/streams.rs"]
mod streams;

use std::time::{Duration, Instant};

use hwmedia::wgpu_import::read_frame;
use hwmedia::{
    ChromaFormat, Chunk, Codec, Direction, ErrorKind, Event, FrameData, Media, NativeFrame,
    NativeKind, OutputPreference, PixelFormat, Plane, SubmitError, VideoDecoderConfig, VideoFrame,
    import_to_wgpu,
};

const W: usize = 320;
const H: usize = 240;

fn luma(x: usize, y: usize) -> u8 {
    ((x * 3 + y * 2) % 200 + 20) as u8
}

fn chroma(x: usize, y: usize) -> u8 {
    ((x * 5 + y * 7) % 200 + 30) as u8
}

fn nv12() -> Vec<Plane> {
    let mut y_plane = vec![0u8; W * H];
    for y in 0..H {
        for x in 0..W {
            y_plane[y * W + x] = luma(x, y);
        }
    }
    let mut uv = vec![0u8; W * H / 2];
    for y in 0..H / 2 {
        for x in 0..W {
            uv[y * W + x] = chroma(x, y);
        }
    }
    vec![
        Plane {
            data: y_plane,
            stride: W,
        },
        Plane {
            data: uv,
            stride: W,
        },
    ]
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

fn metal_device() -> (wgpu::Device, wgpu::Queue) {
    metal_device_with(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM)
}

fn metal_device_with(required_features: wgpu::Features) -> (wgpu::Device, wgpu::Queue) {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("Metal adapter");
    assert_eq!(adapter.get_info().backend, wgpu::Backend::Metal);
    println!("adapter {}", adapter.get_info().name);
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features,
        required_limits: adapter.limits(),
        ..Default::default()
    }))
    .expect("device")
}

fn assert_planes_match(planes: &[Plane]) {
    assert_eq!(planes.len(), 2);
    for y in 0..H {
        for x in 0..W {
            assert_eq!(planes[0].data[y * W + x], luma(x, y), "luma {x},{y}");
        }
    }
    for y in 0..H / 2 {
        for x in 0..W / 2 {
            let at = |c: usize| planes[1].data[y * W + x * 2 + c];
            assert_eq!(at(0), chroma(x * 2, y), "cb {x},{y}");
            assert_eq!(at(1), chroma(x * 2 + 1, y), "cr {x},{y}");
        }
    }
}

#[test]
fn io_surface_backed_frame_imports_into_metal_and_reads_back_the_pattern() {
    let (device, queue) = metal_device();
    let native =
        hwmedia::apple::native_frame_from_cpu(W as u32, H as u32, PixelFormat::Nv12, &nv12())
            .expect("native frame");
    assert_eq!(native.kind, NativeKind::CvPixelBuffer);
    let imported = import_to_wgpu(&device, &frame_of(native)).expect("import");
    assert_eq!(imported.format, PixelFormat::Nv12);
    let planes = read_frame(&device, &queue, &imported).expect("read back");
    assert_planes_match(&planes);
}

fn hardware_decodes(codec: &Codec) -> bool {
    let found = !hwmedia::apple::backend()
        .capabilities()
        .find(Media::Video, Direction::Decode, codec)
        .is_empty();
    if !found {
        println!("skipped: no hardware {codec} decode");
    }
    found
}

fn decoded(codec: Codec, depth: u8, output: OutputPreference) -> Vec<VideoFrame> {
    let mut decoder = hwmedia::apple::backend()
        .open_video_decoder(VideoDecoderConfig {
            codec: codec.clone(),
            width: streams::WIDTH,
            height: streams::HEIGHT,
            bit_depth: depth,
            output,
            ..Default::default()
        })
        .expect("open decoder");
    let mut chunks = if depth == 10 {
        streams::hevc_units(include_bytes!("fixtures/hevc_10.h265"), streams::FRAME_US)
    } else {
        streams::chunks(&codec)
    };
    chunks.reverse();
    let mut frames = Vec::new();
    let mut flushed = None;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        assert!(Instant::now() < deadline, "flush never arrived");
        match chunks.pop() {
            Some(chunk) => {
                if let Err(refused) = decoder.submit(chunk) {
                    assert!(matches!(refused, SubmitError::Full(_)), "{codec} refused");
                    chunks.push(refused.into_input());
                }
            }
            None if flushed.is_none() => flushed = Some(decoder.flush().expect("flush")),
            None => std::thread::sleep(Duration::from_millis(1)),
        }
        match decoder.poll() {
            Some(Event::Output(frame)) => frames.push(frame),
            Some(Event::Flushed(id)) if Some(id) == flushed => return frames,
            Some(Event::Error(e)) => panic!("{e}"),
            _ => {}
        }
    }
}

fn tight(planes: &[Plane], width: usize, height: usize, sample: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for (n, plane) in planes.iter().enumerate() {
        let (row, rows) = if n == 0 {
            (width * sample, height)
        } else {
            (width.div_ceil(2) * 2 * sample, height.div_ceil(2))
        };
        for line in plane.data.chunks(plane.stride).take(rows) {
            out.extend_from_slice(&line[..row]);
        }
    }
    out
}

#[test]
fn every_decoded_codec_and_depth_imports_into_metal_with_the_decoders_pixels() {
    if !hardware_decodes(&Codec::Hevc) {
        return;
    }
    let (device, queue) = metal_device();
    let cases = [
        (Codec::H264, 8, PixelFormat::Nv12),
        (Codec::Hevc, 8, PixelFormat::Nv12),
        (Codec::Hevc, 10, PixelFormat::P010),
    ];
    for (codec, depth, format) in cases {
        let sample = if format == PixelFormat::P010 { 2 } else { 1 };
        let cpu = decoded(codec.clone(), depth, OutputPreference::Cpu(format));
        let native = decoded(codec.clone(), depth, OutputPreference::Native);
        assert!(!cpu.is_empty(), "{codec} {depth}");
        assert_eq!(cpu.len(), native.len(), "{codec} {depth}");
        for (want, got) in cpu.iter().zip(&native) {
            let (width, height) = (want.width as usize, want.height as usize);
            let FrameData::Cpu { planes, .. } = &want.data else {
                panic!("wanted a CPU frame");
            };
            let imported = import_to_wgpu(&device, got).expect("import");
            assert_eq!(imported.format, format, "{codec} {depth}");
            let read = read_frame(&device, &queue, &imported).expect("read back");
            assert!(
                tight(&read, width, height, sample) == tight(planes, width, height, sample),
                "{codec} {depth} pixels differ at pts {}",
                want.pts_us
            );
        }
    }
}

#[test]
fn a_prores_422_frame_imports_into_metal_with_full_height_chroma() {
    if !hardware_decodes(&Codec::ProRes) {
        return;
    }
    let (device, queue) = metal_device();
    let decode = |output| {
        let mut decoder = hwmedia::apple::backend()
            .open_video_decoder(VideoDecoderConfig {
                codec: Codec::ProRes,
                width: 160,
                height: 96,
                bit_depth: 10,
                chroma: ChromaFormat::Yuv422,
                output,
                ..Default::default()
            })
            .expect("open decoder");
        let data = include_bytes!("fixtures/f1.prores").to_vec();
        assert!(decoder.submit(Chunk::new(data, 0, true)).is_ok());
        let flush = decoder.flush().expect("flush");
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut frame = None;
        loop {
            assert!(Instant::now() < deadline, "flush never arrived");
            match decoder.poll() {
                Some(Event::Output(found)) => frame = Some(found),
                Some(Event::Flushed(id)) if id == flush => break,
                Some(Event::Error(e)) => panic!("{e}"),
                _ => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        frame.expect("a frame")
    };
    let cpu = decode(OutputPreference::Cpu(PixelFormat::P210));
    let native = decode(OutputPreference::Native);
    let FrameData::Cpu { planes, .. } = &cpu.data else {
        panic!("wanted a CPU frame");
    };
    let imported = import_to_wgpu(&device, &native).expect("import");
    assert_eq!(imported.format, PixelFormat::P210);
    let read = read_frame(&device, &queue, &imported).expect("read back");
    for (got, want) in read.iter().zip(planes) {
        let rows = |plane: &Plane| -> Vec<u8> {
            plane
                .data
                .chunks(plane.stride)
                .take(96)
                .flat_map(|line| line[..320].to_vec())
                .collect()
        };
        assert_eq!(rows(got).len(), 320 * 96);
        assert!(rows(got) == rows(want), "pixels differ");
    }
}

#[test]
fn a_p010_frame_on_a_device_without_16_bit_textures_is_refused() {
    if !hardware_decodes(&Codec::Hevc) {
        return;
    }
    let (device, _queue) = metal_device_with(wgpu::Features::empty());
    let native = decoded(Codec::Hevc, 10, OutputPreference::Native);
    let error = match import_to_wgpu(&device, &native[0]) {
        Err(e) => e,
        Ok(_) => panic!("a P010 frame imported"),
    };
    assert_eq!(error.kind, ErrorKind::Unsupported, "{error}");
}

#[test]
fn imported_metal_texture_outlives_its_frame() {
    let (device, queue) = metal_device();
    let native =
        hwmedia::apple::native_frame_from_cpu(W as u32, H as u32, PixelFormat::Nv12, &nv12())
            .expect("native frame");
    let frame = frame_of(native);
    let imported = import_to_wgpu(&device, &frame).expect("import");
    drop(frame);
    let planes = read_frame(&device, &queue, &imported).expect("read back");
    assert_planes_match(&planes);
}

#[test]
fn metal_device_reports_its_registry_id_and_a_frame_from_another_device_is_refused() {
    let (device, queue) = metal_device();
    let identity = hwmedia::wgpu_import::device_identity(&device).expect("Metal identity");
    let registry = identity.registry_id.expect("registry id");
    println!("importing device {identity}");
    let make = |device: Option<hwmedia::DeviceIdentity>| {
        let mut native =
            hwmedia::apple::native_frame_from_cpu(W as u32, H as u32, PixelFormat::Nv12, &nv12())
                .expect("native frame");
        native.device = device;
        frame_of(native)
    };
    let unknown = make(None);
    let imported = import_to_wgpu(&device, &unknown).expect("unknown device is not checked");
    assert_planes_match(&read_frame(&device, &queue, &imported).unwrap());

    let same = make(Some(hwmedia::DeviceIdentity {
        registry_id: Some(registry),
        ..Default::default()
    }));
    let imported = import_to_wgpu(&device, &same).expect("same device imports");
    assert_planes_match(&read_frame(&device, &queue, &imported).unwrap());

    let other = registry ^ 0xdead;
    let foreign = make(Some(hwmedia::DeviceIdentity {
        registry_id: Some(other),
        ..Default::default()
    }));
    let error = import_to_wgpu(&device, &foreign).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unsupported);
    assert!(
        error.message.contains(&format!("{registry:#x}")),
        "{}",
        error.message
    );
    assert!(
        error.message.contains(&format!("{other:#x}")),
        "{}",
        error.message
    );
}

#[test]
fn videotoolbox_frames_say_their_device_is_unknown() {
    let native =
        hwmedia::apple::native_frame_from_cpu(W as u32, H as u32, PixelFormat::Nv12, &nv12())
            .expect("native frame");
    assert_eq!(native.device, None);
    let caps = hwmedia::apple::backend().capabilities();
    assert!(caps.entries.iter().all(|e| e.device.is_none()));
}

#[test]
fn frames_that_cannot_be_imported_are_refused() {
    let (device, _queue) = metal_device();
    let cpu = VideoFrame {
        data: FrameData::Cpu {
            format: PixelFormat::Nv12,
            planes: nv12(),
        },
        ..frame_of(NativeFrame {
            kind: NativeKind::IoSurface,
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
        NativeKind::IoSurface,
        NativeKind::CvPixelBuffer,
        NativeKind::DmaBuf,
        NativeKind::D3d11SharedHandle,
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
