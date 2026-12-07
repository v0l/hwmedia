#![cfg(all(target_os = "linux", target_pointer_width = "64"))]

use std::time::{Duration, Instant};

use cudarc::driver::sys::{cuMemcpy2D_v2, CUmemorytype, CUresult, CUDA_MEMCPY2D};
use cudarc::driver::CudaContext;
use hwmedia::NvidiaBackend;
use hwmedia::{
    Backend, Chunk, Codec, Event, FrameData, NativeKind, OutputPreference, PixelFormat, Plane,
    RateControl, SubmitError, VideoDecoderConfig, VideoEncoderConfig, VideoEncoderInput,
    VideoFrame,
};

const W: u32 = 640;
const H: u32 = 360;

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

fn source(pts: i64, n: u32) -> VideoFrame {
    let mut data = vec![128u8; (W * H * 3 / 2) as usize];
    for y in 0..H {
        for x in 0..W {
            data[(y * W + x) as usize] = (20 + x * 120 / W + y * 60 / H + n * 3) as u8;
        }
    }
    VideoFrame {
        width: W,
        height: H,
        pts_us: pts,
        duration_us: None,
        color: Default::default(),
        hdr: None,
        data: FrameData::Cpu {
            format: PixelFormat::Nv12,
            planes: vec![Plane {
                data,
                stride: W as usize,
            }],
        },
    }
}

fn encode(backend: &NvidiaBackend, codec: Codec, count: u32) -> Vec<Chunk> {
    let mut encoder = backend
        .open_video_encoder(VideoEncoderConfig {
            codec,
            width: W,
            height: H,
            frame_rate_num: 30,
            frame_rate_den: 1,
            bitrate_bps: 4_000_000,
            rate_control: RateControl::Cbr,
            ..Default::default()
        })
        .expect("open encoder");
    let mut chunks = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    for n in 0..count {
        let mut input = VideoEncoderInput {
            frame: source(i64::from(n) * 33_333, n),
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
                Err(SubmitError::Failed(e, _)) => panic!("{e}"),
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
    assert_eq!(chunks.len(), count as usize);
    chunks
}

fn decode(
    backend: &NvidiaBackend,
    codec: Codec,
    output: OutputPreference,
    chunks: &[Chunk],
) -> Vec<VideoFrame> {
    let mut decoder = backend
        .open_video_decoder(VideoDecoderConfig {
            codec,
            width: W,
            height: H,
            output,
            ..Default::default()
        })
        .expect("open decoder");
    let mut frames = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(20);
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
}

fn copy_back(frame: &VideoFrame) -> Vec<u8> {
    let FrameData::Native(native) = &frame.data else {
        panic!("native frame expected");
    };
    assert_eq!(native.kind, NativeKind::CudaDevice);
    let cuda = native.cuda().expect("cuda frame");
    let context = CudaContext::new(0).expect("cuda context");
    context.bind_to_thread().unwrap();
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

fn cpu_bytes(frame: &VideoFrame) -> Vec<u8> {
    let FrameData::Cpu { planes, .. } = &frame.data else {
        panic!("cpu frame expected");
    };
    planes[0].data.clone()
}

fn native_matches_cpu(codec: Codec) {
    let Some(backend) = backend() else { return };
    let chunks = encode(&backend, codec.clone(), 12);
    let cpu = decode(
        &backend,
        codec.clone(),
        OutputPreference::Cpu(PixelFormat::Nv12),
        &chunks,
    );
    let native = decode(&backend, codec, OutputPreference::Native, &chunks);
    assert_eq!(cpu.len(), 12);
    assert_eq!(native.len(), cpu.len());
    for (n, (c, d)) in cpu.iter().zip(&native).enumerate() {
        assert_eq!(c.pts_us, d.pts_us);
        assert_eq!((d.width, d.height), (W, H));
        assert_eq!(cpu_bytes(c), copy_back(d), "frame {n} differs");
    }
}

#[test]
fn h264_native_frame_matches_cpu_decode() {
    native_matches_cpu(Codec::H264);
}

#[test]
fn hevc_native_frame_matches_cpu_decode() {
    native_matches_cpu(Codec::Hevc);
}

#[test]
fn av1_native_frame_matches_cpu_decode() {
    native_matches_cpu(Codec::Av1);
}

#[test]
fn frames_outlive_the_decoder() {
    let Some(backend) = backend() else { return };
    let chunks = encode(&backend, Codec::H264, 4);
    let cpu = decode(
        &backend,
        Codec::H264,
        OutputPreference::Cpu(PixelFormat::Nv12),
        &chunks,
    );
    let native = decode(&backend, Codec::H264, OutputPreference::Native, &chunks);
    assert_eq!(cpu_bytes(&cpu[3]), copy_back(&native[3]));
    drop(native);
}
