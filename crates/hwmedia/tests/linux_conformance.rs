#![cfg(all(feature = "conformance", target_os = "linux"))]

use hwmedia::conformance::{run, Subject};
use hwmedia::{Codec, VideoDecoderConfig, VideoEncoderConfig};

#[test]
#[ignore = "needs read access to a VA-API render node and a VA-API decoder and encoder implementation (hwmedia-linux has the probe only)"]
fn vaapi_passes_conformance() {
    let subject = Subject {
        name: "linux".into(),
        factory: Box::new(hwmedia_linux::backend),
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
            bitrate_bps: 1_000_000,
            ..Default::default()
        },
        unsupported_codec: Codec::Vp8,
    };
    let report = run(&subject);
    for line in report.lines() {
        println!("{line}");
    }
    assert!(report.passed());
}
