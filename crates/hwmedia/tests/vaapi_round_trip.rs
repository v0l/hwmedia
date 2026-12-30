#![cfg(target_os = "linux")]

use hwmedia::VaapiBackend;
use hwmedia::{
    Backend, Chunk, Codec, Direction, ErrorKind, Event, FrameData, Instance, OutputPreference,
    PixelFormat, Plane, RateControl, VideoDecoderConfig, VideoEncoderConfig, VideoEncoderInput,
    VideoFrame,
};

const FRAMES: usize = 10;
const BITRATE: u32 = 4_000_000;

fn backend() -> Option<VaapiBackend> {
    if std::env::var_os("HWMEDIA_VAAPI_TESTS").is_none() {
        eprintln!("skipped: set HWMEDIA_VAAPI_TESTS=1 on a machine with a VA-API device");
        return None;
    }
    Some(VaapiBackend::probe())
}

fn format_of(depth: u8) -> PixelFormat {
    if depth > 8 {
        PixelFormat::P010
    } else {
        PixelFormat::Nv12
    }
}

fn depth_of(codec: &Codec, profile: u32) -> u8 {
    match (codec, profile) {
        (Codec::Hevc | Codec::Vp9, 2) => 10,
        _ => 8,
    }
}

fn gradient(width: usize, height: usize, depth: u8, shift: usize, pts: i64) -> VideoFrame {
    let chroma_width = width.div_ceil(2) * 2;
    let scale = 1usize << (depth - 8);
    let mut samples = Vec::new();
    for y in 0..height {
        for x in 0..width {
            samples.push(((((x + shift) * 3 + y * 2) % 200 + 20) * scale + x % scale) as u16);
        }
    }
    for y in 0..height.div_ceil(2) {
        for x in 0..chroma_width / 2 {
            samples.push(((100 + x % 40) * scale) as u16);
            samples.push(((120 + y % 40) * scale) as u16);
        }
    }
    let (data, stride) = if depth > 8 {
        let data = samples
            .iter()
            .flat_map(|s| (s << (16 - depth)).to_le_bytes())
            .collect();
        (data, chroma_width * 2)
    } else {
        (samples.iter().map(|s| *s as u8).collect(), width)
    };
    VideoFrame {
        width: width as u32,
        height: height as u32,
        pts_us: pts,
        duration_us: None,
        color: Default::default(),
        hdr: None,
        data: FrameData::Cpu {
            format: format_of(depth),
            planes: vec![Plane { data, stride }],
        },
    }
}

fn samples(frame: &VideoFrame, depth: u8) -> (Vec<u16>, Vec<u16>) {
    let FrameData::Cpu { format, planes } = &frame.data else {
        panic!("not a cpu frame");
    };
    assert_eq!(*format, format_of(depth));
    let bytes = if depth > 8 { 2 } else { 1 };
    let (width, height) = (frame.width as usize, frame.height as usize);
    let chroma_width = width.div_ceil(2) * 2;
    let (chroma, chroma_stride) = match planes.as_slice() {
        [one] => (&one.data[one.stride * height..], one.stride),
        [_, uv] => (&uv.data[..], uv.stride),
        _ => panic!("{} planes", planes.len()),
    };
    let read = |data: &[u8], stride: usize, row: usize, rows: usize| -> Vec<u16> {
        (0..rows)
            .flat_map(|y| data[y * stride..y * stride + row * bytes].chunks(bytes))
            .map(|s| {
                if bytes == 2 {
                    u16::from_le_bytes([s[0], s[1]]) >> (16 - depth)
                } else {
                    u16::from(s[0])
                }
            })
            .collect()
    };
    (
        read(&planes[0].data, planes[0].stride, width, height),
        read(chroma, chroma_stride, chroma_width, height.div_ceil(2)),
    )
}

fn psnr(a: &[u16], b: &[u16], depth: u8) -> f64 {
    assert_eq!(a.len(), b.len());
    let mse: f64 = a
        .iter()
        .zip(b)
        .map(|(x, y)| {
            let d = f64::from(*x) - f64::from(*y);
            d * d
        })
        .sum::<f64>()
        / a.len() as f64;
    let peak = f64::from((1u32 << depth) - 1);
    if mse == 0.0 {
        99.0
    } else {
        10.0 * (peak * peak / mse).log10()
    }
}

fn drain<T>(inst: &mut dyn Instance<Input = impl Sized, Output = T>, until_flush: bool) -> Vec<T> {
    let mut out = Vec::new();
    for _ in 0..20000 {
        match inst.poll() {
            Some(Event::Output(o)) => out.push(o),
            Some(Event::Flushed(_)) if until_flush => return out,
            Some(Event::Error(e)) => panic!("error event: {e}"),
            Some(_) => {}
            None => std::thread::sleep(std::time::Duration::from_millis(1)),
        }
    }
    panic!("never flushed");
}

fn decode_all(
    backend: &VaapiBackend,
    codec: Codec,
    width: usize,
    height: usize,
    depth: u8,
    chunks: Vec<Chunk>,
) -> Vec<VideoFrame> {
    let mut decoder = backend
        .open_video_decoder(VideoDecoderConfig {
            codec,
            width: width as u32,
            height: height as u32,
            bit_depth: depth,
            output: OutputPreference::Cpu(format_of(depth)),
            ..Default::default()
        })
        .expect("open decoder");
    let mut frames = Vec::new();
    for c in chunks {
        assert!(decoder.submit(c).is_ok());
        while let Some(event) = decoder.poll() {
            match event {
                Event::Output(f) => frames.push(f),
                Event::Error(e) => panic!("{e}"),
                _ => {}
            }
        }
    }
    decoder.flush().unwrap();
    frames.extend(drain(decoder.as_mut(), true));
    frames
}

fn round_trip(b: &VaapiBackend, config: VideoEncoderConfig, depth: u8) {
    let (codec, rate_control) = (config.codec.clone(), config.rate_control);
    let (w, h) = (config.width as usize, config.height as usize);
    let label = format!(
        "{codec} {depth} bit {w}x{h} profile {:?} {rate_control:?}",
        config.profile
    );
    let mut encoder = b
        .open_video_encoder(config)
        .unwrap_or_else(|e| panic!("{label}: {e}"));
    let originals: Vec<VideoFrame> = (0..FRAMES)
        .map(|n| gradient(w, h, depth, n * 4, n as i64 * 33_333))
        .collect();
    let mut chunks = Vec::new();
    for (n, frame) in originals.iter().enumerate() {
        assert!(encoder
            .submit(VideoEncoderInput {
                frame: frame.clone(),
                key_frame: n == 0,
            })
            .is_ok());
        while let Some(event) = encoder.poll() {
            match event {
                Event::Output(c) => chunks.push(c),
                Event::Error(e) => panic!("{label}: {e}"),
                _ => {}
            }
        }
    }
    encoder.flush().unwrap();
    chunks.extend(drain(encoder.as_mut(), true));
    assert_eq!(chunks.len(), FRAMES, "{label}");
    assert!(chunks[0].key, "{label}");
    assert!(!chunks[1].key, "{label}");
    let bytes: usize = chunks.iter().map(|c| c.data.len()).sum();
    if rate_control != RateControl::ConstantQuality {
        let second = BITRATE as usize / 8;
        assert!(
            bytes < second,
            "{label}: {bytes} bytes for a third of a second"
        );
    }
    let frames = decode_all(b, codec, w, h, depth, chunks);
    assert_eq!(frames.len(), FRAMES, "{label}");
    let mut worst = (f64::MAX, f64::MAX);
    for (n, f) in frames.iter().enumerate() {
        assert_eq!(f.pts_us, n as i64 * 33_333, "{label}");
        assert_eq!((f.width, f.height), (w as u32, h as u32), "{label}");
        let (luma, chroma) = samples(f, depth);
        let (want_luma, want_chroma) = samples(&originals[n], depth);
        worst.0 = worst.0.min(psnr(&luma, &want_luma, depth));
        worst.1 = worst.1.min(psnr(&chroma, &want_chroma, depth));
    }
    println!(
        "{label}: {bytes} bytes, worst psnr luma {:.1} chroma {:.1}",
        worst.0, worst.1
    );
    assert!(worst.0 > 28.0 && worst.1 > 28.0, "{label}: psnr {worst:?}");
}

fn encoder_config(codec: Codec, width: u32, height: u32) -> VideoEncoderConfig {
    VideoEncoderConfig {
        codec,
        width,
        height,
        frame_rate_num: 30,
        frame_rate_den: 1,
        bitrate_bps: BITRATE,
        ..Default::default()
    }
}

#[test]
fn every_advertised_encode_profile_and_rate_control_round_trips() {
    let Some(b) = backend() else { return };
    let caps = b.capabilities();
    if !caps
        .entries
        .iter()
        .any(|e| e.direction == Direction::Encode)
    {
        println!("skipped, no encode entry: {}", b.status());
        return;
    }
    let mut ran = 0;
    for entry in caps
        .entries
        .iter()
        .filter(|e| e.direction == Direction::Encode)
    {
        for profile in &entry.profiles {
            let depth = depth_of(&entry.codec, profile.profile);
            for rate_control in &entry.rate_control {
                for (width, height) in [(640, 360), (642, 362)] {
                    let config = VideoEncoderConfig {
                        profile: Some(profile.profile),
                        bit_depth: depth,
                        rate_control: *rate_control,
                        ..encoder_config(entry.codec.clone(), width, height)
                    };
                    round_trip(&b, config, depth);
                    ran += 1;
                }
            }
        }
    }
    assert!(ran > 0, "no encode entry ran: {}", b.status());
}

#[test]
fn an_encode_size_the_driver_refuses_is_unsupported() {
    let Some(b) = backend() else { return };
    for entry in b.capabilities().entries {
        if entry.direction != Direction::Encode {
            continue;
        }
        for side in [2, 16] {
            let config = VideoEncoderConfig {
                bit_depth: entry.bit_depths[0],
                bitrate_bps: 100_000,
                ..encoder_config(entry.codec.clone(), side, side)
            };
            match b.open_video_encoder(config) {
                Ok(_) => {}
                Err(e) => assert_eq!(
                    e.kind,
                    ErrorKind::Unsupported,
                    "{} {side}x{side}: {e}",
                    entry.codec
                ),
            }
        }
    }
}
