#![cfg(feature = "conformance")]

use hwmedia::conformance::{run, run_audio, run_skipping, AudioSubject, Subject};
use hwmedia::fake::{FakeBackend, Script};
use hwmedia::{
    AudioDecoderConfig, AudioEncoderConfig, Capabilities, Codec, CodecCaps, Direction,
    Implementation, Media, VideoDecoderConfig, VideoEncoderConfig,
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
    for direction in [Direction::Decode, Direction::Encode] {
        let mut entry = CodecCaps::new(
            Media::Audio,
            direction,
            Codec::Aac,
            Implementation::NotHardware,
        );
        entry.sample_rates = vec![44_100, 48_000];
        entry.max_channels = 2;
        entry.max_instances = 2;
        caps.entries.push(entry);
    }
    caps
}

fn audio_subject(script: Script) -> AudioSubject {
    AudioSubject {
        name: "fake audio".into(),
        factory: Box::new(move || FakeBackend::shared(script.clone())),
        decoder: AudioDecoderConfig {
            codec: Codec::Aac,
            sample_rate: 48_000,
            channels: 2,
            allow_not_hardware: true,
            ..Default::default()
        },
        encoder: AudioEncoderConfig {
            codec: Codec::Aac,
            sample_rate: 48_000,
            channels: 2,
            bitrate_bps: 128_000,
            allow_not_hardware: true,
        },
        unsupported_codec: Codec::Flac,
        real: None,
    }
}

fn assert_audio_passes(script: Script) {
    let report = run_audio(&audio_subject(script));
    for line in report.lines() {
        println!("{line}");
    }
    assert!(report.passed());
}

#[test]
fn fake_audio_passes_with_no_latency() {
    assert_audio_passes(Script::new(caps()));
}

#[test]
fn fake_audio_passes_with_latency_and_small_queues() {
    let mut script = Script::new(caps());
    script.latency_polls = 3;
    script.input_capacity = 2;
    script.output_capacity = 2;
    assert_audio_passes(script);
}

#[test]
fn fake_audio_without_the_codec_is_refused_as_unsupported() {
    let subject = audio_subject(Script::new(Capabilities::empty("fake")));
    let report = run_audio(&subject);
    assert!(!report.passed());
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
        real: None,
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

fn failing_script() -> Script {
    let mut script = Script::new(caps());
    script.fail_at_submit = Some(1);
    script
}

#[test]
fn a_failing_check_that_is_not_skipped_still_fails_the_run() {
    let baseline = run(&subject(failing_script()));
    assert!(!baseline.passed());
    let report = run_skipping(
        &subject(failing_script()),
        &[("video_encoder_instance_limit_is_enforced", "needs a device")],
    );
    assert!(!report.passed());
}

#[test]
fn skipped_checks_are_printed_with_their_reason_and_do_not_fail_the_run() {
    let failing: Vec<String> = run(&subject(failing_script()))
        .results
        .into_iter()
        .filter(|(_, r)| r.is_err())
        .map(|(name, _)| name)
        .collect();
    assert!(!failing.is_empty());
    let skips: Vec<(&str, &str)> = failing
        .iter()
        .map(|n| (n.as_str(), "needs a device"))
        .collect();
    let report = run_skipping(&subject(failing_script()), &skips);
    assert!(report.passed());
    let lines = report.lines();
    for name in &failing {
        assert!(lines.contains(&format!("SKIPPED {name}: needs a device")));
        assert!(report.results.iter().all(|(n, _)| n != name));
    }
}
