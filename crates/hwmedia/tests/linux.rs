#![cfg(target_os = "linux")]

use hwmedia::LinuxBackend;
use hwmedia::{Backend, Codec, ErrorKind, VideoDecoderConfig, VideoEncoderConfig};

#[test]
fn vaapi_only_machine_works_without_nvidia() {
    let vaapi = hwmedia::VaapiBackend::probe();
    if vaapi.capabilities().entries.is_empty() {
        println!("skipped: {}", vaapi.status());
        return;
    }
    let backend = LinuxBackend::from_parts(vec![std::sync::Arc::new(vaapi)]);
    let config = VideoDecoderConfig {
        codec: Codec::H264,
        width: 640,
        height: 360,
        ..Default::default()
    };
    assert!(backend.open_video_decoder(config).is_ok());
}

#[test]
fn merged_parts_have_no_duplicate_entries() {
    let one = hwmedia::VaapiBackend::probe();
    let alone = one.capabilities().entries.len();
    let two = hwmedia::VaapiBackend::probe();
    let backend =
        LinuxBackend::from_parts(vec![std::sync::Arc::new(one), std::sync::Arc::new(two)]);
    assert_eq!(backend.capabilities().entries.len(), alone);
}

#[test]
fn machine_without_hardware_reports_no_hardware() {
    let backend = LinuxBackend::from_parts(Vec::new());
    assert!(backend.capabilities().entries.is_empty());
    let decoder = VideoDecoderConfig {
        codec: Codec::H264,
        width: 640,
        height: 360,
        ..Default::default()
    };
    match backend.open_video_decoder(decoder) {
        Err(e) => assert_eq!(e.kind, ErrorKind::NoHardware),
        Ok(_) => panic!("opened a decoder with no hardware"),
    }
    let encoder = VideoEncoderConfig {
        codec: Codec::H264,
        width: 640,
        height: 360,
        frame_rate_num: 30,
        frame_rate_den: 1,
        bitrate_bps: 1_000_000,
        ..Default::default()
    };
    match backend.open_video_encoder(encoder) {
        Err(e) => assert_eq!(e.kind, ErrorKind::NoHardware),
        Ok(_) => panic!("opened an encoder with no hardware"),
    }
}

fn part(
    name: &str,
    codec: Codec,
    implementation: hwmedia::Implementation,
    size: u32,
) -> std::sync::Arc<dyn Backend> {
    let mut caps = hwmedia::Capabilities::empty(name);
    let mut entry = hwmedia::CodecCaps::new(
        hwmedia::Media::Video,
        hwmedia::Direction::Decode,
        codec,
        implementation,
    );
    entry.max_width = size;
    entry.max_height = size;
    entry.max_instances = 2;
    entry.bit_depths = vec![8];
    entry.chroma_formats = vec![hwmedia::ChromaFormat::Yuv420];
    caps.entries.push(entry);
    hwmedia::fake::FakeBackend::shared(hwmedia::fake::Script::new(caps))
}

fn h264(size: u32) -> VideoDecoderConfig {
    VideoDecoderConfig {
        codec: Codec::H264,
        width: size,
        height: size,
        ..Default::default()
    }
}

#[test]
fn union_names_the_provider_of_each_entry() {
    let backend = LinuxBackend::from_parts(vec![
        part(
            "nvidia",
            Codec::H264,
            hwmedia::Implementation::Hardware,
            4096,
        ),
        part(
            "vaapi",
            Codec::Hevc,
            hwmedia::Implementation::Hardware,
            4096,
        ),
    ]);
    let caps = backend.capabilities();
    let providers: Vec<(String, String)> = caps
        .entries
        .iter()
        .map(|e| (e.codec.name().to_string(), e.provider.clone()))
        .collect();
    assert!(providers.contains(&("h264".to_string(), "nvidia".to_string())));
    assert!(providers.contains(&("hevc".to_string(), "vaapi".to_string())));
}

#[test]
fn open_routes_to_the_part_that_fits_the_size() {
    let backend = LinuxBackend::from_parts(vec![
        part(
            "small",
            Codec::H264,
            hwmedia::Implementation::Hardware,
            1280,
        ),
        part("big", Codec::H264, hwmedia::Implementation::Hardware, 4096),
    ]);
    assert!(backend.open_video_decoder(h264(1280)).is_ok());
    assert!(backend.open_video_decoder(h264(3840)).is_ok());
    let err = backend.open_video_decoder(h264(8192)).err().unwrap();
    assert_eq!(err.kind, ErrorKind::Unsupported);
}

#[test]
fn an_unverified_part_is_not_routed_to_without_consent() {
    let backend = LinuxBackend::from_parts(vec![part(
        "v4l2",
        Codec::H264,
        hwmedia::Implementation::Unverified,
        1920,
    )]);
    let err = backend.open_video_decoder(h264(1280)).err().unwrap();
    assert_eq!(err.kind, ErrorKind::NoHardware);
    assert!(err.message.contains("not yet verified"));
    let mut config = h264(1280);
    config.allow_not_hardware = true;
    assert!(backend.open_video_decoder(config).is_ok());
}

#[test]
fn nothing_has_the_codec_is_unsupported_with_a_reason() {
    let backend = LinuxBackend::from_parts(vec![part(
        "nvidia",
        Codec::Hevc,
        hwmedia::Implementation::Hardware,
        4096,
    )]);
    let err = backend.open_video_decoder(h264(1280)).err().unwrap();
    assert_eq!(err.kind, ErrorKind::Unsupported);
    assert!(!err.message.is_empty());
}
