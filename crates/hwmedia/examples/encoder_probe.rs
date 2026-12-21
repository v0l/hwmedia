use hwmedia::{explain, Codec, EncodeProbe, VideoEncoderConfig};

fn number(args: &[String], index: usize, default: u32) -> u32 {
    args.get(index)
        .and_then(|a| a.parse().ok())
        .unwrap_or(default)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("usage: encoder_probe [codec h264|hevc|av1] [width] [height] [fps] [measure 0|1]");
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
    let probe = (number(&args, 4, 1) != 0).then(|| EncodeProbe::for_config(&config));
    let backend = hwmedia::backend();
    let candidates = backend.probe_video_encoder(&config, probe);
    println!(
        "{} {}x{} @ {} fps on {}",
        config.codec,
        config.width,
        config.height,
        config.frame_rate_num,
        backend.name()
    );
    println!("{}", explain(&candidates));
    if !candidates.iter().any(|c| c.accepted()) {
        std::process::exit(2);
    }
}
