#![cfg(feature = "conformance")]

use hwmedia::conformance::{run, Subject};
use hwmedia::fake::{FakeBackend, Script};
use hwmedia::{
    Capabilities, Codec, CodecCaps, Direction, Implementation, Media, VideoDecoderConfig,
    VideoEncoderConfig,
};

fn caps() -> Capabilities {
    let mut caps = Capabilities::empty("fake");
    for direction in [Direction::Decode, Direction::Encode] {
        let mut entry = CodecCaps::new(
            Media::Video,
            direction,
            Codec::H264,
            Implementation::Hardware,
        );
        entry.max_width = 4096;
        entry.max_height = 4096;
        entry.max_frame_rate = 60;
        entry.max_instances = 2;
        caps.entries.push(entry);
    }
    caps
}

fn subject(script: Script) -> Subject {
    Subject {
        name: "fake".into(),
        factory: Box::new(move || FakeBackend::shared(script.clone())),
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
        unsupported_codec: Codec::Av1,
    }
}

fn assert_passes(script: Script) {
    let report = run(&subject(script));
    for line in report.lines() {
        println!("{line}");
    }
    assert!(report.passed());
}

#[test]
fn fake_passes_with_no_latency() {
    assert_passes(Script::new(caps()));
}

#[test]
fn fake_image_cases_pass() {
    let mut caps = Capabilities::empty("fake");
    for direction in [Direction::Decode, Direction::Encode] {
        caps.entries.push(CodecCaps::new(
            Media::Image,
            direction,
            Codec::Jpeg,
            Implementation::Hardware,
        ));
    }
    let script = Script::new(caps);
    let subject = hwmedia::conformance::ImageSubject {
        name: "fake".into(),
        factory: Box::new(move || FakeBackend::shared(script.clone())),
        codec: Codec::Jpeg,
        allow_not_hardware: false,
        verify_pixels: false,
        unsupported_codec: Codec::Avif,
    };
    let report = hwmedia::conformance::run_images(&subject);
    for line in report.lines() {
        println!("{line}");
    }
    assert!(report.passed());
}

#[test]
fn fake_passes_with_latency_and_small_queues() {
    let mut script = Script::new(caps());
    script.latency_polls = 3;
    script.input_capacity = 2;
    script.output_capacity = 2;
    assert_passes(script);
}
