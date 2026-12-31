use std::sync::Arc;
use std::time::Duration;

use hwmedia::fake::{FakeBackend, Script};
#[cfg(target_os = "linux")]
use hwmedia::LinuxBackend;
use hwmedia::{
    first_accepted, Backend, Capabilities, Codec, CodecCaps, Direction, EmptyBackend, EncodeProbe,
    Implementation, Media, RejectionKind, VideoEncoderConfig,
};

const BUDGET: Duration = Duration::from_secs(5);

fn encode_entry(codec: Codec, max_width: u32, max_height: u32, max_fps: u32) -> CodecCaps {
    let mut entry = CodecCaps::new(
        Media::Video,
        Direction::Encode,
        codec,
        Implementation::Hardware,
    );
    entry.max_width = max_width;
    entry.max_height = max_height;
    entry.max_frame_rate = max_fps;
    entry.max_instances = 2;
    entry.provider = "fake".into();
    entry.bit_depths = vec![8];
    entry.chroma_formats = vec![Default::default()];
    entry.rate_control = vec![Default::default()];
    entry
}

fn fake(entries: Vec<CodecCaps>) -> Arc<dyn Backend> {
    let mut caps = Capabilities::empty("fake");
    caps.entries = entries;
    FakeBackend::shared(Script::new(caps))
}

fn config(codec: Codec, width: u32, height: u32, fps: u32) -> VideoEncoderConfig {
    VideoEncoderConfig {
        codec,
        width,
        height,
        frame_rate_num: fps,
        frame_rate_den: 1,
        bitrate_bps: 1_000_000,
        ..Default::default()
    }
}

#[test]
fn accepted_size_reports_limits_and_measured_throughput() {
    let backend = fake(vec![encode_entry(Codec::H264, 1920, 1080, 60)]);
    let cfg = config(Codec::H264, 1280, 720, 30);
    let found = backend.probe_video_encoder(&cfg, Some(EncodeProbe::for_config(&cfg, BUDGET)));
    let chosen = first_accepted(&found).expect("accepted");
    assert_eq!(chosen.limits.as_ref().unwrap().max_width, 1920);
    let t = chosen.throughput.expect("measured");
    assert_eq!(t.frames, 30);
    assert!(t.fps > 0.0);
}

#[test]
fn candidate_limits_report_the_smallest_size() {
    let mut entry = encode_entry(Codec::Av1, 1920, 1080, 60);
    (entry.min_width, entry.min_height) = (192, 128);
    let backend = fake(vec![entry]);
    let cfg = config(Codec::Av1, 192, 128, 30);
    let found = backend.probe_video_encoder(&cfg, None);
    let limits = first_accepted(&found).unwrap().limits.clone().unwrap();
    assert_eq!((limits.min_width, limits.min_height), (192, 128));
}

#[test]
fn oversize_is_rejected_with_the_width_reason_and_no_open() {
    let backend = fake(vec![encode_entry(Codec::H264, 1920, 1080, 60)]);
    let cfg = config(Codec::H264, 3840, 2160, 30);
    let found = backend.probe_video_encoder(&cfg, Some(EncodeProbe::for_config(&cfg, BUDGET)));
    assert!(first_accepted(&found).is_none());
    let rejection = found[0].rejection.as_ref().unwrap();
    assert_eq!(rejection.kind, RejectionKind::Unsupported);
    assert!(rejection.reason.contains("width"), "{}", rejection.reason);
    assert!(found[0].throughput.is_none());
}

#[test]
fn frame_rate_above_the_limit_is_rejected() {
    let backend = fake(vec![encode_entry(Codec::H264, 1920, 1080, 30)]);
    let cfg = config(Codec::H264, 640, 360, 60);
    let found = backend.probe_video_encoder(&cfg, None);
    let rejection = found[0].rejection.as_ref().unwrap();
    assert!(
        rejection.reason.contains("frame rate"),
        "{}",
        rejection.reason
    );
}

#[test]
fn exceeding_the_callers_budget_is_too_slow_and_names_both_times() {
    let mut caps = Capabilities::empty("fake");
    caps.entries = vec![encode_entry(Codec::H264, 1920, 1080, 60)];
    let mut script = Script::new(caps);
    script.latency_polls = u32::MAX;
    let backend = FakeBackend::shared(script);
    let cfg = config(Codec::H264, 640, 360, 30);
    let probe = EncodeProbe::for_config(&cfg, Duration::ZERO);
    let found = backend.probe_video_encoder(&cfg, Some(probe));
    let rejection = found[0].rejection.as_ref().unwrap();
    assert_eq!(rejection.kind, RejectionKind::TooSlow);
    assert!(
        rejection
            .reason
            .contains("within the 0 ms budget the caller gave, took"),
        "{}",
        rejection.reason
    );
}

#[test]
fn throughput_excludes_frame_synthesis_time() {
    let backend = fake(vec![encode_entry(Codec::H264, 4096, 4096, 60)]);
    let cfg = config(Codec::H264, 4096, 4096, 60);
    let found = backend.probe_video_encoder(&cfg, Some(EncodeProbe::for_config(&cfg, BUDGET)));
    assert!(found[0].accepted(), "{:?}", found[0].rejection);
}

#[test]
fn budget_excludes_frame_synthesis_time() {
    let mut caps = Capabilities::empty("fake");
    caps.entries = vec![encode_entry(Codec::H264, 4096, 4096, 60)];
    let mut script = Script::new(caps);
    script.latency_polls = 3;
    let backend = FakeBackend::shared(script);
    let cfg = config(Codec::H264, 4096, 4096, 30);
    let budget = Duration::from_secs(2);
    let found = backend.probe_video_encoder(&cfg, Some(EncodeProbe::for_config(&cfg, budget)));
    assert!(found[0].accepted(), "{:?}", found[0].rejection);
}

#[test]
fn missing_codec_is_not_present() {
    let backend = fake(vec![encode_entry(Codec::H264, 1920, 1080, 60)]);
    let cfg = config(Codec::Av1, 640, 360, 30);
    let found = backend.probe_video_encoder(&cfg, None);
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].rejection.as_ref().unwrap().kind,
        RejectionKind::NotPresent
    );
}

#[test]
fn empty_backend_has_no_hardware_encoder() {
    let backend = EmptyBackend::new("empty");
    let cfg = config(Codec::H264, 640, 360, 30);
    let found = backend.probe_video_encoder(&cfg, None);
    assert!(first_accepted(&found).is_none());
    assert_eq!(
        found[0].rejection.as_ref().unwrap().kind,
        RejectionKind::NotPresent
    );
}

#[test]
fn scripted_failure_is_a_driver_refusal() {
    let mut caps = Capabilities::empty("fake");
    caps.entries = vec![encode_entry(Codec::H264, 1920, 1080, 60)];
    let mut script = Script::new(caps);
    script.fail_at_submit = Some(1);
    let backend = FakeBackend::shared(script);
    let cfg = config(Codec::H264, 640, 360, 30);
    let found = backend.probe_video_encoder(&cfg, Some(EncodeProbe::for_config(&cfg, BUDGET)));
    assert_eq!(
        found[0].rejection.as_ref().unwrap().kind,
        RejectionKind::DriverRefuses
    );
}

#[cfg(target_os = "linux")]
#[test]
fn linux_backend_lists_each_part_in_order_with_its_verdict() {
    let wide = fake(vec![encode_entry(Codec::H264, 4096, 4096, 60)]);
    let narrow = fake(vec![encode_entry(Codec::H264, 640, 480, 60)]);
    let backend = LinuxBackend::from_parts(vec![narrow, wide]);
    let cfg = config(Codec::H264, 1920, 1080, 30);
    let found = backend.probe_video_encoder(&cfg, Some(EncodeProbe::for_config(&cfg, BUDGET)));
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(!found[0].accepted(), "{found:?}");
    assert!(found[1].accepted(), "{found:?}");
}
