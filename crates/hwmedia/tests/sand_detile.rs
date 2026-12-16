#![cfg(all(feature = "wgpu", target_os = "linux"))]

use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::Arc;

use hwmedia::sand::{drm_fourcc, drm_modifier, Crop, SandLayout};
use hwmedia::wgpu_import::sand::{PlaneSource, SandDetile, WideSamples};
use hwmedia::wgpu_import::{read_frame, ImportedFrame};
use hwmedia::{
    ColorSpace, DmaBufPlane, FrameData, NativeFrame, NativeKind, PixelFormat, VideoFrame,
};
use wgpu::util::DeviceExt;

fn lavapipe() -> (wgpu::Device, wgpu::Queue) {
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
    assert!(
        adapter.get_info().name.to_lowercase().contains("llvmpipe"),
        "{}",
        adapter.get_info().name
    );
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features()
            & (wgpu::Features::TEXTURE_FORMAT_16BIT_NORM
                | wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF
                | wgpu::Features::VULKAN_EXTERNAL_MEMORY_FD),
        ..Default::default()
    }))
    .expect("lavapipe device")
}

fn picture(width: usize, rows: usize, depth: u8, salt: u32) -> Vec<u16> {
    let max = 1u32 << depth;
    (0..width * rows)
        .map(|i| {
            ((i as u32 ^ salt)
                .wrapping_mul(2_654_435_761)
                .rotate_left(11)
                % max) as u16
        })
        .collect()
}

struct Tiled {
    layout: SandLayout,
    width: usize,
    height: usize,
    luma: Vec<u8>,
    chroma: Vec<u8>,
}

fn tiled(depth: u8, width: usize, height: usize, col_height: usize) -> Tiled {
    let layout = SandLayout {
        bit_depth: depth,
        col_height,
    };
    let luma = layout.tile(width, &picture(width, height, depth, 3), height, false);
    let chroma_rows = height.div_ceil(2);
    let chroma_width = width.div_ceil(2) * 2;
    let chroma = layout.tile(
        chroma_width,
        &picture(chroma_width, chroma_rows, depth, 9),
        chroma_rows,
        true,
    );
    Tiled {
        layout,
        width,
        height,
        luma,
        chroma,
    }
}

fn expected(t: &Tiled) -> (Vec<u8>, Vec<u8>) {
    let crop = Crop {
        left: 0,
        top: 0,
        width: t.width,
        height: t.height,
    };
    let FrameData::Cpu { planes, .. } = t.layout.detile(&t.luma, &t.chroma, crop) else {
        panic!("cpu frame");
    };
    let bytes = if t.layout.wide() { 2 } else { 1 };
    let mut data = planes[0].data.clone();
    let chroma = data.split_off(t.width * t.height * bytes);
    (data, chroma)
}

fn storage(device: &wgpu::Device, bytes: &[u8]) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("sand source"),
        contents: bytes,
        usage: wgpu::BufferUsages::STORAGE,
    })
}

fn read(device: &wgpu::Device, queue: &wgpu::Queue, frame: &ImportedFrame) -> Vec<Vec<u8>> {
    read_frame(device, queue, frame)
        .expect("readback")
        .into_iter()
        .map(|p| p.data)
        .collect()
}

const CASES: [(u8, usize, usize, usize); 9] = [
    (8, 320, 240, 240),
    (8, 130, 66, 80),
    (8, 128, 32, 32),
    (8, 1280, 720, 736),
    (10, 320, 240, 256),
    (10, 200, 70, 96),
    (10, 96, 16, 16),
    (10, 97, 17, 32),
    (10, 3840, 1604, 1664),
];

#[test]
fn the_gpu_detile_matches_the_cpu_detile_bit_for_bit_over_depths_and_sizes() {
    let (device, queue) = lavapipe();
    let wide = if device
        .features()
        .contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM)
    {
        WideSamples::Unorm16
    } else {
        WideSamples::Float16
    };
    assert_eq!(
        wide,
        WideSamples::Unorm16,
        "lavapipe offers 16 bit norm textures"
    );
    let pass = SandDetile::new(&device).expect("pipeline");
    for (depth, width, height, col_height) in CASES {
        let t = tiled(depth, width, height, col_height);
        let luma = storage(&device, &t.luma);
        let chroma = storage(&device, &t.chroma);
        let frame = pass
            .run(
                &device,
                &queue,
                [
                    PlaneSource {
                        buffer: &luma,
                        offset: 0,
                    },
                    PlaneSource {
                        buffer: &chroma,
                        offset: 0,
                    },
                ],
                t.layout,
                width as u32,
                height as u32,
                wide,
            )
            .expect("detile");
        assert_eq!(
            frame.format,
            if depth > 8 {
                PixelFormat::P010
            } else {
                PixelFormat::Nv12
            }
        );
        let planes = read(&device, &queue, &frame);
        let (want_luma, want_chroma) = expected(&t);
        assert!(planes[0] == want_luma, "{depth} bit {width}x{height} luma");
        assert!(
            planes[1] == want_chroma,
            "{depth} bit {width}x{height} chroma"
        );
    }
}

fn half_of(value: f32) -> u16 {
    let bits = value.to_bits();
    if value == 0.0 {
        return 0;
    }
    let exponent = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let mantissa = bits & 0x7f_ffff;
    ((exponent as u16) << 10) | (mantissa >> 13) as u16
}

#[test]
fn half_float_planes_hold_the_ten_bit_codes_within_one_half_ulp() {
    let (device, queue) = lavapipe();
    let pass = SandDetile::new(&device).expect("pipeline");
    let t = tiled(10, 200, 70, 96);
    let luma = storage(&device, &t.luma);
    let chroma = storage(&device, &t.chroma);
    let frame = pass
        .run(
            &device,
            &queue,
            [
                PlaneSource {
                    buffer: &luma,
                    offset: 0,
                },
                PlaneSource {
                    buffer: &chroma,
                    offset: 0,
                },
            ],
            t.layout,
            200,
            70,
            WideSamples::Float16,
        )
        .expect("detile");
    assert_eq!(frame.planes[0].format, wgpu::TextureFormat::R16Float);
    assert_eq!(frame.planes[1].format, wgpu::TextureFormat::Rg16Float);
    let planes = read(&device, &queue, &frame);
    let (want_luma, want_chroma) = expected(&t);
    for (got, want) in [(&planes[0], &want_luma), (&planes[1], &want_chroma)] {
        assert_eq!(got.len(), want.len());
        for (g, w) in got.as_chunks::<2>().0.iter().zip(want.as_chunks::<2>().0) {
            let unorm = u16::from_le_bytes(*w);
            let want = half_of(f32::from(unorm) / f32::from(u16::MAX));
            let got = u16::from_le_bytes(*g);
            assert!(got.abs_diff(want) <= 1, "{got:#x} against {want:#x}");
        }
    }
}

fn memfd(bytes: &[u8]) -> OwnedFd {
    // SAFETY: memfd_create takes a NUL terminated name and flags and returns a new descriptor or -1.
    let raw = unsafe { libc::memfd_create(c"hwmedia-sand".as_ptr(), libc::MFD_CLOEXEC) };
    assert!(raw >= 0, "memfd_create");
    // SAFETY: raw is a fresh descriptor owned by nobody else.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let mut file = std::fs::File::from(fd.try_clone().expect("dup"));
    file.write_all(bytes).expect("fill");
    fd
}

#[test]
fn a_sand_dmabuf_frame_is_imported_and_detiled_without_a_cpu_copy() {
    let (device, queue) = lavapipe();
    let pass = SandDetile::new(&device).expect("pipeline");
    for (depth, width, height, col_height) in
        [(8u8, 320usize, 240usize, 240usize), (10, 200, 70, 96)]
    {
        let t = tiled(depth, width, height, col_height);
        let fds = [memfd(&t.luma), memfd(&t.chroma)];
        let native = NativeFrame {
            kind: NativeKind::DmaBuf,
            handle: 0,
            drm_fourcc: drm_fourcc(depth),
            drm_modifier: drm_modifier(col_height),
            dma_planes: fds
                .iter()
                .map(|fd| DmaBufPlane {
                    fd: fd.as_raw_fd(),
                    offset: 0,
                    stride: (col_height * t.layout.column_bytes()) as u32,
                })
                .collect(),
            device: None,
            owner: Some(Arc::new(fds)),
        };
        let frame = VideoFrame {
            width: width as u32,
            height: height as u32,
            pts_us: 0,
            duration_us: None,
            color: ColorSpace::default(),
            hdr: None,
            data: FrameData::Native(native),
        };
        let imported = pass
            .import(&device, &queue, &frame, WideSamples::Unorm16)
            .expect("import");
        let planes = read(&device, &queue, &imported);
        let (want_luma, want_chroma) = expected(&t);
        assert!(planes[0] == want_luma, "{depth} bit luma");
        assert!(planes[1] == want_chroma, "{depth} bit chroma");
    }
}

#[test]
fn a_frame_that_is_not_sand128_is_refused_with_its_modifier() {
    let (device, queue) = lavapipe();
    let pass = SandDetile::new(&device).expect("pipeline");
    let frame = VideoFrame {
        width: 64,
        height: 64,
        pts_us: 0,
        duration_us: None,
        color: ColorSpace::default(),
        hdr: None,
        data: FrameData::Native(NativeFrame {
            kind: NativeKind::DmaBuf,
            handle: 0,
            drm_fourcc: drm_fourcc(8),
            drm_modifier: 0,
            dma_planes: vec![],
            device: None,
            owner: None,
        }),
    };
    let e = pass
        .import(&device, &queue, &frame, WideSamples::Unorm16)
        .expect_err("not sand");
    assert!(e.message.contains("0x0"), "{}", e.message);
}
