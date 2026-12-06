#![cfg(target_os = "macos")]

use std::time::{Duration, Instant};

use hwmedia_apple::{backend, io_surface_handle, open_encoder_with_options, EncoderOptions};
use hwmedia_core::{
    Chunk, Codec, Direction, Event, FrameData, Instance, Media, NativeKind, OutputPreference,
    Packaging, PixelFormat, Plane, RateControl, VideoDecoderConfig, VideoEncoderConfig,
    VideoEncoderInput, VideoFrame,
};

const W: u32 = 320;
const H: u32 = 240;
const STEP_US: i64 = 33_333;

fn frame(index: i64, format: PixelFormat) -> VideoFrame {
    let bytes = if format == PixelFormat::P010 { 2 } else { 1 };
    let stride = W as usize * bytes;
    let mut luma = vec![0u8; stride * H as usize];
    for y in 0..H as usize {
        for x in 0..W as usize {
            let v = ((x as i64 * 3 + y as i64 + index * 7) % 200 + 20) as u16;
            if bytes == 2 {
                let sample = v << 6;
                luma[y * stride + x * 2] = sample as u8;
                luma[y * stride + x * 2 + 1] = (sample >> 8) as u8;
            } else {
                luma[y * stride + x] = v as u8;
            }
        }
    }
    let chroma = vec![if bytes == 2 { 0x80 } else { 128u8 }; stride * H as usize / 2];
    let mut data = luma;
    data.extend(chroma);
    VideoFrame {
        width: W,
        height: H,
        pts_us: index * STEP_US,
        duration_us: Some(STEP_US),
        color: Default::default(),
        hdr: None,
        data: FrameData::Cpu {
            format,
            planes: vec![Plane { data, stride }],
        },
    }
}

fn encoder_config(codec: Codec, bit_depth: u8, packaging: Packaging) -> VideoEncoderConfig {
    VideoEncoderConfig {
        codec,
        width: W,
        height: H,
        frame_rate_num: 30,
        frame_rate_den: 1,
        bitrate_bps: 1_500_000,
        rate_control: RateControl::Vbr,
        bit_depth,
        packaging,
        ..Default::default()
    }
}

fn drain<I, O>(
    inst: &mut dyn Instance<Input = I, Output = O>,
    until_flush: hwmedia_core::FlushId,
) -> Vec<O> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut out = Vec::new();
    while Instant::now() < deadline {
        match inst.poll() {
            Some(Event::Output(o)) => out.push(o),
            Some(Event::Flushed(id)) if id == until_flush => return out,
            Some(Event::Error(e)) => panic!("{e}"),
            _ => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    panic!("flush never arrived");
}

fn encode(
    codec: Codec,
    bit_depth: u8,
    packaging: Packaging,
    reorder: bool,
    count: i64,
) -> Vec<Chunk> {
    let format = if bit_depth > 8 {
        PixelFormat::P010
    } else {
        PixelFormat::Nv12
    };
    let b = backend();
    let mut enc = open_encoder_with_options(
        b.as_ref(),
        encoder_config(codec, bit_depth, packaging),
        EncoderOptions {
            frame_reordering: reorder,
        },
    )
    .expect("open encoder");
    let mut sink = Vec::new();
    for i in 0..count {
        let mut input = VideoEncoderInput {
            frame: frame(i, format),
            key_frame: i == 0,
        };
        loop {
            match enc.submit(input) {
                Ok(()) => break,
                Err(e) => {
                    input = e.into_input();
                    if let Some(Event::Output(c)) = enc.poll() {
                        sink.push(c);
                    }
                }
            }
        }
    }
    let id = enc.flush().unwrap();
    sink.extend(drain(enc.as_mut(), id));
    enc.close();
    sink
}

fn decode(
    codec: Codec,
    bit_depth: u8,
    packaging: Packaging,
    output: OutputPreference,
    chunks: Vec<Chunk>,
) -> Vec<VideoFrame> {
    let b = backend();
    let mut dec = b
        .open_video_decoder(VideoDecoderConfig {
            codec,
            width: W,
            height: H,
            bit_depth,
            packaging,
            output,
            ..Default::default()
        })
        .expect("open decoder");
    let mut frames = Vec::new();
    for chunk in chunks {
        let mut input = chunk;
        loop {
            match dec.submit(input) {
                Ok(()) => break,
                Err(e) => {
                    input = e.into_input();
                    match dec.poll() {
                        Some(Event::Output(f)) => frames.push(f),
                        Some(Event::Error(e)) => panic!("{e}"),
                        _ => std::thread::sleep(Duration::from_millis(1)),
                    }
                }
            }
        }
    }
    let id = dec.flush().unwrap();
    frames.extend(drain(dec.as_mut(), id));
    dec.close();
    frames
}

fn available(codec: &Codec) -> bool {
    let caps = backend().capabilities();
    !caps.find(Media::Video, Direction::Encode, codec).is_empty()
        && !caps.find(Media::Video, Direction::Decode, codec).is_empty()
}

fn round_trip_with_reordering(codec: Codec) {
    if !available(&codec) {
        println!("skipped {codec}");
        return;
    }
    let count = 40;
    let chunks = encode(codec.clone(), 8, Packaging::AnnexB, true, count);
    assert_eq!(chunks.len() as i64, count);
    assert!(chunks[0].key);
    let pts: Vec<i64> = chunks.iter().map(|c| c.pts_us).collect();
    let mut sorted = pts.clone();
    sorted.sort();
    assert_ne!(pts, sorted, "the encoder produced no B frame reordering");
    let frames = decode(
        codec,
        8,
        Packaging::AnnexB,
        OutputPreference::Cpu(PixelFormat::Nv12),
        chunks,
    );
    let out: Vec<i64> = frames.iter().map(|f| f.pts_us).collect();
    let want: Vec<i64> = (0..count).map(|i| i * STEP_US).collect();
    assert_eq!(out, want, "presentation order broken");
    for f in &frames {
        assert_eq!((f.width, f.height), (W, H));
        match &f.data {
            FrameData::Cpu { format, planes } => {
                assert_eq!(*format, PixelFormat::Nv12);
                assert_eq!(planes.len(), 2);
                let luma_mean = planes[0].data.iter().map(|b| u64::from(*b)).sum::<u64>()
                    / planes[0].data.len() as u64;
                assert!(luma_mean > 20 && luma_mean < 230, "luma mean {luma_mean}");
            }
            FrameData::Native(_) => panic!("wanted CPU frame"),
        }
    }
}

#[test]
fn h264_b_frames_come_out_in_presentation_order() {
    round_trip_with_reordering(Codec::H264);
}

#[test]
fn hevc_b_frames_come_out_in_presentation_order() {
    round_trip_with_reordering(Codec::Hevc);
}

#[test]
fn length_prefixed_packaging_round_trips() {
    let chunks = encode(Codec::H264, 8, Packaging::LengthPrefixed, false, 12);
    let frames = decode(
        Codec::H264,
        8,
        Packaging::LengthPrefixed,
        OutputPreference::Any,
        chunks,
    );
    assert_eq!(frames.len(), 12);
}

#[test]
fn native_frames_are_io_surface_backed_and_outlive_the_decoder() {
    let chunks = encode(Codec::H264, 8, Packaging::AnnexB, false, 6);
    let frames = decode(
        Codec::H264,
        8,
        Packaging::AnnexB,
        OutputPreference::Native,
        chunks,
    );
    assert_eq!(frames.len(), 6);
    for f in &frames {
        match &f.data {
            FrameData::Native(n) => {
                assert_eq!(n.kind, NativeKind::CvPixelBuffer);
                assert!(
                    io_surface_handle(n).is_some(),
                    "no IOSurface behind the buffer"
                );
            }
            FrameData::Cpu { .. } => panic!("wanted native frame"),
        }
    }
}

#[test]
fn native_frame_can_feed_the_encoder_without_a_copy() {
    let chunks = encode(Codec::H264, 8, Packaging::AnnexB, false, 4);
    let frames = decode(
        Codec::H264,
        8,
        Packaging::AnnexB,
        OutputPreference::Native,
        chunks,
    );
    let b = backend();
    let mut enc = b
        .open_video_encoder(encoder_config(Codec::H264, 8, Packaging::AnnexB))
        .unwrap();
    for (i, f) in frames.into_iter().enumerate() {
        assert!(enc
            .submit(VideoEncoderInput {
                frame: f,
                key_frame: i == 0
            })
            .is_ok());
    }
    let id = enc.flush().unwrap();
    assert_eq!(drain(enc.as_mut(), id).len(), 4);
}

#[test]
fn hevc_ten_bit_round_trips_as_p010() {
    if !available(&Codec::Hevc) {
        return;
    }
    let chunks = encode(Codec::Hevc, 10, Packaging::AnnexB, false, 10);
    let frames = decode(
        Codec::Hevc,
        10,
        Packaging::AnnexB,
        OutputPreference::Cpu(PixelFormat::P010),
        chunks,
    );
    assert_eq!(frames.len(), 10);
    match &frames[0].data {
        FrameData::Cpu { format, planes } => {
            assert_eq!(*format, PixelFormat::P010);
            let sample = u16::from_le_bytes([planes[0].data[0], planes[0].data[1]]);
            assert!(sample >> 6 > 10, "10 bit luma looks empty: {sample}");
        }
        FrameData::Native(_) => panic!("wanted CPU frame"),
    }
}

#[test]
fn prores_decoder_opens_on_hardware() {
    let b = backend();
    if b.capabilities()
        .find(Media::Video, Direction::Decode, &Codec::ProRes)
        .is_empty()
    {
        return;
    }
    let mut dec = b
        .open_video_decoder(VideoDecoderConfig {
            codec: Codec::ProRes,
            width: 1920,
            height: 1080,
            ..Default::default()
        })
        .expect("open prores decoder");
    dec.close();
}

#[test]
fn av1_is_refused_when_the_probe_lists_nothing() {
    let b = backend();
    if !b
        .capabilities()
        .find(Media::Video, Direction::Decode, &Codec::Av1)
        .is_empty()
    {
        return;
    }
    let err = b
        .open_video_decoder(VideoDecoderConfig {
            codec: Codec::Av1,
            width: 640,
            height: 360,
            ..Default::default()
        })
        .err()
        .expect("refused");
    assert_eq!(err.kind, hwmedia_core::ErrorKind::Unsupported);
}

#[test]
fn reset_then_new_key_chunk_decodes_again() {
    let chunks = encode(Codec::H264, 8, Packaging::AnnexB, false, 8);
    let b = backend();
    let mut dec = b
        .open_video_decoder(VideoDecoderConfig {
            codec: Codec::H264,
            width: W,
            height: H,
            ..Default::default()
        })
        .unwrap();
    assert!(dec.submit(chunks[0].clone()).is_ok());
    dec.reset().unwrap();
    assert!(dec.submit(chunks[1].clone()).is_err());
    for c in &chunks {
        let mut input = c.clone();
        loop {
            match dec.submit(input) {
                Ok(()) => break,
                Err(e) => {
                    input = e.into_input();
                    let _ = dec.poll();
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }
    let id = dec.flush().unwrap();
    let out = drain(dec.as_mut(), id);
    assert!(out.len() >= 8);
}
