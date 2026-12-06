#![cfg(feature = "conformance")]

use hwmedia::conformance::{run_presented, PresentedSubject};
use hwmedia::fake::{FakeBackend, Script};
use hwmedia::{
    AudioDecoderConfig, Capabilities, Chunk, ClockOwner, Codec, CodecCaps, Direction, ErrorKind,
    Implementation, Layer, Media, OutputModes, PresentCaps, PresentEvent, PresentTarget,
    PresentTargetKind, PresentedAudioDecoderConfig, PresentedVideoDecoderConfig,
    VideoDecoderConfig,
};
use std::sync::Arc;

fn tv_caps(modes: OutputModes) -> Capabilities {
    let mut caps = Capabilities::empty("fake tv");
    let mut video = CodecCaps::new(
        Media::Video,
        Direction::Decode,
        Codec::H264,
        Implementation::Hardware,
    );
    video.max_width = 3840;
    video.max_height = 2160;
    video.max_instances = 2;
    video.output = modes.clone();
    caps.entries.push(video);
    let mut audio = CodecCaps::new(
        Media::Audio,
        Direction::Decode,
        Codec::Aac,
        Implementation::Hardware,
    );
    audio.sample_rates = vec![48_000];
    audio.max_channels = 6;
    audio.max_instances = 2;
    audio.output = OutputModes::present_only(PresentCaps {
        targets: vec![PresentTargetKind::Default],
        clocks: vec![ClockOwner::Platform],
    });
    caps.entries.push(audio);
    caps
}

fn layer_caps() -> PresentCaps {
    PresentCaps {
        targets: vec![PresentTargetKind::Layer],
        clocks: vec![ClockOwner::Platform],
    }
}

fn video_config(target: PresentTarget) -> PresentedVideoDecoderConfig {
    PresentedVideoDecoderConfig {
        decoder: VideoDecoderConfig {
            codec: Codec::H264,
            width: 1920,
            height: 1080,
            ..Default::default()
        },
        target,
        clock: ClockOwner::Platform,
    }
}

fn layer() -> PresentTarget {
    PresentTarget::Layer {
        window: Some("window-1".into()),
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    }
}

fn subject(modes: OutputModes, frames_offered: bool) -> PresentedSubject {
    let script = Script::new(tv_caps(modes));
    PresentedSubject {
        name: "fake tv".into(),
        factory: Box::new(move || FakeBackend::shared(script.clone())),
        video: video_config(layer()),
        audio: Some(PresentedAudioDecoderConfig {
            decoder: AudioDecoderConfig {
                codec: Codec::Aac,
                sample_rate: 48_000,
                channels: 2,
                ..Default::default()
            },
            target: PresentTarget::Default,
            clock: ClockOwner::Platform,
        }),
        frames_offered,
        unsupported_target: PresentTarget::GlTexture(7),
        unsupported_clock: Some(ClockOwner::Application),
        chunk: Arc::new(|pts, key| Chunk::new(vec![0; 8], pts, key)),
    }
}

fn assert_passes(subject: &PresentedSubject) {
    let report = run_presented(subject);
    for line in report.lines() {
        println!("{line}");
    }
    assert!(report.passed());
}

#[test]
fn present_only_backend_passes() {
    assert_passes(&subject(OutputModes::present_only(layer_caps()), false));
}

#[test]
fn backend_with_frames_and_present_passes() {
    assert_passes(&subject(OutputModes::both(layer_caps()), true));
}

#[test]
fn present_only_backend_with_latency_and_small_queues_passes() {
    let mut script = Script::new(tv_caps(OutputModes::present_only(layer_caps())));
    script.latency_polls = 3;
    script.input_capacity = 2;
    let mut s = subject(OutputModes::present_only(layer_caps()), false);
    s.factory = Box::new(move || FakeBackend::shared(script.clone()));
    assert_passes(&s);
}

#[test]
fn the_suite_fails_when_the_backend_lies_about_frames() {
    let report = run_presented(&subject(OutputModes::both(layer_caps()), false));
    assert!(!report.passed());
}

#[test]
fn capability_query_tells_frames_from_present() {
    let present_only = tv_caps(OutputModes::present_only(layer_caps()));
    assert!(!present_only.can_deliver_frames(Media::Video, &Codec::H264));
    assert!(present_only.can_present(Media::Video, &Codec::H264));
    assert!(!present_only.can_deliver_frames(Media::Audio, &Codec::Aac));
    assert!(present_only.can_present(Media::Audio, &Codec::Aac));
    let both = tv_caps(OutputModes::both(layer_caps()));
    assert!(both.can_deliver_frames(Media::Video, &Codec::H264));
    assert!(both.can_present(Media::Video, &Codec::H264));
    assert!(!both.can_present(Media::Video, &Codec::Hevc));
    assert!(!both.can_deliver_frames(Media::Video, &Codec::Hevc));
}

#[test]
fn a_frames_only_entry_refuses_a_presented_open() {
    let caps = tv_caps(OutputModes::frames_only());
    let backend = FakeBackend::shared(Script::new(caps));
    let err = backend
        .open_presented_video_decoder(video_config(layer()))
        .err()
        .expect("refused");
    assert_eq!(err.kind, ErrorKind::Unsupported);
    assert_eq!(err.layer, Layer::Capability);
}

#[test]
fn a_presented_open_refuses_a_frame_output_choice() {
    let backend = FakeBackend::shared(Script::new(tv_caps(OutputModes::both(layer_caps()))));
    let mut config = video_config(layer());
    config.decoder.output = hwmedia::OutputPreference::Native;
    let err = backend
        .open_presented_video_decoder(config)
        .err()
        .expect("refused");
    assert_eq!(err.kind, ErrorKind::InvalidConfig);
}

#[test]
fn the_table_names_the_output_mode() {
    let table = tv_caps(OutputModes::present_only(layer_caps())).table();
    assert!(table.contains("present"));
    let both = tv_caps(OutputModes::both(layer_caps())).table();
    assert!(both.contains("both"));
}

#[test]
fn present_events_carry_the_first_pts() {
    assert_eq!(
        PresentEvent::FirstFramePresented { pts_us: 5 },
        PresentEvent::FirstFramePresented { pts_us: 5 }
    );
}
