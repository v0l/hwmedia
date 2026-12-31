#![cfg(target_os = "linux")]

use hwmedia::{Backend, LinuxBackend, Media};

const VIDEO_DRIVERS: [&str; 4] = ["libcuda", "libnvcuvid", "libva.so", "_drv_video"];

fn loaded_video_drivers() -> Vec<String> {
    std::fs::read_to_string("/proc/self/maps")
        .unwrap()
        .lines()
        .filter_map(|line| line.split_whitespace().nth(5))
        .filter(|path| VIDEO_DRIVERS.iter().any(|name| path.contains(name)))
        .map(str::to_string)
        .collect()
}

#[test]
fn an_audio_probe_opens_no_video_driver() {
    let backend = LinuxBackend::probe_for(Media::Audio);
    assert_eq!(loaded_video_drivers(), Vec::<String>::new());
    let audio_parts = usize::from(cfg!(feature = "webos"));
    assert!(backend.absent().len() <= audio_parts);
    assert!(backend
        .capabilities()
        .entries
        .iter()
        .all(|e| e.provider == "webos"));
}
