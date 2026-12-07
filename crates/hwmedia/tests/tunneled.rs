#![cfg(feature = "conformance")]

use hwmedia::conformance::{run_presented, PresentedSubject};
use hwmedia::fake::{FakeBackend, Script};
use hwmedia::{
    Capabilities, Chunk, ClockOwner, Codec, CodecCaps, Direction, ErrorKind, Implementation, Layer,
    Media, OutputModes, PresentCaps, PresentTarget, PresentTargetKind, PresentedVideoDecoderConfig,
    VideoDecoderConfig,
};
use std::sync::Arc;

fn tunnel_caps() -> PresentCaps {
    PresentCaps {
        targets: vec![PresentTargetKind::Tunnel],
        clocks: vec![ClockOwner::Platform],
    }
}

fn caps(tunneled: bool) -> Capabilities {
    let mut caps = Capabilities::empty("fake android tv");
    let mut video = CodecCaps::new(
        Media::Video,
        Direction::Decode,
        Codec::Hevc,
        Implementation::Hardware,
    );
    video.max_width = 3840;
    video.max_height = 2160;
    video.max_instances = 2;
    video.tunneled = tunneled;
    video.output = if tunneled {
        OutputModes::both(tunnel_caps())
    } else {
        OutputModes::frames_only()
    };
    caps.entries.push(video);
    caps
}

fn tunnel() -> PresentTarget {
    PresentTarget::Tunnel {
        audio_session_id: 42,
        window: 0x2000,
    }
}

fn config(target: PresentTarget) -> PresentedVideoDecoderConfig {
    PresentedVideoDecoderConfig {
        decoder: VideoDecoderConfig {
            codec: Codec::Hevc,
            width: 1920,
            height: 1080,
            ..Default::default()
        },
        target,
        clock: ClockOwner::Platform,
    }
}

fn subject(script: Script) -> PresentedSubject {
    PresentedSubject {
        name: "fake android tv".into(),
        factory: Box::new(move || FakeBackend::shared(script.clone())),
        video: config(tunnel()),
        audio: None,
        frames_offered: true,
        unsupported_target: PresentTarget::Layer {
            window: None,
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        },
        unsupported_clock: Some(ClockOwner::Application),
        chunk: Arc::new(|pts, key| Chunk::new(vec![0; 8], pts, key)),
    }
}

#[test]
fn a_tunneled_android_entry_passes_the_presented_suite() {
    let report = run_presented(&subject(Script::new(caps(true))));
    for line in report.lines() {
        println!("{line}");
    }
    assert!(report.passed());
}

#[test]
fn a_tunneled_entry_with_latency_and_small_queues_passes() {
    let mut script = Script::new(caps(true));
    script.latency_polls = 2;
    script.input_capacity = 2;
    assert!(run_presented(&subject(script)).passed());
}

#[test]
fn a_tunnel_open_is_refused_when_no_decoder_tunnels() {
    let mut with_output = caps(false);
    with_output.entries[0].output = OutputModes::both(tunnel_caps());
    let backend = FakeBackend::shared(Script::new(with_output));
    let err = backend
        .open_presented_video_decoder(config(tunnel()))
        .err()
        .expect("refused");
    assert_eq!(err.kind, ErrorKind::Unsupported);
    assert_eq!(err.layer, Layer::Capability);
}

#[test]
fn a_frames_only_entry_refuses_a_tunnel_open() {
    let backend = FakeBackend::shared(Script::new(caps(false)));
    let err = backend
        .open_presented_video_decoder(config(tunnel()))
        .err()
        .expect("refused");
    assert_eq!(err.kind, ErrorKind::Unsupported);
}

#[test]
fn a_tunnel_needs_a_session_and_a_surface() {
    let backend = FakeBackend::shared(Script::new(caps(true)));
    for bad in [
        PresentTarget::Tunnel {
            audio_session_id: 0,
            window: 0x2000,
        },
        PresentTarget::Tunnel {
            audio_session_id: 42,
            window: 0,
        },
    ] {
        let err = backend
            .open_presented_video_decoder(config(bad))
            .err()
            .expect("refused");
        assert_eq!(err.kind, ErrorKind::InvalidConfig);
    }
}

#[test]
fn the_table_shows_tunnel_secure_and_hdr_columns() {
    let mut c = caps(true);
    c.entries[0].secure = true;
    c.entries[0].hdr = vec![hwmedia::HdrFormat::Hdr10, hwmedia::HdrFormat::DolbyVision];
    let table = c.table();
    let row = table.lines().last().unwrap();
    assert!(row.contains("yes"));
    assert!(row.ends_with("hdr10,dv"));
    assert!(caps(false).table().lines().last().unwrap().ends_with('-'));
}

#[test]
fn the_table_says_both_for_a_tunneled_codec() {
    assert!(caps(true).table().contains("both"));
    assert!(caps(false).table().contains("frames"));
    assert!(caps(true).can_present(Media::Video, &Codec::Hevc));
}
