#![cfg(all(feature = "conformance", target_os = "linux"))]

use std::sync::Arc;
use std::time::{Duration, Instant};

use hwmedia::conformance::{run, RealStreams, Subject};
use hwmedia::{
    Backend, Chunk, Codec, Direction, Event, FrameData, Media, PixelFormat, Plane, RateControl,
    VideoDecoderConfig, VideoEncoderConfig, VideoEncoderInput, VideoFrame,
};
use hwmedia_linux::VaapiBackend;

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
        bitrate_bps: 4_000_000,
        rate_control: RateControl::Cbr,
        ..Default::default()
    }
}

fn key_chunk(backend: &VaapiBackend, codec: Codec) -> Chunk {
    let mut encoder = backend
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

fn vaapi_subject(codec: Codec) -> Option<Subject> {
    if std::env::var_os("HWMEDIA_VAAPI_TESTS").is_none() {
        println!("skipped: set HWMEDIA_VAAPI_TESTS=1 on a machine with a VA-API device");
        return None;
    }
    let probe = VaapiBackend::probe();
    if probe.capabilities().entries.is_empty() {
        panic!(
            "HWMEDIA_VAAPI_TESTS is set but the probe found no codec: {}",
            probe.status()
        );
    }
    let caps = probe.capabilities();
    for direction in [Direction::Decode, Direction::Encode] {
        if caps.find(Media::Video, direction, &codec).is_empty() {
            panic!(
                "HWMEDIA_VAAPI_TESTS is set but the capability table has no {codec} {direction:?} entry: {}",
                probe.status()
            );
        }
    }
    let key = key_chunk(&probe, codec.clone());
    drop(probe);
    Some(Subject {
        name: format!("vaapi {codec}"),
        factory: Box::new(|| Arc::new(VaapiBackend::probe())),
        video_decoder: VideoDecoderConfig {
            codec: codec.clone(),
            width: W,
            height: H,
            ..Default::default()
        },
        video_encoder: encoder_config(codec),
        unsupported_codec: Codec::ProRes,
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

fn check(codec: Codec) {
    let Some(subject) = vaapi_subject(codec) else {
        return;
    };
    let report = run(&subject);
    for line in report.lines() {
        println!("{line}");
    }
    assert!(report.passed());
}

#[test]
fn vaapi_h264_conformance() {
    check(Codec::H264);
}

#[test]
fn vaapi_hevc_conformance() {
    check(Codec::Hevc);
}
