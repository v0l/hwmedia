#![cfg(all(target_os = "linux", feature = "v4l2"))]

use std::time::{Duration, Instant};

use hwmedia::v4l2::V4l2Backend;
use hwmedia::{
    Backend, Chunk, Codec, Direction, Event, FrameData, Implementation, Instance, Media,
    OutputPreference, PixelFormat, Plane, RateControl, SubmitError, VideoDecoderConfig,
    VideoEncoderConfig, VideoEncoderInput, VideoFrame,
};

const FRAMES: usize = 30;
const FORCED: usize = 12;
const STEP_US: i64 = 33_333;

fn luma_at(x: usize, y: usize, n: usize) -> u8 {
    (32 + (x + y + 4 * n) % 192) as u8
}

fn frame(width: u32, height: u32, n: usize) -> VideoFrame {
    let (w, h) = (width as usize, height as usize);
    let mut data: Vec<u8> = (0..w * h).map(|i| luma_at(i % w, i / w, n)).collect();
    data.resize(w * h + w * (h / 2), 128);
    VideoFrame {
        width,
        height,
        pts_us: n as i64 * STEP_US - STEP_US,
        duration_us: Some(STEP_US),
        color: Default::default(),
        hdr: None,
        data: FrameData::Cpu {
            format: PixelFormat::Nv12,
            planes: vec![Plane { data, stride: w }],
        },
    }
}

fn run<I, O>(
    codec: &mut Box<dyn Instance<Input = I, Output = O>>,
    inputs: impl IntoIterator<Item = I>,
) -> Vec<O> {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut got = Vec::new();
    let mut flushed = false;
    let mut drain = |codec: &mut Box<dyn Instance<Input = I, Output = O>>, flushed: &mut bool| {
        while let Some(event) = codec.poll() {
            match event {
                Event::Output(o) => got.push(o),
                Event::Flushed(_) => *flushed = true,
                Event::Error(e) => panic!("{e}"),
                Event::FormatChanged(_) | Event::NeedMoreInput => {}
            }
        }
    };
    for mut input in inputs {
        loop {
            match codec.submit(input) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => input = back,
                Err(SubmitError::Failed(e, _)) => panic!("{e}"),
            }
            drain(codec, &mut flushed);
            assert!(Instant::now() < deadline, "stalled feeding");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    codec.flush().expect("flush");
    while !flushed {
        drain(codec, &mut flushed);
        assert!(Instant::now() < deadline, "no Flushed event");
        std::thread::sleep(Duration::from_millis(1));
    }
    got
}

fn backend() -> Option<V4l2Backend> {
    let Ok(device) = std::env::var("HWMEDIA_V4L2_ENCODER") else {
        eprintln!(
            "skipped: set HWMEDIA_V4L2_ENCODER=/dev/videoN on a machine with an H.264 encoder"
        );
        return None;
    };
    Some(V4l2Backend::with_device(&device).expect("encoder node"))
}

fn config(width: u32, height: u32) -> VideoEncoderConfig {
    VideoEncoderConfig {
        codec: Codec::H264,
        width,
        height,
        frame_rate_num: 30,
        frame_rate_den: 1,
        bitrate_bps: 4_000_000,
        ..Default::default()
    }
}

fn inputs(width: u32, height: u32) -> impl Iterator<Item = VideoEncoderInput> {
    (0..FRAMES).map(move |n| VideoEncoderInput {
        frame: frame(width, height, n),
        key_frame: n == FORCED,
    })
}

fn check_stream(chunks: &[Chunk]) {
    assert_eq!(chunks.len(), FRAMES);
    for (n, chunk) in chunks.iter().enumerate() {
        assert_eq!(chunk.pts_us, n as i64 * STEP_US - STEP_US);
        assert_eq!(chunk.duration_us, Some(STEP_US));
        assert_eq!(chunk.key, n == 0 || n == FORCED, "key flag of frame {n}");
        assert!(chunk.data.starts_with(&[0, 0, 0, 1]));
        let has_sps = chunk
            .data
            .windows(4)
            .any(|w| w[..3] == [0, 0, 1] && w[3] & 0x1f == 7);
        assert_eq!(has_sps, chunk.key, "parameter sets of frame {n}");
    }
}

fn decode_and_compare(chunks: &[Chunk], width: u32, height: u32) {
    let Ok(device) = std::env::var("HWMEDIA_V4L2_DEVICE") else {
        eprintln!("decode skipped: set HWMEDIA_V4L2_DEVICE to an H.264 decoder node");
        return;
    };
    let backend = V4l2Backend::with_device(&device).expect("decoder node");
    let mut decoder = backend
        .open_video_decoder(VideoDecoderConfig {
            codec: Codec::H264,
            width,
            height,
            output: OutputPreference::Cpu(PixelFormat::Nv12),
            ..Default::default()
        })
        .expect("decoder");
    let mut chunks = chunks.to_vec();
    for (n, chunk) in chunks.iter_mut().enumerate() {
        chunk.pts_us = n as i64 * STEP_US;
    }
    let frames = run(&mut decoder, chunks);
    assert_eq!(frames.len(), FRAMES);
    let (w, h) = (width as usize, height as usize);
    for (n, decoded) in frames.iter().enumerate() {
        assert_eq!((decoded.width, decoded.height), (width, height));
        let FrameData::Cpu { planes, .. } = &decoded.data else {
            panic!("not a CPU frame");
        };
        let plane = &planes[0];
        let chroma = plane.stride * h;
        let luma: u64 = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .map(|(x, y)| u64::from(plane.data[y * plane.stride + x].abs_diff(luma_at(x, y, n))))
            .sum();
        let off: u64 = (0..h / 2)
            .flat_map(|y| (0..w).map(move |x| chroma + y * plane.stride + x))
            .map(|at| u64::from(plane.data[at].abs_diff(128)))
            .sum();
        let (luma, off) = (luma / (w * h) as u64, off / (w * h / 2) as u64);
        assert!(luma <= 6 && off <= 3, "frame {n}: luma {luma} chroma {off}");
    }
}

#[test]
fn the_node_lists_h264_encode_and_refuses_what_it_cannot_do() {
    let Some(backend) = backend() else { return };
    let caps = backend.capabilities();
    let entry = caps.find(Media::Video, Direction::Encode, &Codec::H264)[0].clone();
    eprintln!("{}", caps.table());
    assert_eq!(entry.implementation, Implementation::Hardware);
    assert!(entry.max_width >= 1920 && entry.max_height >= 1080);
    for bad in [
        config(entry.max_width + 2, 720),
        config(641, 360),
        config(16, 16),
        VideoEncoderConfig {
            codec: Codec::Hevc,
            ..config(640, 360)
        },
        VideoEncoderConfig {
            rate_control: RateControl::ConstantQuality,
            ..config(640, 360)
        },
        VideoEncoderConfig {
            bitrate_bps: 900_000_000,
            ..config(640, 360)
        },
    ] {
        assert!(backend.open_video_encoder(bad.clone()).is_err(), "{bad:?}");
    }
}

#[test]
fn a_key_interval_gives_a_key_chunk_with_parameter_sets_at_that_period() {
    let Some(backend) = backend() else { return };
    let mut encoder = backend
        .open_video_encoder(VideoEncoderConfig {
            key_interval: Some(10),
            ..config(640, 360)
        })
        .expect("encoder");
    let chunks = run(
        &mut encoder,
        inputs(640, 360).map(|mut input| {
            input.key_frame = false;
            input
        }),
    );
    let keys: Vec<usize> = (0..chunks.len()).filter(|n| chunks[*n].key).collect();
    assert_eq!(keys, vec![0, 10, 20]);
}

#[test]
fn encoded_frames_decode_back_to_the_picture_across_sizes_and_a_reset() {
    let Some(backend) = backend() else { return };
    for (width, height, rate_control) in [
        (640, 360, RateControl::Vbr),
        (642, 362, RateControl::Cbr),
        (1920, 1080, RateControl::Vbr),
    ] {
        let mut encoder = backend
            .open_video_encoder(VideoEncoderConfig {
                rate_control,
                ..config(width, height)
            })
            .expect("encoder");
        for round in 0..3 {
            let started = Instant::now();
            let chunks = run(&mut encoder, inputs(width, height));
            eprintln!(
                "{width}x{height} round {round}: {} chunks {} bytes in {:?}",
                chunks.len(),
                chunks.iter().map(|c| c.data.len()).sum::<usize>(),
                started.elapsed()
            );
            if round == 1 {
                assert_eq!(chunks.len(), FRAMES);
                assert!(chunks[FORCED].key);
            } else {
                check_stream(&chunks);
                decode_and_compare(&chunks, width, height);
            }
            if round == 1 {
                encoder.reset().expect("reset");
            }
        }
    }
}
