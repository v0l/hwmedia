#![cfg(target_os = "windows")]

use std::time::{Duration, Instant};

use hwmedia::{
    Codec, Direction, ErrorKind, Event, FrameData, Media, OutputPreference, PixelFormat,
    SubmitError, VideoDecoderConfig, VideoFrame,
};

#[path = "support/streams.rs"]
mod streams;

const WAIT: Duration = Duration::from_secs(20);

struct Stream {
    codec: Codec,
    depth: u8,
    size: (u32, u32),
    data: &'static [u8],
    reference: &'static [u8],
}

fn references() -> Vec<Stream> {
    let stream = |codec, depth, size, data, reference| Stream {
        codec,
        depth,
        size,
        data,
        reference,
    };
    vec![
        stream(
            Codec::Hevc,
            10,
            (192, 160),
            include_bytes!("fixtures/hevc_10.h265"),
            include_bytes!("fixtures/hevc_10.p010"),
        ),
        stream(
            Codec::Vp9,
            10,
            (192, 160),
            include_bytes!("fixtures/vp9_10.ivf"),
            include_bytes!("fixtures/vp9_10.p010"),
        ),
        stream(
            Codec::Av1,
            8,
            (192, 160),
            include_bytes!("fixtures/av1_8.ivf"),
            include_bytes!("fixtures/av1_8.nv12"),
        ),
        stream(
            Codec::Av1,
            10,
            (192, 160),
            include_bytes!("fixtures/av1_10.ivf"),
            include_bytes!("fixtures/av1_10.p010"),
        ),
    ]
}

fn units(codec: &Codec, data: &[u8]) -> Vec<hwmedia::Chunk> {
    match codec {
        Codec::H264 => streams::annex_b_units(data, |h| h & 0x1f == 9, 1),
        Codec::Hevc => streams::hevc_units(data, streams::FRAME_US),
        _ => streams::ivf_units(data),
    }
}

fn offered(codec: &Codec, depth: u8) -> bool {
    hwmedia::windows::backend()
        .capabilities()
        .find(Media::Video, Direction::Decode, codec)
        .iter()
        .any(|entry| entry.bit_depths.contains(&depth))
}

fn config(codec: Codec, depth: u8, (width, height): (u32, u32)) -> VideoDecoderConfig {
    VideoDecoderConfig {
        codec,
        width,
        height,
        bit_depth: depth,
        output: OutputPreference::Cpu(if depth == 10 {
            PixelFormat::P010
        } else {
            PixelFormat::Nv12
        }),
        ..Default::default()
    }
}

fn decode(
    config: VideoDecoderConfig,
    chunks: Vec<hwmedia::Chunk>,
) -> Result<Vec<VideoFrame>, hwmedia::Error> {
    let mut decoder = hwmedia::windows::backend().open_video_decoder(config)?;
    let deadline = Instant::now() + WAIT;
    let mut frames = Vec::new();
    let mut flush = None;
    let mut chunks = chunks.into_iter();
    let mut held = chunks.next();
    loop {
        match held.take() {
            Some(chunk) => match decoder.submit(chunk) {
                Ok(()) => held = chunks.next(),
                Err(SubmitError::Full(back)) => held = Some(back),
                Err(SubmitError::Failed(e, _)) => return Err(e),
            },
            None if flush.is_none() => flush = Some(decoder.flush()?),
            None => {}
        }
        while let Some(event) = decoder.poll() {
            match event {
                Event::Output(frame) => frames.push(frame),
                Event::Error(e) => return Err(e),
                Event::Flushed(id) if Some(id) == flush => return Ok(frames),
                _ => {}
            }
        }
        assert!(Instant::now() < deadline, "the decoder stopped answering");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn bytes(frames: &[VideoFrame]) -> Vec<u8> {
    let mut out = Vec::new();
    for frame in frames {
        let FrameData::Cpu { planes, .. } = &frame.data else {
            panic!("asked for CPU frames");
        };
        for plane in planes {
            out.extend_from_slice(&plane.data);
        }
    }
    out
}

#[test]
fn every_offered_depth_decodes_bit_exact() {
    for stream in references() {
        let (codec, depth) = (stream.codec.clone(), stream.depth);
        let decoded = decode(
            config(codec.clone(), depth, stream.size),
            units(&codec, stream.data),
        );
        if !offered(&codec, depth) {
            let e = decoded.expect_err("a depth the probe does not offer was opened");
            assert_eq!(e.kind, ErrorKind::Unsupported, "{codec} {depth} bit: {e}");
            continue;
        }
        let frames = decoded.unwrap_or_else(|e| panic!("{codec} {depth} bit: {e}"));
        assert!(
            bytes(&frames) == stream.reference,
            "{codec} {depth} bit: pixels differ from the reference"
        );
    }
}

#[test]
fn streams_the_decoder_cannot_take_are_refused_without_a_hang() {
    let cases: [(Codec, u8, &[u8]); 5] = [
        (Codec::H264, 8, include_bytes!("fixtures/h264_422.h264")),
        (Codec::Hevc, 8, include_bytes!("fixtures/hevc_444.h265")),
        (Codec::Vp9, 8, include_bytes!("fixtures/vp9_444.ivf")),
        (Codec::Hevc, 8, include_bytes!("fixtures/hevc_10.h265")),
        (Codec::Hevc, 10, include_bytes!("fixtures/hevc_b.h265")),
    ];
    for (codec, depth, data) in cases {
        if !offered(&codec, depth) {
            eprintln!("skipped {codec} {depth} bit: not offered on this machine");
            continue;
        }
        let e = decode(config(codec.clone(), depth, (128, 96)), units(&codec, data))
            .expect_err("a stream the decoder cannot take was decoded");
        assert_eq!(e.kind, ErrorKind::Unsupported, "{codec} {depth} bit: {e}");
    }
}
