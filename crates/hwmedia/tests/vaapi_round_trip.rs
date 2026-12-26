#![cfg(target_os = "linux")]

use hwmedia::VaapiBackend;
use hwmedia::{
    Backend, Chunk, Codec, Event, FrameData, Instance, OutputPreference, PixelFormat, Plane,
    VideoDecoderConfig, VideoEncoderConfig, VideoEncoderInput, VideoFrame,
};

fn gradient(width: usize, height: usize, shift: usize, pts: i64) -> VideoFrame {
    let mut data = vec![0u8; width * height * 3 / 2];
    for y in 0..height {
        for x in 0..width {
            data[y * width + x] = (((x + shift) * 3 + y * 2) % 200 + 20) as u8;
        }
    }
    for y in 0..height / 2 {
        for x in 0..width / 2 {
            data[width * height + y * width + x * 2] = (100 + x % 40) as u8;
            data[width * height + y * width + x * 2 + 1] = (120 + y % 40) as u8;
        }
    }
    VideoFrame {
        width: width as u32,
        height: height as u32,
        pts_us: pts,
        duration_us: None,
        color: Default::default(),
        hdr: None,
        data: FrameData::Cpu {
            format: PixelFormat::Nv12,
            planes: vec![Plane {
                data,
                stride: width,
            }],
        },
    }
}

fn luma(frame: &VideoFrame) -> Vec<u8> {
    match &frame.data {
        FrameData::Cpu { planes, .. } => {
            planes[0].data[..frame.width as usize * frame.height as usize].to_vec()
        }
        _ => panic!("not a cpu frame"),
    }
}

fn psnr(a: &[u8], b: &[u8]) -> f64 {
    let mse: f64 = a
        .iter()
        .zip(b)
        .map(|(x, y)| {
            let d = f64::from(*x) - f64::from(*y);
            d * d
        })
        .sum::<f64>()
        / a.len() as f64;
    if mse == 0.0 {
        99.0
    } else {
        10.0 * (255.0f64 * 255.0 / mse).log10()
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

#[test]
fn h264_encode_then_decode_round_trip() {
    if std::env::var_os("HWMEDIA_VAAPI_TESTS").is_none() {
        eprintln!("skipped: set HWMEDIA_VAAPI_TESTS=1 on a machine with a VA-API device");
        return;
    }
    let backend = VaapiBackend::probe();
    let caps = backend.capabilities();
    if caps
        .find(
            hwmedia::Media::Video,
            hwmedia::Direction::Decode,
            &Codec::H264,
        )
        .is_empty()
    {
        panic!(
            "HWMEDIA_VAAPI_TESTS is set but the capability table has no h264 Decode entry: {}",
            backend.status()
        );
    }
    if caps
        .find(
            hwmedia::Media::Video,
            hwmedia::Direction::Encode,
            &Codec::H264,
        )
        .is_empty()
    {
        let err = backend
            .open_video_encoder(VideoEncoderConfig {
                codec: Codec::H264,
                width: 320,
                height: 240,
                frame_rate_num: 30,
                frame_rate_den: 1,
                bitrate_bps: 2_000_000,
                ..Default::default()
            })
            .err()
            .expect("no encode entry in the capability table but the encoder opened");
        assert_eq!(err.kind, hwmedia::ErrorKind::Unsupported, "{err}");
        eprintln!(
            "skipped: the VA-API driver {} reports no h264 encode entrypoint: {err}",
            backend.vendor()
        );
        return;
    }
    let (w, h) = (320usize, 240usize);
    let mut encoder = backend
        .open_video_encoder(VideoEncoderConfig {
            codec: Codec::H264,
            width: w as u32,
            height: h as u32,
            frame_rate_num: 30,
            frame_rate_den: 1,
            bitrate_bps: 2_000_000,
            ..Default::default()
        })
        .expect("open encoder");
    let originals: Vec<VideoFrame> = (0..10)
        .map(|n| gradient(w, h, n, n as i64 * 33_333))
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
            if let Event::Output(c) = event {
                chunks.push(c);
            }
        }
    }
    assert_eq!(chunks.len(), 10);
    assert!(chunks[0].key);
    assert!(!chunks[1].key);

    let mut decoder = backend
        .open_video_decoder(VideoDecoderConfig {
            codec: Codec::H264,
            width: w as u32,
            height: h as u32,
            output: OutputPreference::Cpu(PixelFormat::Nv12),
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
    assert_eq!(frames.len(), 10);
    for (n, f) in frames.iter().enumerate() {
        assert_eq!(f.pts_us, n as i64 * 33_333);
        assert_eq!((f.width, f.height), (w as u32, h as u32));
        let p = psnr(&luma(f), &luma(&originals[n]));
        assert!(p > 28.0, "frame {n} psnr {p}");
    }
}
