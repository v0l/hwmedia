use std::time::Duration;

use hwmedia::{explain, Codec, EncodeProbe, VideoEncoderConfig};

fn number(args: &[String], index: usize, default: u32) -> u32 {
    args.get(index)
        .and_then(|a| a.parse().ok())
        .unwrap_or(default)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "usage: encoder_probe [codec h264|hevc|av1] [width] [height] [fps] [budget_ms, 0 skips the measurement]"
        );
        return;
    }
    let codec = match args.first().map(String::as_str).unwrap_or("h264") {
        "hevc" => Codec::Hevc,
        "av1" => Codec::Av1,
        _ => Codec::H264,
    };
    let config = VideoEncoderConfig {
        codec,
        width: number(&args, 1, 1280),
        height: number(&args, 2, 720),
        frame_rate_num: number(&args, 3, 30),
        frame_rate_den: 1,
        bitrate_bps: 4_000_000,
        ..Default::default()
    };
    let budget_ms = number(&args, 4, 10_000);
    let probe = (budget_ms != 0)
        .then(|| EncodeProbe::for_config(&config, Duration::from_millis(u64::from(budget_ms))));
    let backend = hwmedia::backend();
    let candidates = backend.probe_video_encoder(&config, probe);
    println!(
        "{} {}x{} @ {} fps on {}, budget {} ms",
        config.codec,
        config.width,
        config.height,
        config.frame_rate_num,
        backend.name(),
        budget_ms
    );
    println!("{}", explain(&candidates));
    if !candidates.iter().any(|c| c.accepted()) {
        std::process::exit(2);
    }
}
