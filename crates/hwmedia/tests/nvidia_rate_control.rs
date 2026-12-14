#![cfg(all(target_os = "linux", target_pointer_width = "64"))]

use std::time::{Duration, Instant};

use hwmedia::NvidiaBackend;
use hwmedia::{
    Backend, Chunk, Codec, Direction, ErrorKind, Event, FrameData, Media, PixelFormat, Plane,
    RateControl, SubmitError, VideoEncoderConfig, VideoEncoderInput, VideoFrame,
};

const W: u32 = 640;
const H: u32 = 360;
const FPS: u32 = 30;
const FRAMES: u32 = 60;
const REPEATS: usize = 3;
const LOW_TARGET: u32 = 1_000_000;
const HIGH_TARGET: u32 = 4_000_000;
const DEADLINE: Duration = Duration::from_secs(60);

fn watchdog() {
    std::thread::spawn(|| {
        std::thread::sleep(DEADLINE + Duration::from_secs(15));
        eprintln!("watchdog: the test exceeded its deadline");
        std::process::exit(86);
    });
}

fn backend() -> Option<NvidiaBackend> {
    if std::env::var_os("HWMEDIA_GPU_TESTS").is_none() {
        println!("skipped: set HWMEDIA_GPU_TESTS=1 and run under gpu-run 1");
        return None;
    }
    watchdog();
    match NvidiaBackend::probe_ordinal(0) {
        Ok(b) => Some(b),
        Err(e) => {
            println!("skipped: {e}");
            None
        }
    }
}

fn source(n: u32) -> VideoFrame {
    let (w, h) = (W as usize, H as usize);
    let mut data = vec![128u8; w * h * 3 / 2];
    let mut state = 0x9e37_79b9u32;
    for y in 0..h {
        for x in 0..w {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (state >> 28) as usize;
            let moving = (x + n as usize * 4) * 200 / w + y * 40 / h;
            data[y * w + x] = (16 + (moving + noise) % 220) as u8;
        }
    }
    VideoFrame {
        width: W,
        height: H,
        pts_us: i64::from(n) * 1_000_000 / i64::from(FPS),
        duration_us: None,
        color: Default::default(),
        hdr: None,
        data: FrameData::Cpu {
            format: PixelFormat::Nv12,
            planes: vec![Plane { data, stride: w }],
        },
    }
}

fn encode(backend: &NvidiaBackend, config: VideoEncoderConfig) -> Vec<Chunk> {
    let mut encoder = backend.open_video_encoder(config).expect("open encoder");
    let deadline = Instant::now() + DEADLINE;
    let mut chunks = Vec::new();
    for n in 0..FRAMES {
        let mut input = VideoEncoderInput {
            frame: source(n),
            key_frame: n == 0,
        };
        loop {
            assert!(Instant::now() < deadline, "encode timed out");
            match encoder.submit(input) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => {
                    input = back;
                    if let Some(Event::Output(c)) = encoder.poll() {
                        chunks.push(c);
                    }
                }
                Err(SubmitError::Failed(e, _)) => panic!("{e}"),
            }
        }
    }
    let id = encoder.flush().unwrap();
    loop {
        assert!(Instant::now() < deadline, "flush timed out");
        match encoder.poll() {
            Some(Event::Output(c)) => chunks.push(c),
            Some(Event::Flushed(got)) if got == id => break,
            Some(Event::Error(e)) => panic!("{e}"),
            _ => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    encoder.close();
    chunks
}

fn config(codec: &Codec, rate_control: RateControl, bitrate_bps: u32) -> VideoEncoderConfig {
    VideoEncoderConfig {
        codec: codec.clone(),
        width: W,
        height: H,
        frame_rate_num: FPS,
        frame_rate_den: 1,
        bitrate_bps,
        rate_control,
        key_interval: Some(FRAMES),
        ..Default::default()
    }
}

fn bitrate(chunks: &[Chunk]) -> f64 {
    let bits: u64 = chunks.iter().map(|c| c.data.len() as u64 * 8).sum();
    bits as f64 * f64::from(FPS) / chunks.len() as f64
}

fn runs(backend: &NvidiaBackend, config: &VideoEncoderConfig) -> Vec<f64> {
    (0..REPEATS)
        .map(|_| bitrate(&encode(backend, config.clone())))
        .collect()
}

fn spread(values: &[f64]) -> f64 {
    let max = values.iter().cloned().fold(f64::MIN, f64::max);
    let min = values.iter().cloned().fold(f64::MAX, f64::min);
    max - min
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

fn offered(backend: &NvidiaBackend, config: &VideoEncoderConfig) -> bool {
    backend
        .capabilities()
        .check(Media::Video, Direction::Encode, config)
        .is_ok()
}

fn expected_layer(index: usize, layers: usize) -> u8 {
    let period = 1usize << (layers - 1);
    if index.is_multiple_of(period) {
        0
    } else {
        (layers - 1 - index.trailing_zeros() as usize) as u8
    }
}

#[test]
fn temporal_layer_ids_follow_the_dyadic_pattern_or_are_refused() {
    let Some(backend) = backend() else {
        return;
    };
    let mut layered = 0;
    for codec in [Codec::H264, Codec::Hevc, Codec::Av1] {
        let offered_layers = backend
            .capabilities()
            .find(Media::Video, Direction::Encode, &codec)
            .iter()
            .map(|e| e.max_temporal_layers)
            .max()
            .unwrap_or(0);
        println!("{} reports {offered_layers} temporal layers", codec.name());
        for layers in [1u8, 2, 3, 4, 5] {
            let mut cfg = config(&codec, RateControl::Cbr, 2_000_000);
            cfg.temporal_layers = layers;
            if layers > offered_layers.max(1) {
                assert!(!offered(&backend, &cfg), "{} {layers}", codec.name());
                let refusal = backend
                    .open_video_encoder(cfg)
                    .err()
                    .expect("more layers than reported must not open");
                assert_eq!(refusal.kind, ErrorKind::Unsupported);
                println!("{} {layers} layers: refused", codec.name());
                continue;
            }
            let chunks = encode(&backend, cfg);
            assert_eq!(chunks.len(), FRAMES as usize);
            let ids: Vec<Option<u8>> = chunks.iter().map(|c| c.temporal_layer).collect();
            if layers == 1 {
                assert!(ids.iter().all(Option::is_none), "{ids:?}");
                continue;
            }
            for (n, id) in ids.iter().enumerate() {
                assert_eq!(
                    *id,
                    Some(expected_layer(n, usize::from(layers))),
                    "{} {layers} layers, chunk {n}: {ids:?}",
                    codec.name()
                );
            }
            println!(
                "{} {layers} layers: {:?}",
                codec.name(),
                &ids[..2usize.pow(u32::from(layers))]
            );
            layered += 1;
        }
    }
    assert!(layered > 0, "no codec offered temporal layers");
}

#[test]
fn rate_control_modes_follow_their_documented_relations() {
    let Some(backend) = backend() else {
        return;
    };
    for codec in [Codec::H264, Codec::Hevc, Codec::Av1] {
        let name = codec.name();
        for mode in [
            RateControl::Cbr,
            RateControl::Vbr,
            RateControl::ConstantQuality,
        ] {
            let low = config(&codec, mode, LOW_TARGET);
            let high = config(&codec, mode, HIGH_TARGET);
            if !offered(&backend, &low) {
                let refusal = backend
                    .open_video_encoder(low)
                    .err()
                    .expect("a refused mode must not open");
                assert_eq!(refusal.kind, ErrorKind::Unsupported);
                println!("{name} {mode:?}: refused");
                continue;
            }
            let low_runs = runs(&backend, &low);
            let high_runs = runs(&backend, &high);
            let noise = spread(&low_runs).max(spread(&high_runs));
            let (low_mean, high_mean) = (mean(&low_runs), mean(&high_runs));
            println!(
                "{name} {mode:?}: run to run spread {noise} bit/s, {low_mean} bit/s for a {LOW_TARGET} target, {high_mean} bit/s for a {HIGH_TARGET} target"
            );
            match mode {
                RateControl::ConstantQuality => {
                    assert!(
                        (high_mean - low_mean).abs() <= noise,
                        "{name} constant QP must ignore the bitrate target: {low_mean} against {high_mean}"
                    );
                }
                _ => {
                    assert!(
                        high_mean - low_mean > noise,
                        "{name} {mode:?} must follow the bitrate target: {low_mean} against {high_mean}"
                    );
                    assert!(
                        low_mean <= f64::from(LOW_TARGET) + noise
                            && high_mean <= f64::from(HIGH_TARGET) + noise,
                        "{name} {mode:?} went over its target"
                    );
                }
            }
        }
    }
}
