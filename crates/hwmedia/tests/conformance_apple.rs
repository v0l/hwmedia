#![cfg(all(feature = "conformance", target_os = "macos"))]

use std::sync::Arc;
use std::time::{Duration, Instant};

use hwmedia::conformance::{run, RealStreams, Subject};
use hwmedia::{
    Chunk, Codec, Event, FrameData, PixelFormat, Plane, RateControl, VideoDecoderConfig,
    VideoEncoderConfig, VideoEncoderInput, VideoFrame,
};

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
        rate_control: RateControl::Vbr,
        ..Default::default()
    }
}

fn key_chunk(codec: Codec) -> Chunk {
    let mut encoder = hwmedia_apple::open_encoder_with_options(
        encoder_config(codec),
        hwmedia_apple::EncoderOptions {
            frame_reordering: true,
        },
    )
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

fn subject(codec: Codec) -> Option<Subject> {
    let probe = hwmedia_apple::backend();
    if probe
        .capabilities()
        .find(hwmedia::Media::Video, hwmedia::Direction::Encode, &codec)
        .is_empty()
    {
        println!("skipped: no hardware {codec} encoder");
        return None;
    }
    let key = key_chunk(codec.clone());
    Some(Subject {
        name: format!("apple {codec}"),
        factory: Box::new(hwmedia_apple::backend),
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
            decoder_outputs_sorted: true,
        }),
    })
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
fn apple_h264_conformance() {
    check(Codec::H264);
}

#[test]
fn apple_hevc_conformance() {
    check(Codec::Hevc);
}
