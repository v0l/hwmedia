#![cfg(all(feature = "conformance", target_os = "linux"))]

use hwmedia::conformance::{run, Subject};
use hwmedia::{Backend, Codec, VideoDecoderConfig, VideoEncoderConfig};

#[test]
#[ignore = "the shared suite feeds zero filled chunks and 16x16 frames; it needs the real stream mode (Subject.real), which is not on main in this repository yet. The same contract is covered on hardware by hwmedia-linux/tests/vaapi_contract.rs"]
fn vaapi_passes_conformance() {
    if hwmedia_linux::VaapiBackend::probe()
        .capabilities()
        .entries
        .is_empty()
    {
        eprintln!("no VA-API device, skipped");
        return;
    }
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
