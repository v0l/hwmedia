#![cfg(all(target_os = "linux", feature = "v4l2"))]

use std::time::{Duration, Instant};

use hwmedia::v4l2::V4l2Backend;
use hwmedia::{
    Backend, Chunk, Codec, Event, OutputPreference, PixelFormat, SubmitError, VideoDecoder,
    VideoDecoderConfig,
};

const SMALL: &[u8] = include_bytes!("fixtures/v4l2/h264_b_640x360.h264");
const TALL: &[u8] = include_bytes!("fixtures/v4l2/h264_b_640x368.h264");
const RUNS: usize = 20;

#[path = "support/streams.rs"]
mod streams;

fn two_sizes() -> Vec<Chunk> {
    let stream = [SMALL, TALL].concat();
    let mut chunks = streams::annex_b_units(&stream, |header| header & 0x1f == 9, 1);
    for chunk in &mut chunks {
        chunk.key = chunk
            .data
            .windows(4)
            .any(|w| w[..3] == [0, 0, 1] && w[3] & 0x1f == 5);
    }
    chunks
}

fn drain(decoder: &mut Box<VideoDecoder>, got: &mut Vec<i64>) -> bool {
    let mut flushed = false;
    while let Some(event) = decoder.poll() {
        match event {
            Event::Output(frame) => got.push(frame.pts_us),
            Event::Flushed(_) => flushed = true,
            Event::Error(e) => panic!("{e}"),
            Event::FormatChanged(_) | Event::NeedMoreInput => {}
        }
    }
    flushed
}

fn decode(decoder: &mut Box<VideoDecoder>, chunks: &[Chunk]) -> Vec<i64> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut got = Vec::new();
    for chunk in chunks {
        let mut input = chunk.clone();
        loop {
            match decoder.submit(input) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => input = back,
                Err(SubmitError::Failed(e, _)) => panic!("{e}"),
            }
            assert!(!drain(decoder, &mut got), "flushed before the flush");
            assert!(Instant::now() < deadline, "stalled feeding");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(!drain(decoder, &mut got), "flushed before the flush");
    }
    decoder.flush().expect("flush");
    while !drain(decoder, &mut got) {
        assert!(Instant::now() < deadline, "no Flushed event");
        std::thread::sleep(Duration::from_millis(2));
    }
    got
}

#[test]
fn every_run_after_a_reset_gives_every_frame_across_a_size_change() {
    let Ok(device) = std::env::var("HWMEDIA_V4L2_DEVICE") else {
        eprintln!(
            "skipped: set HWMEDIA_V4L2_DEVICE=/dev/videoN on a machine with a stateful H.264 decoder"
        );
        return;
    };
    let backend = V4l2Backend::with_device(&device).expect("probe the stateful node");
    let mut decoder = backend
        .open_video_decoder(VideoDecoderConfig {
            codec: Codec::H264,
            width: 640,
            height: 360,
            output: OutputPreference::Cpu(PixelFormat::Nv12),
            allow_not_hardware: true,
            ..Default::default()
        })
        .expect("open");
    let chunks = two_sizes();
    let fed: Vec<i64> = chunks.iter().map(|c| c.pts_us).collect();
    assert_eq!(fed.len(), 120);
    let mut lost = Vec::new();
    for run in 0..RUNS {
        if run > 0 {
            decoder.reset().expect("reset");
        }
        let got = decode(&mut decoder, &chunks);
        let missing: Vec<i64> = fed.iter().copied().filter(|p| !got.contains(p)).collect();
        if !missing.is_empty() || got.len() != fed.len() {
            lost.push((run, got.len(), missing));
        }
    }
    assert!(lost.is_empty(), "(run, frames, missing pts): {lost:?}");
}
