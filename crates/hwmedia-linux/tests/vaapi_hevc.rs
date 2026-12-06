#![cfg(target_os = "linux")]

use hwmedia_core::{
    Backend, Chunk, Codec, Direction, Event, FrameData, Media, OutputPreference, PixelFormat,
    SubmitError, VideoDecoderConfig, VideoFrame,
};
use hwmedia_linux::VaapiBackend;

const STREAM: &[u8] = include_bytes!("fixtures/hevc_b.h265");
const REFERENCE: &[u8] = include_bytes!("fixtures/hevc_b.nv12");

fn backend() -> Option<VaapiBackend> {
    if std::env::var_os("HWMEDIA_VAAPI_TESTS").is_none() {
        eprintln!("skipped: set HWMEDIA_VAAPI_TESTS=1 on a machine with a VA-API device");
        return None;
    }
    let b = VaapiBackend::probe();
    if b.capabilities()
        .find(Media::Video, Direction::Decode, &Codec::Hevc)
        .is_empty()
    {
        panic!(
            "HWMEDIA_VAAPI_TESTS is set but the capability table has no hevc Decode entry: {}",
            b.status()
        );
    }
    Some(b)
}

fn access_units() -> Vec<Chunk> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= STREAM.len() {
        if STREAM[i..i + 3] == [0, 0, 1] {
            starts.push(i);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut units: Vec<(Vec<u8>, bool)> = Vec::new();
    let mut current: Vec<u8> = Vec::new();
    let mut key = false;
    let mut has_slice = false;
    for (n, &s) in starts.iter().enumerate() {
        let end = starts.get(n + 1).copied().unwrap_or(STREAM.len());
        let nal = &STREAM[s + 3..end];
        let kind = (nal[0] >> 1) & 0x3f;
        let is_slice = kind <= 21;
        let first_slice = is_slice && nal[2] & 0x80 != 0;
        if has_slice && (first_slice || (32..=40).contains(&kind)) {
            units.push((std::mem::take(&mut current), key));
            has_slice = false;
            key = false;
        }
        if is_slice {
            has_slice = true;
            key |= (16..=21).contains(&kind);
        }
        current.extend_from_slice(&[0, 0, 0, 1]);
        current.extend_from_slice(nal);
    }
    if has_slice {
        units.push((current, key));
    }
    units
        .into_iter()
        .enumerate()
        .map(|(n, (data, key))| Chunk::new(data, n as i64 * 40_000, key))
        .collect()
}

fn decode(b: &VaapiBackend) -> Vec<VideoFrame> {
    let mut dec = b
        .open_video_decoder(VideoDecoderConfig {
            codec: Codec::Hevc,
            width: 320,
            height: 240,
            output: OutputPreference::Cpu(PixelFormat::Nv12),
            ..Default::default()
        })
        .unwrap();
    let mut frames = Vec::new();
    let drain = |dec: &mut Box<hwmedia_core::VideoDecoder>, frames: &mut Vec<VideoFrame>| {
        while let Some(e) = dec.poll() {
            match e {
                Event::Output(f) => frames.push(f),
                Event::Error(e) => panic!("{e}"),
                _ => {}
            }
        }
    };
    for mut chunk in access_units() {
        loop {
            match dec.submit(chunk) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => {
                    chunk = back;
                    drain(&mut dec, &mut frames);
                }
                Err(SubmitError::Failed(e, _)) => panic!("{e}"),
            }
        }
        drain(&mut dec, &mut frames);
    }
    let id = dec.flush().unwrap();
    loop {
        match dec.poll() {
            Some(Event::Output(f)) => frames.push(f),
            Some(Event::Flushed(got)) if got == id => break,
            Some(Event::Error(e)) => panic!("{e}"),
            Some(_) => {}
            None => std::thread::sleep(std::time::Duration::from_millis(1)),
        }
    }
    frames
}

#[test]
fn hevc_encode_round_trips_through_the_decoder() {
    let Some(b) = backend() else { return };
    if b.capabilities()
        .find(Media::Video, Direction::Encode, &Codec::Hevc)
        .is_empty()
    {
        panic!("HWMEDIA_VAAPI_TESTS is set but the capability table has no hevc Encode entry");
    }
    for rate_control in [
        hwmedia_core::RateControl::Cbr,
        hwmedia_core::RateControl::Vbr,
        hwmedia_core::RateControl::ConstantQuality,
    ] {
        round_trip(&b, rate_control);
    }
}

fn round_trip(b: &VaapiBackend, rate_control: hwmedia_core::RateControl) {
    let (w, h) = (330u32, 250u32);
    let source = |n: u32| -> Vec<u8> {
        let mut data = vec![128u8; (w * h + 2 * w.div_ceil(2) * h.div_ceil(2)) as usize];
        for y in 0..h {
            for x in 0..w {
                data[(y * w + x) as usize] = ((x + n * 3) * 2 % 180 + y % 40 + 20) as u8;
            }
        }
        data
    };
    let mut enc = b
        .open_video_encoder(hwmedia_core::VideoEncoderConfig {
            codec: Codec::Hevc,
            width: w,
            height: h,
            frame_rate_num: 30,
            frame_rate_den: 1,
            bitrate_bps: 4_000_000,
            rate_control,
            ..Default::default()
        })
        .unwrap();
    let mut chunks = Vec::new();
    for n in 0..20u32 {
        let frame = VideoFrame {
            width: w,
            height: h,
            pts_us: i64::from(n) * 33_333,
            duration_us: None,
            color: Default::default(),
            hdr: None,
            data: FrameData::Cpu {
                format: PixelFormat::Nv12,
                planes: vec![hwmedia_core::Plane {
                    data: source(n),
                    stride: w as usize,
                }],
            },
        };
        assert!(enc
            .submit(hwmedia_core::VideoEncoderInput {
                frame,
                key_frame: n == 10,
            })
            .is_ok());
        while let Some(e) = enc.poll() {
            match e {
                Event::Output(c) => chunks.push(c),
                Event::Error(e) => panic!("{e}"),
                _ => {}
            }
        }
    }
    assert_eq!(chunks.len(), 20);
    assert!(chunks[0].key && chunks[10].key && !chunks[5].key);
    let mut dec = b
        .open_video_decoder(VideoDecoderConfig {
            codec: Codec::Hevc,
            width: w,
            height: h,
            output: OutputPreference::Cpu(PixelFormat::Nv12),
            ..Default::default()
        })
        .unwrap();
    let mut frames = Vec::new();
    for c in chunks {
        assert!(dec.submit(c).is_ok());
        while let Some(e) = dec.poll() {
            match e {
                Event::Output(f) => frames.push(f),
                Event::Error(e) => panic!("{e}"),
                _ => {}
            }
        }
    }
    let id = dec.flush().unwrap();
    while let Some(e) = dec.poll() {
        match e {
            Event::Output(f) => frames.push(f),
            Event::Flushed(got) if got == id => break,
            Event::Error(e) => panic!("{e}"),
            _ => {}
        }
    }
    assert_eq!(frames.len(), 20);
    for (n, f) in frames.iter().enumerate() {
        assert_eq!((f.width, f.height), (w, h));
        assert_eq!(f.pts_us, n as i64 * 33_333);
        let FrameData::Cpu { planes, .. } = &f.data else {
            panic!("cpu frame expected")
        };
        let luma = (w * h) as usize;
        let p = psnr(&planes[0].data[..luma], &source(n as u32)[..luma]);
        assert!(p > 40.0, "{rate_control:?} frame {n} luma PSNR {p:.2} dB");
    }
}

fn psnr(a: &[u8], b: &[u8]) -> f64 {
    let mse = a
        .iter()
        .zip(b)
        .map(|(&x, &y)| (f64::from(x) - f64::from(y)).powi(2))
        .sum::<f64>()
        / a.len() as f64;
    if mse == 0.0 {
        f64::INFINITY
    } else {
        10.0 * (255.0f64 * 255.0 / mse).log10()
    }
}

#[test]
fn hevc_b_frames_match_the_reference_decode() {
    let Some(b) = backend() else { return };
    let frames = decode(&b);
    let size = (frames[0].width * frames[0].height * 3 / 2) as usize;
    assert_eq!(frames.len() * size, REFERENCE.len(), "frame count");
    for (n, f) in frames.iter().enumerate() {
        let FrameData::Cpu { planes, .. } = &f.data else {
            panic!("cpu frame expected")
        };
        let want = &REFERENCE[n * size..(n + 1) * size];
        let got = &planes[0].data;
        assert!(
            got == want,
            "frame {n} differs, PSNR {:.2} dB",
            psnr(got, want)
        );
    }
}
