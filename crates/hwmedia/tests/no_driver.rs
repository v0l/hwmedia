#![cfg(all(target_os = "linux", target_pointer_width = "64"))]

use hwmedia::NvidiaBackend;
use hwmedia::{Backend, Codec, Direction, ErrorKind, Media, VideoEncoderConfig};

const MISSING: &[&str] = &["libhwmedia-missing-driver.so.0"];

#[test]
fn missing_libcuda_is_no_hardware() {
    let result = NvidiaBackend::probe_with_libraries(0, MISSING, MISSING, MISSING);
    assert_eq!(result.err().expect("must fail").kind, ErrorKind::NoHardware);
}

fn gpu_tests() -> bool {
    std::env::var_os("HWMEDIA_GPU_TESTS").is_some()
}

#[test]
fn missing_video_libraries_is_no_hardware() {
    if !gpu_tests() {
        return;
    }
    let result = NvidiaBackend::probe_with_libraries(0, &["libcuda.so.1"], MISSING, MISSING);
    assert_eq!(result.err().expect("must fail").kind, ErrorKind::NoHardware);
}

#[test]
fn missing_encode_library_leaves_no_encoder() {
    if !gpu_tests() {
        return;
    }
    let backend =
        NvidiaBackend::probe_with_libraries(0, &["libcuda.so.1"], &["libnvcuvid.so.1"], MISSING)
            .expect("decode only probe");
    let caps = backend.capabilities();
    assert!(caps
        .find(Media::Video, Direction::Encode, &Codec::H264)
        .is_empty());
    assert!(!caps
        .find(Media::Video, Direction::Decode, &Codec::H264)
        .is_empty());
    let config = VideoEncoderConfig {
        codec: Codec::H264,
        width: 640,
        height: 360,
        frame_rate_num: 30,
        frame_rate_den: 1,
        bitrate_bps: 1_000_000,
        ..Default::default()
    };
    let error = backend
        .open_video_encoder(config)
        .err()
        .expect("no encoder");
    assert_eq!(error.kind, ErrorKind::Unsupported);
}
