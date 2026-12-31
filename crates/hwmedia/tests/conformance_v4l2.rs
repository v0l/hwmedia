#![cfg(all(feature = "conformance", feature = "v4l2", target_os = "linux"))]

use std::sync::Arc;

use hwmedia::conformance::{cpu_frame, run_skipping, RealStreams, Subject};
use hwmedia::v4l2::V4l2Backend;
use hwmedia::{
    Backend, Chunk, Codec, FrameData, PixelFormat, Plane, VideoDecoderConfig, VideoEncoderConfig,
    VideoFrame,
};

fn frame(pts_us: i64) -> VideoFrame {
    let mut frame = cpu_frame(pts_us);
    let seed = (pts_us / 1000) as u8;
    let mut data = vec![seed; 640 * 360];
    data.resize(640 * 360 * 3 / 2, 128);
    (frame.width, frame.height) = (640, 360);
    frame.data = FrameData::Cpu {
        format: PixelFormat::Nv12,
        planes: vec![Plane { data, stride: 640 }],
    };
    frame
}

#[test]
fn the_v4l2_encoder_passes_the_shared_suite() {
    let Ok(device) = std::env::var("HWMEDIA_V4L2_ENCODER") else {
        eprintln!("skipped: set HWMEDIA_V4L2_ENCODER=/dev/videoN");
        return;
    };
    let subject = Subject {
        name: "v4l2 encoder".into(),
        factory: Box::new(move || -> Arc<dyn Backend> {
            Arc::new(V4l2Backend::with_device(&device).expect("encoder node"))
        }),
        video_decoder: VideoDecoderConfig {
            codec: Codec::H264,
            width: 640,
            height: 360,
            ..Default::default()
        },
        video_encoder: VideoEncoderConfig {
            codec: Codec::H264,
            width: 640,
            height: 360,
            frame_rate_num: 30,
            frame_rate_den: 1,
            bitrate_bps: 2_000_000,
            ..Default::default()
        },
        unsupported_codec: Codec::Vp8,
        real: Some(RealStreams {
            chunk: Arc::new(|pts| Chunk::new(Vec::new(), pts, true)),
            frame: Arc::new(frame),
            decoder_outputs_sorted: true,
        }),
    };
    let decoder_checks = [
        "submit_after_close_fails",
        "close_is_idempotent",
        "poll_never_blocks",
        "back_pressure_returns_input",
        "flush_barrier_ordering",
        "reset_drops_pending_work",
        "timestamps_survive_round_trip",
        "instance_limit_is_enforced",
        "drop_releases_instance_slot",
        "delta_first_is_refused",
        "key_request_produces_key_chunk",
    ]
    .map(|name| format!("video_decoder_{name}"));
    let skips: Vec<(&str, &str)> = decoder_checks
        .iter()
        .map(|name| (name.as_str(), "the node only encodes"))
        .collect();
    let report = run_skipping(&subject, &skips);
    for line in report.lines() {
        eprintln!("{line}");
    }
    assert!(report.passed());
}
