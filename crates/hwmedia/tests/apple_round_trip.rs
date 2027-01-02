#![cfg(any(target_os = "macos", target_os = "ios"))]

#[path = "support/streams.rs"]
mod streams;

use std::time::{Duration, Instant};

use hwmedia::apple::{EncoderOptions, backend, io_surface_handle, open_encoder_with_options};
use hwmedia::{
    Chunk, Codec, Direction, ErrorKind, Event, FrameData, Instance, Media, NativeKind,
    OutputPreference, Packaging, PixelFormat, Plane, RateControl, SubmitError, VideoDecoderConfig,
    VideoEncoderConfig, VideoEncoderInput, VideoFrame,
};

const W: u32 = 320;
const H: u32 = 240;
const STEP_US: i64 = 33_333;

fn frame(index: i64, format: PixelFormat) -> VideoFrame {
    sized_frame(W, H, index, format)
}

fn sized_frame(width: u32, height: u32, index: i64, format: PixelFormat) -> VideoFrame {
    let bytes = if matches!(
        format,
        PixelFormat::P010 | PixelFormat::P210 | PixelFormat::I444P16
    ) {
        2
    } else {
        1
    };
    let stride = width as usize * bytes;
    let mut luma = vec![0u8; stride * height as usize];
    for y in 0..height as usize {
        for x in 0..width as usize {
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
    let chroma_rows = if matches!(format, PixelFormat::P210 | PixelFormat::I444P16) {
        height as usize
    } else {
        height as usize / 2
    };
    let chroma = vec![128u8; stride * chroma_rows];
    let chroma = if bytes == 2 {
        chroma.chunks(2).flat_map(|_| [0x00, 0x80]).collect()
    } else {
        chroma
    };
    let mut data = luma;
    data.extend(chroma);
    VideoFrame {
        width,
        height,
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
    until_flush: hwmedia::FlushId,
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
    let mut enc = open_encoder_with_options(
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
    if !available(&Codec::H264) {
        println!("skipped h264");
        return;
    }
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
    if !available(&Codec::H264) {
        println!("skipped h264");
        return;
    }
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
    if !available(&Codec::H264) {
        println!("skipped h264");
        return;
    }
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
        assert!(
            enc.submit(VideoEncoderInput {
                frame: f,
                key_frame: i == 0
            })
            .is_ok()
        );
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

fn temporal_ids(codec: &Codec, chunks: &[Chunk]) -> Vec<u8> {
    let mut ids = Vec::new();
    for chunk in chunks {
        for nal in hwmedia::apple::split_annex_b(&chunk.data) {
            match codec {
                Codec::Hevc => {
                    let kind = (nal[0] >> 1) & 0x3f;
                    if kind < 32 {
                        ids.push((nal[1] & 7) - 1);
                    }
                }
                _ => {
                    let kind = nal[0] & 0x1f;
                    if kind == 1 || kind == 5 {
                        ids.push((nal[0] >> 5) & 3);
                    }
                }
            }
        }
    }
    ids
}

fn layered_encode(codec: Codec, layers: u8) -> Option<Vec<Chunk>> {
    let b = backend();
    println!(
        "{codec} max_temporal_layers per probe: {:?}",
        b.capabilities()
            .find(Media::Video, Direction::Encode, &codec)
            .iter()
            .map(|e| e.max_temporal_layers)
            .collect::<Vec<_>>()
    );
    let mut config = encoder_config(codec, 8, Packaging::AnnexB);
    config.temporal_layers = layers;
    let mut enc = match b.open_video_encoder(config) {
        Ok(e) => e,
        Err(e) => {
            assert_eq!(e.kind, hwmedia::ErrorKind::Unsupported);
            return None;
        }
    };
    let mut sink = Vec::new();
    for i in 0..32 {
        let mut input = VideoEncoderInput {
            frame: frame(i, PixelFormat::Nv12),
            key_frame: i == 0,
        };
        while let Err(e) = enc.submit(input) {
            input = e.into_input();
            if let Some(Event::Output(c)) = enc.poll() {
                sink.push(c);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let id = enc.flush().unwrap();
    sink.extend(drain(enc.as_mut(), id));
    Some(sink)
}

#[test]
fn hevc_temporal_layers_are_carried_or_refused() {
    if !available(&Codec::Hevc) {
        return;
    }
    let Some(chunks) = layered_encode(Codec::Hevc, 2) else {
        return;
    };
    let ids = temporal_ids(&Codec::Hevc, &chunks);
    println!("hevc temporal ids: {ids:?}");
    assert!(ids.contains(&1), "no frame carries temporal id 1: {ids:?}");
    assert!(ids.contains(&0));
}

#[test]
fn h264_temporal_layers_are_carried_or_refused() {
    if !available(&Codec::H264) {
        return;
    }
    let Some(chunks) = layered_encode(Codec::H264, 2) else {
        return;
    };
    let refs = temporal_ids(&Codec::H264, &chunks);
    println!("h264 nal_ref_idc: {refs:?}");
    assert!(
        refs.contains(&0),
        "no non reference frame, so no upper layer: {refs:?}"
    );
}

#[test]
fn single_layer_output_has_one_temporal_id() {
    if !available(&Codec::Hevc) {
        return;
    }
    let chunks = layered_encode(Codec::Hevc, 1).unwrap();
    let ids = temporal_ids(&Codec::Hevc, &chunks);
    assert!(ids.iter().all(|i| *i == 0), "{ids:?}");
}

#[test]
fn prores_real_frames_decode_and_match_ffmpeg() {
    if !available_decode(&Codec::ProRes) {
        println!("skipped: no hardware prores decode");
        return;
    }
    let (w, h) = (160usize, 96usize);
    let reference = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/ref.yuv"
    ))
    .unwrap();
    let per_frame = w * h * 2 * 2;
    let chunks: Vec<Chunk> = (1..=4)
        .map(|n| {
            let data = std::fs::read(format!(
                "{}/tests/fixtures/f{n}.prores",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap();
            Chunk::new(data, (n - 1) * STEP_US, true)
        })
        .collect();
    let b = backend();
    let mut dec = b
        .open_video_decoder(VideoDecoderConfig {
            codec: Codec::ProRes,
            width: w as u32,
            height: h as u32,
            bit_depth: 10,
            chroma: hwmedia::ChromaFormat::Yuv422,
            output: OutputPreference::Cpu(PixelFormat::P210),
            ..Default::default()
        })
        .expect("open prores decoder");
    for c in chunks {
        assert!(dec.submit(c).is_ok());
    }
    let id = dec.flush().unwrap();
    let frames = drain(dec.as_mut(), id);
    assert_eq!(frames.len(), 4);
    let mut worst = 0u32;
    let mut worst_chroma = 0u32;
    let mut total_chroma = 0u64;
    let mut total = 0u64;
    let mut count = 0u64;
    for (n, f) in frames.iter().enumerate() {
        assert_eq!((f.width as usize, f.height as usize), (w, h));
        assert_eq!(f.pts_us, n as i64 * STEP_US);
        let FrameData::Cpu { format, planes } = &f.data else {
            panic!("wanted CPU frame");
        };
        assert_eq!(*format, PixelFormat::P210);
        for y in 0..h {
            for x in 0..w {
                let sample = |plane: &Plane, x: usize| {
                    u16::from_le_bytes([
                        plane.data[y * plane.stride + x * 2],
                        plane.data[y * plane.stride + x * 2 + 1],
                    ]) >> 6
                };
                let reference_at = |index: usize| {
                    let at = n * per_frame + index * 2;
                    u16::from_le_bytes([reference[at], reference[at + 1]])
                };
                let luma = sample(&planes[0], x).abs_diff(reference_at(y * w + x));
                let interleaved = sample(&planes[1], x);
                let plane_start = w * h + (x % 2) * (w / 2 * h);
                let chroma = interleaved.abs_diff(reference_at(plane_start + y * (w / 2) + x / 2));
                worst = worst.max(u32::from(luma));
                total += u64::from(luma);
                worst_chroma = worst_chroma.max(u32::from(chroma));
                total_chroma += u64::from(chroma);
                count += 1;
            }
        }
    }
    println!(
        "prores vs ffmpeg: luma worst {worst} mean {:.4}, chroma worst {worst_chroma} mean {:.4}",
        total as f64 / count as f64,
        total_chroma as f64 / count as f64
    );
    assert!(worst <= PRORES_TOLERANCE, "worst luma diff {worst}");
    assert!(
        worst_chroma <= PRORES_CHROMA_TOLERANCE,
        "worst chroma diff {worst_chroma}"
    );
}

const PRORES_TOLERANCE: u32 = 1;
const PRORES_CHROMA_TOLERANCE: u32 = 4;

#[test]
fn streams_with_chroma_the_decoder_cannot_deliver_are_unsupported() {
    let ivf = |data: &'static [u8]| &data[32 + 12..];
    let cases: [(Codec, &[u8]); 6] = [
        (Codec::Vp9, ivf(include_bytes!("fixtures/vp9_444.ivf"))),
        (Codec::H264, include_bytes!("fixtures/h264_422.h264")),
        (Codec::Hevc, include_bytes!("fixtures/hevc_422.h265")),
        (Codec::Hevc, include_bytes!("fixtures/hevc_444.h265")),
        (Codec::Av1, ivf(include_bytes!("fixtures/av1_444.ivf"))),
        (Codec::ProRes, include_bytes!("fixtures/prores_4444.prores")),
    ];
    for (codec, data) in cases {
        if !available_decode(&codec) {
            println!("skipped: no hardware {codec} decode");
            continue;
        }
        let mut dec = backend()
            .open_video_decoder(VideoDecoderConfig {
                codec: codec.clone(),
                width: 160,
                height: 96,
                packaging: Packaging::AnnexB,
                chroma: if codec == Codec::ProRes {
                    hwmedia::ChromaFormat::Yuv422
                } else {
                    hwmedia::ChromaFormat::Yuv420
                },
                ..Default::default()
            })
            .expect("open decoder");
        let refused = match dec.submit(Chunk::new(data.to_vec(), 0, true)) {
            Err(SubmitError::Failed(error, _)) => error,
            _ => panic!("{codec} chunk was not refused"),
        };
        assert_eq!(refused.kind, ErrorKind::Unsupported, "{codec}: {refused}");
        println!("{refused}");
    }
}

fn available_decode(codec: &Codec) -> bool {
    !backend()
        .capabilities()
        .find(Media::Video, Direction::Decode, codec)
        .is_empty()
}

#[test]
fn prores_decoder_opens_on_hardware() {
    let b = backend();
    if b.capabilities()
        .find(Media::Video, Direction::Decode, &Codec::ProRes)
        .is_empty()
    {
        println!("skipped: no hardware prores decode");
        return;
    }
    let mut dec = b
        .open_video_decoder(VideoDecoderConfig {
            codec: Codec::ProRes,
            width: 1920,
            height: 1080,
            chroma: hwmedia::ChromaFormat::Yuv422,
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
    assert_eq!(err.kind, hwmedia::ErrorKind::Unsupported);
}

#[test]
fn reset_then_new_key_chunk_decodes_again() {
    if !available(&Codec::H264) {
        println!("skipped h264");
        return;
    }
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

#[test]
fn square_and_portrait_sizes_the_hardware_takes_are_offered_and_round_trip() {
    let shapes = [
        (
            Codec::H264,
            8,
            vec![(4096, 4096), (2160, 3840), (2304, 4096)],
        ),
        (
            Codec::Hevc,
            10,
            vec![(8192, 8192), (4320, 7680), (4096, 4112), (16384, 4320)],
        ),
        (
            Codec::Hevc,
            8,
            vec![
                (8192, 8192),
                (4320, 7680),
                (4096, 4112),
                (8704, 4320),
                (12288, 4320),
                (4320, 16384),
                (16384, 8192),
                (8192, 16384),
            ],
        ),
    ];
    for (codec, depth, sizes) in shapes {
        if !available(&codec) {
            println!("skipped {codec}");
            continue;
        }
        let format = if depth == 10 {
            PixelFormat::P010
        } else {
            PixelFormat::Nv12
        };
        let mut exercised = 0;
        for (width, height) in sizes {
            let fits = |direction: Direction| {
                backend()
                    .capabilities()
                    .find(Media::Video, direction, &codec)
                    .iter()
                    .any(|entry| {
                        entry.bit_depths.contains(&depth)
                            && (entry.max_width == 0 || width <= entry.max_width)
                            && (entry.max_height == 0 || height <= entry.max_height)
                            && (entry.max_short_side == 0
                                || width.min(height) <= entry.max_short_side)
                    })
            };
            let offered = fits(Direction::Encode) && fits(Direction::Decode);
            let mut enc = match backend().open_video_encoder(VideoEncoderConfig {
                width,
                height,
                ..encoder_config(codec.clone(), depth, Packaging::AnnexB)
            }) {
                Ok(enc) => enc,
                Err(e) => {
                    assert!(
                        !offered,
                        "{codec} {width}x{height}: caps offer it but encode refused: {e}"
                    );
                    continue;
                }
            };
            let submitted = enc
                .submit(VideoEncoderInput {
                    frame: sized_frame(width, height, 0, format),
                    key_frame: true,
                })
                .is_ok();
            let id = enc.flush().unwrap();
            let chunks = drain(enc.as_mut(), id);
            let mut dec = match backend().open_video_decoder(VideoDecoderConfig {
                codec: codec.clone(),
                width,
                height,
                bit_depth: depth,
                ..Default::default()
            }) {
                Ok(dec) => dec,
                Err(e) => {
                    assert!(
                        !offered,
                        "{codec} {width}x{height}: caps offer it but decode refused: {e}"
                    );
                    continue;
                }
            };
            let mut submitted_all = submitted;
            for chunk in chunks {
                if dec.submit(chunk).is_err() {
                    submitted_all = false;
                }
            }
            let id = dec.flush().unwrap();
            let frames = drain(dec.as_mut(), id);
            let took = submitted_all
                && frames.len() == 1
                && frames[0].width == width
                && frames[0].height == height;
            assert_eq!(
                took, offered,
                "{codec} {width}x{height}: round trip {took} but caps offer {offered}"
            );
            if took {
                exercised += 1;
            }
        }
        assert!(
            exercised > 0,
            "{codec} {depth} bit: no square or portrait size was exercised"
        );
        let caps = backend().capabilities();
        for direction in [Direction::Encode, Direction::Decode] {
            let entries = caps.find(Media::Video, direction, &codec);
            let entry = entries
                .iter()
                .find(|entry| entry.bit_depths.contains(&depth));
            let Some(entry) = entry else {
                continue;
            };
            let (width, height) = (entry.max_width, entry.max_height);
            if width == 0 || height == 0 {
                continue;
            }
            let (width, height) = if entry.max_short_side != 0 && entry.max_short_side < width {
                (width, entry.max_short_side)
            } else {
                (width, height)
            };
            let mut enc = match backend().open_video_encoder(VideoEncoderConfig {
                width,
                height,
                ..encoder_config(codec.clone(), depth, Packaging::AnnexB)
            }) {
                Ok(enc) => enc,
                Err(e) => panic!(
                    "{codec} {direction:?} caps claim {width}x{height} but open refused: {e}"
                ),
            };
            let submitted = enc
                .submit(VideoEncoderInput {
                    frame: sized_frame(width, height, 0, format),
                    key_frame: true,
                })
                .is_ok();
            let id = enc.flush().unwrap();
            let chunks = drain(enc.as_mut(), id);
            let mut dec = match backend().open_video_decoder(VideoDecoderConfig {
                codec: codec.clone(),
                width,
                height,
                bit_depth: depth,
                ..Default::default()
            }) {
                Ok(dec) => dec,
                Err(e) => panic!(
                    "{codec} {direction:?} caps claim {width}x{height} but decode open refused: {e}"
                ),
            };
            let mut submitted_all = submitted;
            for chunk in chunks {
                if dec.submit(chunk).is_err() {
                    submitted_all = false;
                }
            }
            let id = dec.flush().unwrap();
            let frames = drain(dec.as_mut(), id);
            assert!(
                submitted_all
                    && frames.len() == 1
                    && frames[0].width == width
                    && frames[0].height == height,
                "{codec} {direction:?} caps claim {width}x{height} but the round trip produced {} frames",
                frames.len()
            );
        }
    }
}

#[test]
fn hevc_shapes_past_the_short_edge_limit_are_unsupported() {
    if !available(&Codec::Hevc) {
        println!("skipped hevc");
        return;
    }
    for (width, height) in [(16384, 8640), (8640, 8640), (16400, 4320)] {
        let decoder = backend().open_video_decoder(VideoDecoderConfig {
            codec: Codec::Hevc,
            width,
            height,
            ..Default::default()
        });
        let error = decoder.err().expect("decoder opened");
        assert_eq!(error.kind, hwmedia::ErrorKind::Unsupported, "{error}");
        let encoder = backend().open_video_encoder(VideoEncoderConfig {
            width,
            height,
            ..encoder_config(Codec::Hevc, 8, Packaging::AnnexB)
        });
        let error = encoder.err().expect("encoder opened");
        assert_eq!(error.kind, hwmedia::ErrorKind::Unsupported, "{error}");
    }
}

#[test]
fn vp9_is_listed_on_apple_silicon_and_matches_ffmpeg() {
    let listed = available_decode(&Codec::Vp9);
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        assert!(listed, "no hardware vp9 decode listed");
    } else if !listed {
        println!("skipped: no hardware vp9 decode");
        return;
    }
    let cases: [(&[u8], &[u8], u8, PixelFormat); 2] = [
        (
            include_bytes!("fixtures/vp9_alt.ivf"),
            include_bytes!("fixtures/vp9_alt.nv12"),
            8,
            PixelFormat::Nv12,
        ),
        (
            include_bytes!("fixtures/vp9_10.ivf"),
            include_bytes!("fixtures/vp9_10.p010"),
            10,
            PixelFormat::P010,
        ),
    ];
    for (ivf, reference, bit_depth, format) in cases {
        let word = |at: usize| u32::from(u16::from_le_bytes([ivf[at], ivf[at + 1]]));
        let mut decoder = backend()
            .open_video_decoder(VideoDecoderConfig {
                codec: Codec::Vp9,
                width: word(12),
                height: word(14),
                bit_depth,
                output: OutputPreference::Cpu(format),
                ..Default::default()
            })
            .expect("open vp9 decoder");
        let mut at = 32;
        let mut frames = Vec::new();
        let mut pts = 0;
        while at + 12 <= ivf.len() {
            let size = u32::from_le_bytes(ivf[at..at + 4].try_into().unwrap()) as usize;
            let data = ivf[at + 12..at + 12 + size].to_vec();
            at += 12 + size;
            let mut chunk = Chunk::new(data, pts * STEP_US, pts == 0);
            pts += 1;
            loop {
                match decoder.submit(chunk) {
                    Ok(()) => break,
                    Err(SubmitError::Full(back)) => chunk = back,
                    Err(e) => panic!("submit: {e:?}"),
                }
                if let Some(Event::Output(frame)) = decoder.poll() {
                    frames.push(frame);
                }
            }
        }
        let id = decoder.flush().unwrap();
        frames.extend(drain(decoder.as_mut(), id));
        let mut decoded = Vec::new();
        for frame in frames {
            let FrameData::Cpu { planes, .. } = frame.data else {
                panic!("wanted CPU frame");
            };
            let row = frame.width as usize * usize::from(bit_depth.div_ceil(8));
            for (plane, height) in planes.iter().zip([frame.height, frame.height / 2]) {
                for line in plane.data.chunks(plane.stride).take(height as usize) {
                    decoded.extend_from_slice(&line[..row]);
                }
            }
        }
        assert_eq!(decoded.len(), reference.len(), "{bit_depth} bit");
        assert!(decoded == reference, "{bit_depth} bit pixels differ");
    }
}

#[test]
fn h264_ten_bit_is_probed_and_decodes_to_the_reference_p010() {
    let listed = backend()
        .capabilities()
        .find(Media::Video, Direction::Decode, &Codec::H264)
        .iter()
        .any(|e| e.bit_depths.contains(&10));
    if !cfg!(all(target_os = "macos", target_arch = "aarch64")) && !listed {
        println!("skipped: no hardware H.264 10 bit decode");
        return;
    }
    let mut decoder = backend()
        .open_video_decoder(VideoDecoderConfig {
            codec: Codec::H264,
            width: 64,
            height: 64,
            bit_depth: 10,
            profile: Some(110),
            output: OutputPreference::Cpu(PixelFormat::P010),
            ..Default::default()
        })
        .expect("open decoder");
    for chunk in streams::annex_b_units(
        include_bytes!("fixtures/h264_10.h264"),
        |header| header & 0x1f == 9,
        1,
    ) {
        decoder.submit(chunk).map_err(|_| "refused").unwrap();
    }
    let id = decoder.flush().unwrap();
    let mut decoded = Vec::new();
    for frame in drain(decoder.as_mut(), id) {
        let FrameData::Cpu { planes, .. } = frame.data else {
            panic!("wanted CPU frame");
        };
        for (plane, rows) in planes.iter().zip([64, 32]) {
            for row in plane.data.chunks(plane.stride).take(rows) {
                decoded.extend_from_slice(&row[..128]);
            }
        }
    }
    assert!(
        decoded == include_bytes!("fixtures/h264_10.p010"),
        "pixels differ"
    );
}

fn prores_variant_hardware_encode(
    profile: u32,
    chroma: hwmedia::ChromaFormat,
    format: PixelFormat,
) {
    let caps = backend().capabilities();
    if caps
        .find(Media::Video, Direction::Encode, &Codec::ProRes)
        .is_empty()
    {
        println!("skipped: no hardware prores encoder");
        return;
    }
    let mut enc = backend()
        .open_video_encoder(VideoEncoderConfig {
            codec: Codec::ProRes,
            width: W,
            height: H,
            frame_rate_num: 30,
            frame_rate_den: 1,
            profile: Some(profile),
            bit_depth: 10,
            chroma,
            bitrate_bps: 20_000_000,
            ..Default::default()
        })
        .expect("open prores encoder");
    let mut chunks = Vec::new();
    for i in 0..4i64 {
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
                        chunks.push(c);
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }
    let id = enc.flush().unwrap();
    chunks.extend(drain(enc.as_mut(), id));
    assert_eq!(
        chunks.len(),
        4,
        "prores {profile} encode produced wrong chunk count"
    );
    assert!(chunks[0].key);
    assert!(chunks.iter().all(|c| !c.data.is_empty()));
}

#[test]
fn prores_422_hq_hardware_encode() {
    prores_variant_hardware_encode(2, hwmedia::ChromaFormat::Yuv422, PixelFormat::P210);
}

#[test]
fn prores_422_lt_hardware_encode() {
    prores_variant_hardware_encode(3, hwmedia::ChromaFormat::Yuv422, PixelFormat::P210);
}

#[test]
fn prores_422_proxy_hardware_encode() {
    prores_variant_hardware_encode(4, hwmedia::ChromaFormat::Yuv422, PixelFormat::P210);
}

#[test]
fn prores_4444_hardware_encode() {
    prores_variant_hardware_encode(5, hwmedia::ChromaFormat::Yuv444, PixelFormat::I444P16);
}

#[test]
fn prores_4444_xq_hardware_encode() {
    prores_variant_hardware_encode(6, hwmedia::ChromaFormat::Yuv444, PixelFormat::I444P16);
}

#[test]
fn prores_422_hardware_encode_round_trips() {
    let caps = backend().capabilities();
    let entries = caps.find(Media::Video, Direction::Encode, &Codec::ProRes);
    if entries.is_empty() {
        println!("skipped: no hardware prores encoder");
        return;
    }
    let mut enc = backend()
        .open_video_encoder(VideoEncoderConfig {
            codec: Codec::ProRes,
            width: W,
            height: H,
            frame_rate_num: 30,
            frame_rate_den: 1,
            bit_depth: 10,
            chroma: hwmedia::ChromaFormat::Yuv422,
            bitrate_bps: 20_000_000,
            ..Default::default()
        })
        .expect("open prores encoder");
    let mut chunks = Vec::new();
    for i in 0..4i64 {
        let mut input = VideoEncoderInput {
            frame: frame(i, PixelFormat::P210),
            key_frame: i == 0,
        };
        loop {
            match enc.submit(input) {
                Ok(()) => break,
                Err(e) => {
                    input = e.into_input();
                    if let Some(Event::Output(c)) = enc.poll() {
                        chunks.push(c);
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }
    let id = enc.flush().unwrap();
    chunks.extend(drain(enc.as_mut(), id));
    assert_eq!(chunks.len(), 4, "prores encode produced wrong chunk count");
    assert!(chunks[0].key);
    assert!(chunks.iter().all(|c| !c.data.is_empty()));
}

#[test]
fn a_size_videotoolbox_has_no_hardware_session_for_is_unsupported() {
    let opened = backend().open_video_decoder(VideoDecoderConfig {
        codec: Codec::ProRes,
        width: 64,
        height: 64,
        ..Default::default()
    });
    let error = match opened {
        Err(e) => e,
        Ok(_) => panic!("a 64x64 ProRes session opened"),
    };
    assert_eq!(error.kind, hwmedia::ErrorKind::Unsupported, "{error}");
}
