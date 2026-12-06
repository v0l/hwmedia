#![cfg(target_os = "linux")]

use hwmedia_core::{Backend, Codec, ErrorKind, VideoDecoderConfig, VideoEncoderConfig};
use hwmedia_linux::LinuxBackend;

#[test]
fn vaapi_only_machine_works_without_nvidia() {
    let vaapi = hwmedia_linux::VaapiBackend::probe();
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
    let one = hwmedia_linux::VaapiBackend::probe();
    let alone = one.capabilities().entries.len();
    let two = hwmedia_linux::VaapiBackend::probe();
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
