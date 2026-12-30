#![cfg(all(feature = "conformance", target_os = "linux"))]

use std::sync::Arc;
use std::time::{Duration, Instant};

use hwmedia::conformance::{run_images, run_skipping, ImageSubject, RealStreams, Subject};
use hwmedia::VaapiBackend;
use hwmedia::{
    Backend, Chunk, Codec, Direction, Event, FrameData, Media, PixelFormat, Plane, RateControl,
    VideoDecoderConfig, VideoEncoderConfig, VideoEncoderInput, VideoFrame,
};

#[path = "support/streams.rs"]
mod streams;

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

fn key_chunk(backend: &VaapiBackend, codec: Codec) -> Option<Chunk> {
    if backend
        .capabilities()
        .find(Media::Video, Direction::Encode, &codec)
        .is_empty()
    {
        return None;
    }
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
    chunk
}

fn fixture_key_chunk(codec: &Codec) -> Chunk {
    let mut chunks = streams::chunks(codec);
    assert!(!chunks.is_empty(), "no fixture chunk for {codec}");
    chunks.remove(0)
}

fn encoder_skips(b: &VaapiBackend, codec: &Codec) -> Vec<(&'static str, String)> {
    if !b
        .capabilities()
        .find(Media::Video, Direction::Encode, codec)
        .is_empty()
    {
        return Vec::new();
    }
    let reason = format!(
        "the VA-API driver {} reports no {codec} encode entrypoint, so there is no encoder to check",
        b.vendor()
    );
    let mut skips = Vec::new();
    for name in [
        "video_encoder_submit_after_close_fails",
        "video_encoder_close_is_idempotent",
        "video_encoder_poll_never_blocks",
        "video_encoder_back_pressure_returns_input",
        "video_encoder_flush_barrier_ordering",
        "video_encoder_reset_drops_pending_work",
        "video_encoder_timestamps_survive_round_trip",
        "video_encoder_instance_limit_is_enforced",
        "video_encoder_drop_releases_instance_slot",
        "video_encoder_key_frame_request",
    ] {
        skips.push((name, reason.clone()));
    }
    skips
}

fn vaapi_subject(codec: Codec) -> Option<(Subject, Vec<(&'static str, String)>)> {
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
    if caps
        .find(Media::Video, Direction::Decode, &codec)
        .is_empty()
    {
        panic!(
            "HWMEDIA_VAAPI_TESTS is set but the capability table has no {codec} Decode entry: {}",
            probe.status()
        );
    }
    let key = match key_chunk(&probe, codec.clone()) {
        Some(k) => k,
        None => fixture_key_chunk(&codec),
    };
    let skips = encoder_skips(&probe, &codec);
    drop(probe);
    let subject = Subject {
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
    };
    Some((subject, skips))
}

fn check(codec: Codec) {
    let Some((subject, skips)) = vaapi_subject(codec) else {
        return;
    };
    let borrowed: Vec<(&str, &str)> = skips
        .iter()
        .map(|(name, reason)| (*name, reason.as_str()))
        .collect();
    let report = run_skipping(&subject, &borrowed);
    for line in report.lines() {
        println!("{line}");
    }
    assert!(report.passed());
}

#[test]
fn vaapi_jpeg_image_conformance() {
    if std::env::var_os("HWMEDIA_VAAPI_TESTS").is_none() {
        println!("skipped: set HWMEDIA_VAAPI_TESTS=1 on a machine with a VA-API device");
        return;
    }
    if VaapiBackend::probe()
        .capabilities()
        .find(Media::Image, Direction::Decode, &Codec::Jpeg)
        .is_empty()
    {
        println!("skipped, the VA-API driver has no JPEG");
        return;
    }
    let report = run_images(&ImageSubject {
        name: "vaapi jpeg".into(),
        factory: Box::new(hwmedia::vaapi::backend),
        codec: Codec::Jpeg,
        allow_not_hardware: false,
        verify_pixels: true,
        unsupported_codec: Codec::Heic,
    });
    for line in report.lines() {
        println!("{line}");
    }
    assert!(report.passed(), "{:?}", report.lines());
}

#[test]
fn vaapi_h264_conformance() {
    check(Codec::H264);
}

#[test]
fn vaapi_hevc_conformance() {
    check(Codec::Hevc);
}

#[test]
fn vaapi_vp9_conformance() {
    check(Codec::Vp9);
}

#[test]
fn vaapi_av1_conformance() {
    check(Codec::Av1);
}
