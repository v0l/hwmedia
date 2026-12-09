#![cfg(target_os = "linux")]

use std::time::{Duration, Instant};

use hwmedia::{
    Backend, Chunk, Codec, Event, OutputPreference, PixelFormat, SubmitError, VaapiBackend,
    VideoDecoderConfig,
};

fn units(stream: &[u8]) -> Vec<Chunk> {
    let mut starts = Vec::new();
    let mut at = 0;
    while at + 4 < stream.len() {
        if stream[at..at + 3] == [0, 0, 1] {
            if stream[at + 3] & 0x1f == 9 {
                starts.push(if at > 0 && stream[at - 1] == 0 {
                    at - 1
                } else {
                    at
                });
            }
            at += 3;
        } else {
            at += 1;
        }
    }
    starts
        .iter()
        .enumerate()
        .map(|(n, s)| {
            let end = starts.get(n + 1).copied().unwrap_or(stream.len());
            Chunk::new(stream[*s..end].to_vec(), n as i64 * 33_333, n % 30 == 0)
        })
        .collect()
}

#[test]
fn nvidia_vaapi_decode_latency_distribution() {
    let (Some(path), Some(bus)) = (
        std::env::var_os("HWMEDIA_TIMING_STREAM"),
        std::env::var("HWMEDIA_VULKAN_PCI").ok(),
    ) else {
        println!("skipped: set HWMEDIA_TIMING_STREAM (1080p Annex B H.264 with AUDs) and HWMEDIA_VULKAN_PCI");
        return;
    };
    let node = format!("/dev/dri/by-path/pci-{bus}-render");
    let backend = VaapiBackend::probe_node(&node);
    let mut decoder = match backend.open_video_decoder(VideoDecoderConfig {
        codec: Codec::H264,
        width: 1920,
        height: 1080,
        output: OutputPreference::Cpu(PixelFormat::Nv12),
        ..Default::default()
    }) {
        Ok(d) => d,
        Err(e) => {
            println!("open refused: {e}");
            return;
        }
    };
    let mut latencies = Vec::new();
    let mut failure = None;
    'outer: for chunk in units(&std::fs::read(path).expect("stream")) {
        let sent = Instant::now();
        let mut input = chunk;
        loop {
            match decoder.submit(input) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => input = back,
                Err(SubmitError::Failed(e, _)) => {
                    failure = Some(e);
                    break 'outer;
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        loop {
            match decoder.poll() {
                Some(Event::Output(_)) => {
                    latencies.push(sent.elapsed().as_secs_f64() * 1000.0);
                    break;
                }
                Some(Event::Error(e)) => {
                    failure = Some(e);
                    break 'outer;
                }
                Some(_) => {}
                None => {
                    if sent.elapsed() > Duration::from_secs(30) {
                        break 'outer;
                    }
                    std::thread::sleep(Duration::from_micros(200));
                }
            }
        }
    }
    if let Some(e) = failure {
        println!("decode failed after {} frames: {e}", latencies.len());
    }
    latencies.sort_by(|a, b| a.partial_cmp(b).unwrap());
    if latencies.is_empty() {
        return;
    }
    let at = |q: f64| latencies[((latencies.len() - 1) as f64 * q) as usize];
    println!(
        "frames {} p50 {:.2} ms p99 {:.2} ms max {:.2} ms",
        latencies.len(),
        at(0.5),
        at(0.99),
        latencies[latencies.len() - 1]
    );
}
