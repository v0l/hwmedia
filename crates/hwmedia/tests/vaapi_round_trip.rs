#![cfg(target_os = "linux")]

use hwmedia::VaapiBackend;
use hwmedia::{
    Backend, Chunk, Codec, Event, FrameData, Instance, OutputPreference, PixelFormat, Plane,
    RateControl, VideoDecoderConfig, VideoEncoderConfig, VideoEncoderInput, VideoFrame,
};

const FRAMES: usize = 10;

fn format_of(depth: u8) -> PixelFormat {
    if depth > 8 {
        PixelFormat::P010
    } else {
        PixelFormat::Nv12
    }
}

fn gradient(width: usize, height: usize, depth: u8, shift: usize) -> VideoFrame {
    let chroma_width = width.div_ceil(2) * 2;
    let mut samples = Vec::new();
    let scale = 1usize << (depth - 8);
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
        pts_us: shift as i64 * 33_333,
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
    let chroma = match planes.as_slice() {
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
        read(chroma.0, chroma.1, chroma_width, height.div_ceil(2)),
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

fn drain<T>(inst: &mut dyn Instance<Input = impl Sized, Output = T>, out: &mut Vec<T>) {
    for _ in 0..20000 {
        match inst.poll() {
            Some(Event::Output(o)) => out.push(o),
            Some(Event::Flushed(_)) => return,
            Some(Event::Error(e)) => panic!("error event: {e}"),
            Some(_) => {}
            None => std::thread::sleep(std::time::Duration::from_millis(1)),
        }
    }
    panic!("never flushed");
}

fn round_trip(codec: Codec, depth: u8, width: usize, height: usize, rate_control: RateControl) {
    if std::env::var_os("HWMEDIA_VAAPI_TESTS").is_none() {
        eprintln!("skipped: set HWMEDIA_VAAPI_TESTS=1 on a machine with a VA-API device");
        return;
    }
    let backend = VaapiBackend::probe();
    let caps = backend.capabilities();
    let offers = |direction| {
        caps.find(hwmedia::Media::Video, direction, &codec)
            .iter()
            .any(|e| e.bit_depths.contains(&depth))
    };
    let config = VideoEncoderConfig {
        codec: codec.clone(),
        width: width as u32,
        height: height as u32,
        frame_rate_num: 30,
        frame_rate_den: 1,
        bitrate_bps: 4_000_000,
        bit_depth: depth,
        rate_control,
        ..Default::default()
    };
    if !offers(hwmedia::Direction::Encode) {
        let err = backend
            .open_video_encoder(config)
            .err()
            .expect("no encode entry in the capability table but the encoder opened");
        assert_eq!(err.kind, hwmedia::ErrorKind::Unsupported, "{err}");
        eprintln!(
            "skipped: the VA-API driver {} reports no {depth} bit {codec} encode: {err}",
            backend.vendor()
        );
        return;
    }
    assert!(
        offers(hwmedia::Direction::Decode),
        "no {depth} bit {codec} decode entry: {}",
        backend.status()
    );
    let mut encoder = backend.open_video_encoder(config).expect("open encoder");
    let originals: Vec<VideoFrame> = (0..FRAMES)
        .map(|n| gradient(width, height, depth, n))
        .collect();
    let mut chunks: Vec<Chunk> = Vec::new();
    for f in &originals {
        encoder
            .submit(VideoEncoderInput {
                frame: f.clone(),
                key_frame: false,
            })
            .map_err(|e| match e {
                hwmedia::SubmitError::Full(_) => "full".to_string(),
                hwmedia::SubmitError::Failed(e, _) => e.to_string(),
            })
            .expect("submit");
        while let Some(event) = encoder.poll() {
            match event {
                Event::Output(c) => chunks.push(c),
                Event::Error(e) => panic!("{e}"),
                _ => {}
            }
        }
    }
    assert_eq!(chunks.len(), FRAMES);
    if rate_control != RateControl::ConstantQuality {
        let bytes: usize = chunks.iter().map(|c| c.data.len()).sum();
        eprintln!("{codec} {depth} bit {rate_control:?}: {bytes} bytes");
        assert!(
            bytes < 4_000_000 / 8,
            "{bytes} bytes for a third of a second"
        );
    }
    assert!(!chunks[1].key);

    let mut decoder = backend
        .open_video_decoder(VideoDecoderConfig {
            codec: codec.clone(),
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
    drain(decoder.as_mut(), &mut frames);
    assert_eq!(frames.len(), FRAMES);
    let mut worst = (f64::MAX, f64::MAX);
    for (n, f) in frames.iter().enumerate() {
        assert_eq!(f.pts_us, n as i64 * 33_333);
        assert_eq!((f.width, f.height), (width as u32, height as u32));
        let (luma, chroma) = samples(f, depth);
        let (want_luma, want_chroma) = samples(&originals[n], depth);
        worst.0 = worst.0.min(psnr(&luma, &want_luma, depth));
        worst.1 = worst.1.min(psnr(&chroma, &want_chroma, depth));
    }
    eprintln!(
        "{codec} {depth} bit {width}x{height} {rate_control:?}: worst psnr luma {:.1} chroma {:.1}",
        worst.0, worst.1
    );
    assert!(worst.0 > 28.0 && worst.1 > 28.0, "psnr {worst:?}");
}

#[test]
fn h264_encode_then_decode_round_trip() {
    round_trip(Codec::H264, 8, 320, 240, RateControl::Vbr);
}

#[test]
fn hevc_main10_encode_then_decode_round_trip() {
    round_trip(Codec::Hevc, 10, 320, 240, RateControl::Vbr);
    round_trip(Codec::Hevc, 10, 642, 362, RateControl::ConstantQuality);
}

#[test]
fn vp9_encode_then_decode_round_trip() {
    for rate_control in [
        RateControl::Vbr,
        RateControl::Cbr,
        RateControl::ConstantQuality,
    ] {
        round_trip(Codec::Vp9, 8, 320, 240, rate_control);
    }
    round_trip(Codec::Vp9, 8, 642, 362, RateControl::Vbr);
}

#[test]
fn vp9_profile_2_encode_then_decode_round_trip() {
    round_trip(Codec::Vp9, 10, 320, 240, RateControl::Vbr);
}
