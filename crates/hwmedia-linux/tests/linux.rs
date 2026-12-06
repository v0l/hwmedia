#![cfg(target_os = "linux")]

use hwmedia_core::{Backend, Codec, ErrorKind, VideoDecoderConfig, VideoEncoderConfig};
use hwmedia_linux::LinuxBackend;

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
