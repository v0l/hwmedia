#![cfg(all(feature = "conformance", target_os = "windows"))]

use std::sync::Arc;
use std::time::{Duration, Instant};

use hwmedia::conformance::{run, RealStreams, Subject};
use hwmedia::{
    Chunk, Codec, Event, FrameData, PixelFormat, Plane, RateControl, VideoDecoderConfig,
    VideoEncoderConfig, VideoEncoderInput, VideoFrame,
};

#[allow(dead_code)]
#[path = "support/windows_hardware.rs"]
mod windows_hardware;

const W: u32 = 640;
const H: u32 = 360;

fn frame(pts: i64) -> VideoFrame {
    let mut data = vec![128u8; (W * H * 3 / 2) as usize];
    for y in 0..H {
        for x in 0..W {
            data[(y * W + x) as usize] = (20 + x * 120 / W + y * 60 / H) as u8;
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

fn encoder_config(codec: Codec) -> VideoEncoderConfig {
    VideoEncoderConfig {
        codec,
        width: W,
        height: H,
        frame_rate_num: 30,
        frame_rate_den: 1,
        bitrate_bps: 2_000_000,
        rate_control: RateControl::Cbr,
        ..Default::default()
    }
}

fn key_chunk(codec: Codec) -> Chunk {
    let mut encoder = hwmedia::windows::backend()
        .open_video_encoder(encoder_config(codec))
        .expect("open encoder");
    assert!(encoder
        .submit(VideoEncoderInput {
            frame: frame(0),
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

fn has_hardware(test: &str, codec: &Codec) -> bool {
    match windows_hardware::media_foundation(codec) {
        Ok(_) => true,
        Err(reason) => {
            windows_hardware::report_skip(test, &reason);
            false
        }
    }
}

fn subject(codec: Codec) -> Option<Subject> {
    if !has_hardware(&format!("windows_{codec}_conformance"), &codec) {
        return None;
    }
    let key = key_chunk(codec.clone());
    Some(Subject {
        name: format!("windows {codec}"),
        factory: Box::new(hwmedia::windows::backend),
        video_decoder: VideoDecoderConfig {
            codec: codec.clone(),
            width: W,
            height: H,
            ..Default::default()
        },
        video_encoder: encoder_config(codec),
        unsupported_codec: Codec::Vp8,
        real: Some(RealStreams {
            chunk: Arc::new(move |pts| {
                let mut c = key.clone();
                c.pts_us = pts;
                c
            }),
            frame: Arc::new(frame),
            decoder_outputs_sorted: false,
        }),
    })
}

fn decode_one(codec: Codec, output: hwmedia::OutputPreference) -> VideoFrame {
    let key = key_chunk(codec.clone());
    let mut dec = hwmedia::windows::backend()
        .open_video_decoder(VideoDecoderConfig {
            codec,
            width: W,
            height: H,
            output,
            ..Default::default()
        })
        .expect("open decoder");
    assert!(dec.submit(key).is_ok());
    let id = dec.flush().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut frame = None;
    while Instant::now() < deadline {
        match dec.poll() {
            Some(Event::Output(f)) => frame = Some(f),
            Some(Event::Flushed(got)) if got == id => break,
            Some(Event::Error(e)) => panic!("{e}"),
            _ => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    dec.close();
    frame.expect("a frame")
}

#[test]
fn windows_decoder_cpu_output_matches_the_gradient() {
    let _serial = HARDWARE.lock().unwrap_or_else(|e| e.into_inner());
    if !has_hardware(
        "windows_decoder_cpu_output_matches_the_gradient",
        &Codec::H264,
    ) {
        return;
    }
    let frame = decode_one(
        Codec::H264,
        hwmedia::OutputPreference::Cpu(PixelFormat::Nv12),
    );
    assert_eq!((frame.width, frame.height), (W, H));
    let FrameData::Cpu { format, planes } = &frame.data else {
        panic!("cpu expected")
    };
    assert_eq!(*format, PixelFormat::Nv12);
    let luma = &planes[0].data;
    let at = |x: u32, y: u32| i32::from(luma[(y * W + x) as usize]);
    let expect = |x: u32, y: u32| (20 + x * 120 / W + y * 60 / H) as i32;
    for (x, y) in [(10, 10), (320, 180), (600, 340)] {
        assert!(
            (at(x, y) - expect(x, y)).abs() < 12,
            "{x},{y}: {} vs {}",
            at(x, y),
            expect(x, y)
        );
    }
}

#[test]
fn windows_decoder_native_output_is_a_shared_d3d11_handle() {
    let _serial = HARDWARE.lock().unwrap_or_else(|e| e.into_inner());
    if !has_hardware(
        "windows_decoder_native_output_is_a_shared_d3d11_handle",
        &Codec::H264,
    ) {
        return;
    }
    let frame = decode_one(Codec::H264, hwmedia::OutputPreference::Native);
    let FrameData::Native(native) = &frame.data else {
        panic!("native expected")
    };
    assert_eq!(native.kind, hwmedia::NativeKind::D3d11SharedHandle);
    assert_ne!(native.handle, 0);
    assert!(native.owner.is_some());
}

static HARDWARE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn check(codec: Codec) {
    let _serial = HARDWARE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(subject) = subject(codec) else {
        return;
    };
    let report = run(&subject);
    for line in report.lines() {
        println!("{line}");
    }
    assert!(report.passed());
}

#[test]
fn encoders_dropped_with_a_frame_in_flight_do_not_crash() {
    if !has_hardware(
        "encoders_dropped_with_a_frame_in_flight_do_not_crash",
        &Codec::H264,
    ) {
        return;
    }
    let threads: Vec<_> = (0..4)
        .map(|_| {
            std::thread::spawn(|| {
                let backend = hwmedia::windows::backend();
                for _ in 0..40 {
                    let Ok(mut encoder) = backend.open_video_encoder(encoder_config(Codec::H264))
                    else {
                        continue;
                    };
                    let _ = encoder.submit(VideoEncoderInput {
                        frame: frame(0),
                        key_frame: true,
                    });
                    let _ = encoder.poll();
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().expect("encoder thread");
    }
}

#[test]
fn windows_h264_conformance() {
    check(Codec::H264);
}

#[test]
fn windows_hevc_conformance() {
    check(Codec::Hevc);
}
