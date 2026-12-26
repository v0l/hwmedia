#![cfg(target_os = "linux")]

use hwmedia::VaapiBackend;
use hwmedia::{
    Backend, Chunk, Codec, Direction, Event, FrameData, Media, OutputPreference, PixelFormat,
    SubmitError, VideoDecoderConfig, VideoFrame,
};

const IVF: &[u8] = include_bytes!("fixtures/vp9_alt.ivf");
const REFERENCE: &[u8] = include_bytes!("fixtures/vp9_alt.nv12");
const IVF_10: &[u8] = include_bytes!("fixtures/vp9_10.ivf");
const REFERENCE_10: &[u8] = include_bytes!("fixtures/vp9_10.p010");
const AV1_8: &[u8] = include_bytes!("fixtures/av1_8.ivf");
const AV1_REFERENCE_8: &[u8] = include_bytes!("fixtures/av1_8.nv12");
const AV1_10: &[u8] = include_bytes!("fixtures/av1_10.ivf");
const AV1_REFERENCE_10: &[u8] = include_bytes!("fixtures/av1_10.p010");

fn backend_for(codec: Codec) -> Option<VaapiBackend> {
    if std::env::var_os("HWMEDIA_VAAPI_TESTS").is_none() {
        eprintln!("skipped: set HWMEDIA_VAAPI_TESTS=1 on a machine with a VA-API device");
        return None;
    }
    let b = VaapiBackend::probe();
    if b.capabilities()
        .find(Media::Video, Direction::Decode, &codec)
        .is_empty()
    {
        panic!(
            "HWMEDIA_VAAPI_TESTS is set but the capability table has no {codec} Decode entry: {}",
            b.status()
        );
    }
    Some(b)
}

fn chunks(codec: Codec, ivf: &[u8]) -> Vec<Chunk> {
    let mut at = 32;
    let mut out = Vec::new();
    while at + 12 <= ivf.len() {
        let size = u32::from_le_bytes(ivf[at..at + 4].try_into().unwrap()) as usize;
        let pts = u64::from_le_bytes(ivf[at + 4..at + 12].try_into().unwrap()) as i64;
        let data = ivf[at + 12..at + 12 + size].to_vec();
        let key = match codec {
            Codec::Vp9 => data[0] & 0b100 == 0,
            _ => out.is_empty(),
        };
        out.push(Chunk::new(data, pts * 40_000, key));
        at += 12 + size;
    }
    out
}

fn decode(b: &VaapiBackend) -> Vec<VideoFrame> {
    let config = VideoDecoderConfig {
        codec: Codec::Vp9,
        width: 330,
        height: 250,
        output: OutputPreference::Cpu(PixelFormat::Nv12),
        ..Default::default()
    };
    decode_with(b, config, IVF)
}

fn decode_with(b: &VaapiBackend, config: VideoDecoderConfig, ivf: &[u8]) -> Vec<VideoFrame> {
    let codec = config.codec.clone();
    let mut dec = b.open_video_decoder(config).unwrap();
    let mut frames = Vec::new();
    let drain = |dec: &mut Box<hwmedia::VideoDecoder>, frames: &mut Vec<VideoFrame>| {
        while let Some(e) = dec.poll() {
            match e {
                Event::Output(f) => frames.push(f),
                Event::Error(e) => panic!("{e}"),
                _ => {}
            }
        }
    };
    for mut chunk in chunks(codec, ivf) {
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

const EXACT_PSNR_FLOOR: f64 = 50.0;

fn deviates_only_by_rounding(b: &VaapiBackend, got: &[u16], want: &[u16], peak: f64) -> bool {
    if got == want {
        return true;
    }
    if !b.is_nvidia() {
        return false;
    }
    let mse = got
        .iter()
        .zip(want)
        .map(|(a, w)| {
            let a = f64::from(*a);
            let w = f64::from(*w);
            (a - w) * (a - w)
        })
        .sum::<f64>()
        / got.len() as f64;
    let db = if mse == 0.0 {
        f64::INFINITY
    } else {
        10.0 * (peak * peak / mse).log10()
    };
    eprintln!(
        "{} deviates on {} of {} samples, {db:.2} dB",
        b.vendor(),
        got.iter().zip(want).filter(|(a, w)| a != w).count(),
        got.len()
    );
    db >= EXACT_PSNR_FLOOR
}

fn eight_bit(data: &[u8]) -> Vec<u16> {
    data.iter().map(|b| u16::from(*b)).collect()
}

fn p010(data: &[u8]) -> Vec<u16> {
    data.as_chunks::<2>()
        .0
        .iter()
        .map(|w| u16::from_le_bytes(*w) >> 6)
        .collect()
}

fn av1_matches(ivf: &[u8], reference: &[u8], bit_depth: u8, format: PixelFormat) {
    let Some(b) = backend_for(Codec::Av1) else {
        return;
    };
    let config = VideoDecoderConfig {
        codec: Codec::Av1,
        width: 192,
        height: 160,
        bit_depth,
        output: OutputPreference::Cpu(format),
        ..Default::default()
    };
    let frames = decode_with(&b, config, ivf);
    assert_eq!(frames.len(), 10);
    let size = reference.len() / 10;
    for (n, f) in frames.iter().enumerate() {
        let FrameData::Cpu { planes, .. } = &f.data else {
            panic!("cpu frame expected")
        };
        assert!(
            planes[0].data == reference[n * size..(n + 1) * size],
            "frame {n} differs"
        );
    }
}

#[test]
fn av1_8_bit_matches_the_reference_decode() {
    av1_matches(AV1_8, AV1_REFERENCE_8, 8, PixelFormat::Nv12);
}

#[test]
fn av1_10_bit_matches_the_reference_decode_in_p010() {
    av1_matches(AV1_10, AV1_REFERENCE_10, 10, PixelFormat::P010);
}

#[test]
fn vp9_profile_2_matches_the_reference_decode_in_p010() {
    let Some(b) = backend_for(Codec::Vp9) else {
        return;
    };
    let config = VideoDecoderConfig {
        codec: Codec::Vp9,
        width: 192,
        height: 160,
        profile: Some(2),
        bit_depth: 10,
        output: OutputPreference::Cpu(PixelFormat::P010),
        ..Default::default()
    };
    let frames = decode_with(&b, config, IVF_10);
    let size = 192 * 160 * 3;
    assert_eq!(frames.len() * size, REFERENCE_10.len());
    for (n, f) in frames.iter().enumerate() {
        let FrameData::Cpu { format, planes } = &f.data else {
            panic!("cpu frame expected")
        };
        assert_eq!(*format, PixelFormat::P010);
        let want = &REFERENCE_10[n * size..(n + 1) * size];
        assert!(
            deviates_only_by_rounding(&b, &p010(&planes[0].data), &p010(want), 1023.0),
            "frame {n} differs from the reference decode"
        );
    }
}

#[test]
fn vp9_alt_ref_frames_match_the_reference_decode() {
    let Some(b) = backend_for(Codec::Vp9) else {
        return;
    };
    let frames = decode(&b);
    let size = (frames[0].width * frames[0].height + 2 * 165 * 125) as usize;
    assert_eq!(frames.len() * size, REFERENCE.len(), "frame count");
    let mut pts: Vec<i64> = frames.iter().map(|f| f.pts_us).collect();
    pts.dedup();
    assert_eq!(pts.len(), frames.len());
    for (n, f) in frames.iter().enumerate() {
        let FrameData::Cpu { planes, .. } = &f.data else {
            panic!("cpu frame expected")
        };
        let want = &REFERENCE[n * size..(n + 1) * size];
        let got = &planes[0].data;
        assert!(
            deviates_only_by_rounding(&b, &eight_bit(got), &eight_bit(want), 255.0),
            "frame {n} differs, PSNR {:.2} dB (floor {EXACT_PSNR_FLOOR})",
            psnr(got, want)
        );
    }
}

#[test]
fn a_wrong_decode_still_fails_on_a_rounding_driver() {
    let Some(b) = backend_for(Codec::Vp9) else {
        return;
    };
    let frames = decode(&b);
    let size = (frames[0].width * frames[0].height + 2 * 165 * 125) as usize;
    let FrameData::Cpu { planes, .. } = &frames[7].data else {
        panic!("cpu frame expected")
    };
    let got = eight_bit(&planes[0].data);
    let mut shifted = REFERENCE[7 * size..8 * size].to_vec();
    shifted.rotate_left(320 * 8);
    assert!(
        !deviates_only_by_rounding(&b, &got, &eight_bit(&shifted), 255.0),
        "a frame shifted by 8 rows passed as rounding"
    );
    assert!(
        !deviates_only_by_rounding(&b, &got, &eight_bit(&REFERENCE[..size]), 255.0),
        "frame 7 passed against frame 0's reference"
    );
}
