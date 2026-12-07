#![cfg(all(feature = "wgpu", any(target_os = "macos", target_os = "ios")))]

use hwmedia::wgpu_import::read_frame;
use hwmedia::{
    import_to_wgpu, ErrorKind, FrameData, NativeFrame, NativeKind, PixelFormat, Plane, VideoFrame,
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
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("Metal adapter");
    assert_eq!(adapter.get_info().backend, wgpu::Backend::Metal);
    println!("adapter {}", adapter.get_info().name);
    pollster::block_on(adapter.request_device(&Default::default())).expect("device")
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
