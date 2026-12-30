#![cfg(all(target_os = "linux", target_pointer_width = "64"))]

use std::sync::Arc;
use std::time::{Duration, Instant};

use cudarc::driver::sys::{
    cuMemAllocPitch_v2, cuMemFree_v2, cuMemcpy2D_v2, CUmemorytype, CUresult, CUDA_MEMCPY2D,
};
use cudarc::driver::CudaContext;
use hwmedia::NvidiaBackend;
use hwmedia::{
    Backend, ChromaFormat, Chunk, Codec, CudaDeviceFrame, CudaPlane, ErrorKind, Event, FrameData,
    NativeFrame, NativeKind, OutputPreference, PixelFormat, Plane, RateControl, SubmitError,
    VideoDecoderConfig, VideoEncoderConfig, VideoEncoderInput, VideoFrame,
};

const W: u32 = 640;
const H: u32 = 360;
const COUNT: u32 = 20;

struct DeviceBuffer {
    context: Arc<CudaContext>,
    ptr: u64,
}

impl Drop for DeviceBuffer {
    fn drop(&mut self) {
        let _ = self.context.bind_to_thread();
        unsafe { cuMemFree_v2(self.ptr) };
    }
}

fn backend() -> Option<NvidiaBackend> {
    if std::env::var_os("HWMEDIA_GPU_TESTS").is_none() {
        println!("skipped: set HWMEDIA_GPU_TESTS=1 and run under gpu-run 1");
        return None;
    }
    match NvidiaBackend::probe_ordinal(0) {
        Ok(b) => Some(b),
        Err(e) => {
            println!("skipped: {e}");
            None
        }
    }
}

fn host_bytes(n: u32) -> Vec<u8> {
    let mut data = vec![128u8; (W * H * 3 / 2) as usize];
    let mut seed = 0x9e37_79b9u32.wrapping_add(n);
    for y in 0..H {
        for x in 0..W {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = seed >> 28;
            let base = 30 + ((x + n * 5) * 140 / W) + y * 60 / H;
            data[(y * W + x) as usize] = (base + noise).min(255) as u8;
        }
    }
    for (i, v) in data[(W * H) as usize..].iter_mut().enumerate() {
        *v = (110 + ((i as u32 / 2 + n) % 40)) as u8;
    }
    data
}

fn host_frame(n: u32) -> VideoFrame {
    VideoFrame {
        width: W,
        height: H,
        pts_us: i64::from(n) * 33_333,
        duration_us: None,
        color: Default::default(),
        hdr: None,
        data: FrameData::Cpu {
            format: PixelFormat::Nv12,
            planes: vec![Plane {
                data: host_bytes(n),
                stride: W as usize,
            }],
        },
    }
}

fn device_frame(context: &Arc<CudaContext>, n: u32, chroma_gap_rows: usize) -> VideoFrame {
    context.bind_to_thread().unwrap();
    let rows = H as usize * 3 / 2 + chroma_gap_rows;
    let mut ptr = 0u64;
    let mut pitch = 0usize;
    assert_eq!(
        unsafe { cuMemAllocPitch_v2(&mut ptr, &mut pitch, W as usize, rows, 16) },
        CUresult::CUDA_SUCCESS
    );
    let host = host_bytes(n);
    let copy = |dst_row: usize, src: &[u8], count: usize| {
        let copy = CUDA_MEMCPY2D {
            srcXInBytes: 0,
            srcY: 0,
            srcMemoryType: CUmemorytype::CU_MEMORYTYPE_HOST,
            srcHost: src.as_ptr().cast(),
            srcDevice: 0,
            srcArray: std::ptr::null_mut(),
            srcPitch: W as usize,
            dstXInBytes: 0,
            dstY: 0,
            dstMemoryType: CUmemorytype::CU_MEMORYTYPE_DEVICE,
            dstHost: std::ptr::null_mut(),
            dstDevice: ptr + (dst_row * pitch) as u64,
            dstArray: std::ptr::null_mut(),
            dstPitch: pitch,
            WidthInBytes: W as usize,
            Height: count,
        };
        assert_eq!(unsafe { cuMemcpy2D_v2(&copy) }, CUresult::CUDA_SUCCESS);
    };
    copy(0, &host[..(W * H) as usize], H as usize);
    copy(
        H as usize + chroma_gap_rows,
        &host[(W * H) as usize..],
        H as usize / 2,
    );
    let planes = vec![
        CudaPlane {
            offset: 0,
            width_bytes: W as usize,
            rows: H as usize,
        },
        CudaPlane {
            offset: (H as usize + chroma_gap_rows) * pitch,
            width_bytes: W as usize,
            rows: H as usize / 2,
        },
    ];
    let guard = DeviceBuffer {
        context: context.clone(),
        ptr,
    };
    let device = CudaDeviceFrame::new(ptr, pitch, PixelFormat::Nv12, planes, Box::new(guard));
    VideoFrame {
        width: W,
        height: H,
        pts_us: i64::from(n) * 33_333,
        duration_us: None,
        color: Default::default(),
        hdr: None,
        data: FrameData::Native(NativeFrame::cuda_device(device)),
    }
}

fn encoder_config(codec: Codec) -> VideoEncoderConfig {
    VideoEncoderConfig {
        codec,
        width: W,
        height: H,
        frame_rate_num: 30,
        frame_rate_den: 1,
        bitrate_bps: 6_000_000,
        rate_control: RateControl::Cbr,
        ..Default::default()
    }
}

fn encode(backend: &NvidiaBackend, codec: Codec, make: &dyn Fn(u32) -> VideoFrame) -> Vec<Chunk> {
    try_encode(backend, encoder_config(codec), make).expect("encode")
}

fn try_encode(
    backend: &NvidiaBackend,
    config: VideoEncoderConfig,
    make: &dyn Fn(u32) -> VideoFrame,
) -> Result<Vec<Chunk>, hwmedia::Error> {
    let mut encoder = backend.open_video_encoder(config)?;
    let mut chunks = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    for n in 0..COUNT {
        let mut input = VideoEncoderInput {
            frame: make(n),
            key_frame: n == 0,
        };
        loop {
            assert!(Instant::now() < deadline, "encode timed out");
            match encoder.submit(input) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => {
                    input = back;
                    if let Some(Event::Output(c)) = encoder.poll() {
                        chunks.push(c);
                    }
                }
                Err(SubmitError::Failed(e, _)) => return Err(e),
            }
        }
    }
    let id = encoder.flush().unwrap();
    while Instant::now() < deadline {
        match encoder.poll() {
            Some(Event::Output(c)) => chunks.push(c),
            Some(Event::Flushed(got)) if got == id => break,
            Some(Event::Error(e)) => panic!("{e}"),
            _ => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    encoder.close();
    assert_eq!(chunks.len(), COUNT as usize);
    Ok(chunks)
}

fn decode(backend: &NvidiaBackend, codec: Codec, chunks: &[Chunk]) -> Vec<Vec<u8>> {
    let mut decoder = backend
        .open_video_decoder(VideoDecoderConfig {
            codec,
            width: W,
            height: H,
            output: OutputPreference::Cpu(PixelFormat::Nv12),
            ..Default::default()
        })
        .expect("open decoder");
    let mut frames = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    for chunk in chunks {
        let mut input = chunk.clone();
        loop {
            assert!(Instant::now() < deadline, "decode timed out");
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
    decoder.close();
    frames
        .into_iter()
        .map(|f| match f.data {
            FrameData::Cpu { planes, .. } => planes[0].data.clone(),
            FrameData::Native(_) => panic!("cpu frame expected"),
        })
        .collect()
}

fn psnr(decoded: &[Vec<u8>]) -> f64 {
    assert_eq!(decoded.len(), COUNT as usize);
    let mut err = 0f64;
    let mut total = 0f64;
    for (n, got) in decoded.iter().enumerate() {
        let want = host_bytes(n as u32);
        assert_eq!(got.len(), want.len());
        for (a, b) in got.iter().zip(&want) {
            let d = f64::from(*a) - f64::from(*b);
            err += d * d;
        }
        total += want.len() as f64;
    }
    10.0 * (255.0f64 * 255.0 / (err / total)).log10()
}

fn native_input_matches_host_copy(codec: Codec) {
    let Some(backend) = backend() else { return };
    let context = CudaContext::new(0).expect("cuda context");
    let host_chunks = encode(&backend, codec.clone(), &host_frame);
    let host_psnr = psnr(&decode(&backend, codec.clone(), &host_chunks));
    let native_chunks = encode(&backend, codec.clone(), &|n| device_frame(&context, n, 0));
    let native_psnr = psnr(&decode(&backend, codec.clone(), &native_chunks));
    let identical = host_chunks
        .iter()
        .zip(&native_chunks)
        .filter(|(a, b)| a.data == b.data)
        .count();
    println!(
        "{codec}: host copy psnr {host_psnr:.3} dB, native input psnr {native_psnr:.3} dB, {identical} of {COUNT} chunks byte identical"
    );
    assert!(
        native_psnr >= host_psnr - 0.1,
        "native input scored {native_psnr:.3} dB, the host copy floor is {:.3} dB",
        host_psnr - 0.1
    );
}

#[test]
fn h264_native_input_matches_host_copy() {
    native_input_matches_host_copy(Codec::H264);
}

#[test]
fn hevc_native_input_matches_host_copy() {
    native_input_matches_host_copy(Codec::Hevc);
}

#[test]
fn av1_native_input_matches_host_copy() {
    native_input_matches_host_copy(Codec::Av1);
}

fn plane_shapes(format: PixelFormat) -> Vec<(usize, usize)> {
    let (w, h) = (W as usize, H as usize);
    match format {
        PixelFormat::Nv12 => vec![(w, h), (w, h / 2)],
        PixelFormat::P010 => vec![(w * 2, h), (w * 2, h / 2)],
        PixelFormat::I444 => vec![(w, h); 3],
        PixelFormat::I444P16 => vec![(w * 2, h); 3],
        other => panic!("no plane shape for {other:?}"),
    }
}

fn pattern_planes(format: PixelFormat, n: u32) -> Vec<Plane> {
    let wide = matches!(format, PixelFormat::P010 | PixelFormat::I444P16);
    plane_shapes(format)
        .into_iter()
        .enumerate()
        .map(|(plane, (stride, rows))| {
            let data = (0..stride * rows)
                .map(|i| {
                    if wide && i % 2 == 0 {
                        0
                    } else {
                        (40 + plane * 30 + (i % stride) / 8 + i / stride / 4 + n as usize * 3) as u8
                    }
                })
                .collect();
            Plane { data, stride }
        })
        .collect()
}

fn upload(context: &Arc<CudaContext>, format: PixelFormat, n: u32) -> VideoFrame {
    context.bind_to_thread().unwrap();
    let shapes = plane_shapes(format);
    let row_bytes = shapes[0].0;
    let rows: usize = shapes.iter().map(|s| s.1).sum();
    let mut ptr = 0u64;
    let mut pitch = 0usize;
    assert_eq!(
        unsafe { cuMemAllocPitch_v2(&mut ptr, &mut pitch, row_bytes, rows, 16) },
        CUresult::CUDA_SUCCESS
    );
    let mut planes = Vec::new();
    let mut row = 0;
    for plane in pattern_planes(format, n) {
        let count = plane.data.len() / plane.stride;
        let copy = CUDA_MEMCPY2D {
            srcXInBytes: 0,
            srcY: 0,
            srcMemoryType: CUmemorytype::CU_MEMORYTYPE_HOST,
            srcHost: plane.data.as_ptr().cast(),
            srcDevice: 0,
            srcArray: std::ptr::null_mut(),
            srcPitch: plane.stride,
            dstXInBytes: 0,
            dstY: 0,
            dstMemoryType: CUmemorytype::CU_MEMORYTYPE_DEVICE,
            dstHost: std::ptr::null_mut(),
            dstDevice: ptr + (row * pitch) as u64,
            dstArray: std::ptr::null_mut(),
            dstPitch: pitch,
            WidthInBytes: plane.stride,
            Height: count,
        };
        assert_eq!(unsafe { cuMemcpy2D_v2(&copy) }, CUresult::CUDA_SUCCESS);
        planes.push(CudaPlane {
            offset: row * pitch,
            width_bytes: plane.stride,
            rows: count,
        });
        row += count;
    }
    let guard = DeviceBuffer {
        context: context.clone(),
        ptr,
    };
    let device = CudaDeviceFrame::new(ptr, pitch, format, planes, Box::new(guard));
    VideoFrame {
        width: W,
        height: H,
        pts_us: i64::from(n) * 33_333,
        duration_us: None,
        color: Default::default(),
        hdr: None,
        data: FrameData::Native(NativeFrame::cuda_device(device)),
    }
}

#[test]
fn every_encode_format_takes_cuda_input_that_matches_host_input() {
    let Some(backend) = backend() else { return };
    let context = CudaContext::new(0).expect("cuda context");
    let formats = [
        (ChromaFormat::Yuv420, 8, PixelFormat::Nv12),
        (ChromaFormat::Yuv420, 10, PixelFormat::P010),
        (ChromaFormat::Yuv444, 8, PixelFormat::I444),
        (ChromaFormat::Yuv444, 10, PixelFormat::I444P16),
    ];
    let mut failures = Vec::new();
    for codec in [Codec::H264, Codec::Hevc, Codec::Av1] {
        for (chroma, depth, format) in formats {
            let config = VideoEncoderConfig {
                chroma,
                bit_depth: depth,
                rate_control: RateControl::ConstantQuality,
                bitrate_bps: 6_000_000,
                ..encoder_config(codec.clone())
            };
            if let Err(e) = backend.open_video_encoder(config.clone()) {
                assert_eq!(e.kind, ErrorKind::Unsupported, "{codec} {format:?}: {e}");
                println!("{codec} {format:?}: unsupported, {}", e.message);
                continue;
            }
            let host = try_encode(&backend, config.clone(), &|n| VideoFrame {
                data: FrameData::Cpu {
                    format,
                    planes: pattern_planes(format, n),
                },
                ..host_frame(n)
            });
            let native = try_encode(&backend, config, &|n| upload(&context, format, n));
            match (host, native) {
                (Ok(host), Ok(native)) => {
                    let same = host
                        .iter()
                        .zip(&native)
                        .filter(|(a, b)| a.data == b.data)
                        .count();
                    println!("{codec} {format:?}: {same} of {COUNT} chunks identical");
                    if same != COUNT as usize {
                        failures.push(format!("{codec} {format:?}: only {same} identical"));
                    }
                }
                (host, native) => failures.push(format!(
                    "{codec} {format:?}: host {:?}, cuda {:?}",
                    host.err(),
                    native.err()
                )),
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn cuda_frame_with_a_chroma_gap_is_unsupported() {
    let Some(backend) = backend() else { return };
    let context = CudaContext::new(0).expect("cuda context");
    let mut encoder = backend
        .open_video_encoder(encoder_config(Codec::H264))
        .unwrap();
    let input = VideoEncoderInput {
        frame: device_frame(&context, 0, 8),
        key_frame: true,
    };
    match encoder.submit(input) {
        Err(SubmitError::Failed(e, _)) => {
            assert_eq!(e.kind, ErrorKind::Unsupported);
            assert!(e.message.contains("pitch times height"), "{}", e.message);
        }
        _ => panic!("a chroma gap frame was accepted"),
    }
}

#[test]
fn cuda_frame_with_chroma_inside_the_luma_rows_is_unsupported() {
    let Some(backend) = backend() else { return };
    let context = CudaContext::new(0).expect("cuda context");
    let mut encoder = backend
        .open_video_encoder(encoder_config(Codec::H264))
        .unwrap();
    let source = device_frame(&context, 0, 0);
    let FrameData::Native(native) = &source.data else {
        unreachable!()
    };
    let cuda = native.cuda().unwrap();
    let planes = vec![
        cuda.planes[0],
        CudaPlane {
            offset: (H as usize - 8) * cuda.pitch,
            ..cuda.planes[1]
        },
    ];
    let overlapping = CudaDeviceFrame::new(
        cuda.device_ptr,
        cuda.pitch,
        PixelFormat::Nv12,
        planes,
        Box::new(()),
    );
    let frame = VideoFrame {
        data: FrameData::Native(NativeFrame::cuda_device(overlapping)),
        ..host_frame(0)
    };
    match encoder.submit(VideoEncoderInput {
        frame,
        key_frame: true,
    }) {
        Err(SubmitError::Failed(e, _)) => {
            assert_eq!(e.kind, ErrorKind::Unsupported);
            assert!(e.message.contains("pitch times height"), "{}", e.message);
        }
        _ => panic!("a frame with chroma inside the luma rows was accepted"),
    }
}

#[test]
fn other_native_kinds_are_unsupported_by_the_encoder() {
    let Some(backend) = backend() else { return };
    let mut encoder = backend
        .open_video_encoder(encoder_config(Codec::H264))
        .unwrap();
    let frame = VideoFrame {
        data: FrameData::Native(NativeFrame {
            kind: NativeKind::DmaBuf,
            handle: 0,
            drm_fourcc: 0,
            drm_modifier: 0,
            device: None,
            dma_planes: Vec::new(),
            owner: None,
        }),
        ..host_frame(0)
    };
    match encoder.submit(VideoEncoderInput {
        frame,
        key_frame: true,
    }) {
        Err(SubmitError::Failed(e, _)) => {
            assert_eq!(e.kind, ErrorKind::Unsupported);
            assert!(e.message.contains("DmaBuf"), "{}", e.message);
        }
        _ => panic!("a DMABuf frame was accepted"),
    }
}
