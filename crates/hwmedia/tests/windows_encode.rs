#![cfg(target_os = "windows")]

use std::time::{Duration, Instant};

use hwmedia::{
    Chunk, Codec, Direction, ErrorKind, Event, FrameData, Instance, Media, OutputPreference,
    PixelFormat, Plane, RateControl, SubmitError, VideoDecoderConfig, VideoEncoderConfig,
    VideoEncoderInput, VideoFrame,
};

const WAIT: Duration = Duration::from_secs(20);
const FRAMES: i64 = 3;
const CLOSE_ENOUGH_DB: f64 = 30.0;

fn picture(width: u32, height: u32, n: i64) -> VideoFrame {
    let (w, h) = (width as usize, height as usize);
    let mut data = Vec::with_capacity(w * h * 3 / 2);
    for y in 0..h {
        data.extend((0..w).map(|x| (40 + x * 100 / w + y * 60 / h + n as usize * 4) as u8));
    }
    for y in 0..h / 2 {
        data.extend((0..w).map(|x| (90 + (x / 2) * 60 / w + y * 40 / h) as u8));
    }
    VideoFrame {
        width,
        height,
        pts_us: n * 33_333,
        duration_us: None,
        color: Default::default(),
        hdr: None,
        data: FrameData::Cpu {
            format: PixelFormat::Nv12,
            planes: vec![Plane { data, stride: w }],
        },
    }
}

fn drive<I, O>(
    instance: &mut dyn Instance<Input = I, Output = O>,
    inputs: impl IntoIterator<Item = I>,
) -> Result<Vec<O>, hwmedia::Error> {
    let deadline = Instant::now() + WAIT;
    let mut inputs = inputs.into_iter();
    let mut held = inputs.next();
    let mut flush = None;
    let mut out = Vec::new();
    loop {
        match held.take() {
            Some(input) => match instance.submit(input) {
                Ok(()) => held = inputs.next(),
                Err(SubmitError::Full(back)) => held = Some(back),
                Err(SubmitError::Failed(e, _)) => return Err(e),
            },
            None if flush.is_none() => flush = Some(instance.flush()?),
            None => {}
        }
        while let Some(event) = instance.poll() {
            match event {
                Event::Output(o) => out.push(o),
                Event::Error(e) => return Err(e),
                Event::Flushed(id) if Some(id) == flush => return Ok(out),
                _ => {}
            }
        }
        assert!(Instant::now() < deadline, "the codec stopped answering");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn bytes(frame: &VideoFrame) -> Vec<u8> {
    let FrameData::Cpu { planes, .. } = &frame.data else {
        panic!("asked for CPU frames");
    };
    planes.iter().flat_map(|p| p.data.clone()).collect()
}

fn psnr(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len(), "frame size");
    let squares: f64 = a
        .iter()
        .zip(b)
        .map(|(x, y)| (f64::from(*x) - f64::from(*y)).powi(2))
        .sum();
    10.0 * (255.0f64.powi(2) / (squares / a.len() as f64).max(1e-9)).log10()
}

fn round_trip(codec: &Codec, width: u32, height: u32, rate_control: RateControl) -> Option<f64> {
    let backend = hwmedia::windows::backend();
    let label = format!("{codec} {width}x{height} {rate_control:?}");
    let config = VideoEncoderConfig {
        codec: codec.clone(),
        width,
        height,
        frame_rate_num: 30,
        frame_rate_den: 1,
        bitrate_bps: (width * height).saturating_mul(6).max(1_000_000),
        rate_control,
        ..Default::default()
    };
    let mut encoder = match backend.open_video_encoder(config) {
        Ok(encoder) => encoder,
        Err(e) => {
            assert_eq!(e.kind, ErrorKind::Unsupported, "{label}: {e}");
            println!("{label}: refused, {e}");
            return None;
        }
    };
    let inputs = (0..FRAMES).map(|n| VideoEncoderInput {
        frame: picture(width, height, n),
        key_frame: n == 0,
    });
    let chunks: Vec<Chunk> =
        drive(encoder.as_mut(), inputs).unwrap_or_else(|e| panic!("{label} encode: {e}"));
    assert_eq!(chunks.len() as i64, FRAMES, "{label}");
    let size: usize = chunks.iter().map(|c| c.data.len()).sum();
    drop(encoder);
    let mut decoder = backend
        .open_video_decoder(VideoDecoderConfig {
            codec: codec.clone(),
            width,
            height,
            output: OutputPreference::Cpu(PixelFormat::Nv12),
            ..Default::default()
        })
        .unwrap_or_else(|e| panic!("{label} decoder: {e}"));
    let frames = drive(decoder.as_mut(), chunks).unwrap_or_else(|e| panic!("{label} decode: {e}"));
    assert_eq!(frames.len() as i64, FRAMES, "{label}");
    let worst = frames
        .iter()
        .enumerate()
        .map(|(n, frame)| {
            assert_eq!((frame.width, frame.height), (width, height), "{label}");
            psnr(&bytes(frame), &bytes(&picture(width, height, n as i64)))
        })
        .fold(f64::INFINITY, f64::min);
    println!("{label}: {worst:.1} dB in {size} bytes");
    Some(worst)
}

fn noisy(width: u32, height: u32, n: i64) -> VideoFrame {
    let mut frame = picture(width, height, n);
    let FrameData::Cpu { planes, .. } = &mut frame.data else {
        unreachable!()
    };
    let mut state = 0x9e37_79b9u32 ^ (n as u32 + 1);
    for byte in &mut planes[0].data {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        *byte = byte.wrapping_add((state & 0x3f) as u8);
    }
    frame
}

fn coded_size(codec: &Codec, rate_control: RateControl, bitrate_bps: u32) -> usize {
    let mut encoder = hwmedia::windows::backend()
        .open_video_encoder(VideoEncoderConfig {
            codec: codec.clone(),
            width: 640,
            height: 360,
            frame_rate_num: 30,
            frame_rate_den: 1,
            bitrate_bps,
            rate_control,
            ..Default::default()
        })
        .unwrap_or_else(|e| panic!("{codec} {rate_control:?}: {e}"));
    let inputs = (0..30).map(|n| VideoEncoderInput {
        frame: noisy(640, 360, n),
        key_frame: n == 0,
    });
    let chunks: Vec<Chunk> = drive(encoder.as_mut(), inputs).expect("encode");
    chunks.iter().map(|c| c.data.len()).sum()
}

#[test]
fn rate_control_modes_steer_the_coded_size() {
    let caps = hwmedia::windows::backend().capabilities();
    for codec in [Codec::H264, Codec::Hevc, Codec::Av1, Codec::Vp9] {
        for entry in caps.find(Media::Video, Direction::Encode, &codec) {
            for &mode in &entry.rate_control {
                let low = coded_size(&codec, mode, 1_000_000);
                let high = coded_size(&codec, mode, 8_000_000);
                println!("rate {codec} {mode:?}: {low} bytes at 1 Mb/s, {high} at 8 Mb/s");
                if mode == RateControl::ConstantQuality {
                    assert_eq!(low, high, "{codec}: quality mode follows the bitrate");
                } else {
                    assert!(high > low * 2, "{codec} {mode:?}: {low} and {high} bytes");
                }
            }
        }
    }
}

fn picture_p010(width: u32, height: u32, n: i64) -> VideoFrame {
    let mut frame = picture(width, height, n);
    let FrameData::Cpu { planes, .. } = &mut frame.data else {
        unreachable!()
    };
    let w = width as usize;
    let h = height as usize;
    let row = w * 2;
    let mut data = Vec::with_capacity(row * (h + h / 2));
    for byte in &planes[0].data {
        data.extend_from_slice(&(*byte as u16 * 64).to_le_bytes());
    }
    planes[0] = Plane { data, stride: row };
    let planes = std::mem::take(planes);
    frame.data = FrameData::Cpu {
        format: PixelFormat::P010,
        planes,
    };
    frame
}

#[test]
fn hevc_main10_round_trips_at_ten_bit() {
    let caps = hwmedia::windows::backend().capabilities();
    let Some(_) = caps
        .find(Media::Video, Direction::Encode, &Codec::Hevc)
        .into_iter()
        .find(|entry| entry.bit_depths.contains(&10))
    else {
        println!("HEVC encode does not offer 10 bit, skipped");
        return;
    };
    let backend = hwmedia::windows::backend();
    let (width, height) = (640, 360);
    let mut encoder = backend
        .open_video_encoder(VideoEncoderConfig {
            codec: Codec::Hevc,
            width,
            height,
            frame_rate_num: 30,
            frame_rate_den: 1,
            bit_depth: 10,
            bitrate_bps: (width * height).saturating_mul(6).max(1_000_000),
            rate_control: RateControl::Vbr,
            ..Default::default()
        })
        .unwrap_or_else(|e| panic!("10 bit HEVC advertised but refused: {e}"));
    let inputs = (0..FRAMES).map(|n| VideoEncoderInput {
        frame: picture_p010(width, height, n),
        key_frame: n == 0,
    });
    let chunks: Vec<Chunk> = drive(encoder.as_mut(), inputs).unwrap();
    assert_eq!(chunks.len() as i64, FRAMES);
    drop(encoder);
    let mut decoder = backend
        .open_video_decoder(VideoDecoderConfig {
            codec: Codec::Hevc,
            width,
            height,
            bit_depth: 10,
            output: OutputPreference::Cpu(PixelFormat::P010),
            ..Default::default()
        })
        .unwrap_or_else(|e| panic!("10 bit HEVC decoder: {e}"));
    let frames = drive(decoder.as_mut(), chunks).unwrap();
    assert_eq!(frames.len() as i64, FRAMES);
    for (n, frame) in frames.iter().enumerate() {
        let FrameData::Cpu { format, .. } = &frame.data else {
            panic!("asked for CPU frames");
        };
        assert_eq!(*format, PixelFormat::P010);
        let got = bytes(frame);
        let want = bytes(&picture_p010(width, height, n as i64));
        let u16s = |b: &[u8]| b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>();
        let g = u16s(&got);
        let w = u16s(&want);
        let diffs: Vec<(usize, u16, u16)> = g.iter().zip(&w).enumerate().filter(|(_, (a, b))| a != b).map(|(i, (a, b))| (i, *a, *b)).collect();
        println!("frame {n} diffs {} first {:?}", diffs.len(), &diffs[..diffs.len().min(10)]);
        let max_err = g.iter().zip(&w).map(|(a, b)| (*a as i32 - *b as i32).unsigned_abs()).max().unwrap_or(0);
        println!("max_err {max_err}");
        let db = psnr(&bytes(frame), &bytes(&picture_p010(width, height, n as i64)));
        assert!(db > CLOSE_ENOUGH_DB, "frame {n}: {db:.1} dB");
    }
}

#[test]
fn every_offered_encoder_round_trips_at_every_size_and_rate_control() {
    let caps = hwmedia::windows::backend().capabilities();
    let notes = hwmedia::windows::probe_notes();
    assert!(
        !notes.iter().any(|note| note.contains("accepts no size")),
        "the probe lost an encoder: {notes:?}"
    );
    for codec in [Codec::H264, Codec::Hevc, Codec::Av1, Codec::Vp9] {
        for entry in caps.find(Media::Video, Direction::Encode, &codec) {
            let largest = (entry.max_width, entry.max_height);
            let sizes = [
                (16, 16),
                (64, 64),
                (176, 144),
                (322, 182),
                (640, 360),
                largest,
            ];
            for (width, height) in sizes {
                let measured = round_trip(&codec, width, height, RateControl::Vbr);
                if (width, height) == largest || width >= 640 {
                    assert!(measured.is_some(), "{codec} {width}x{height} is advertised");
                }
                assert!(measured.is_none_or(|db| db > CLOSE_ENOUGH_DB));
            }
            for &mode in &entry.rate_control {
                let measured = round_trip(&codec, 640, 360, mode);
                assert!(
                    measured.is_some_and(|db| db > CLOSE_ENOUGH_DB),
                    "{codec} {mode:?} is advertised: {measured:?}"
                );
            }
        }
    }
}
