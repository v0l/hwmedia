#![cfg(target_os = "linux")]

use hwmedia_core::{
    Backend, Chunk, Codec, Direction, Event, FrameData, Media, OutputPreference, PixelFormat,
    SubmitError, VideoDecoderConfig, VideoFrame,
};
use hwmedia_linux::VaapiBackend;

const IVF: &[u8] = include_bytes!("fixtures/vp9_alt.ivf");
const REFERENCE: &[u8] = include_bytes!("fixtures/vp9_alt.nv12");

fn backend() -> Option<VaapiBackend> {
    if std::env::var_os("HWMEDIA_VAAPI_TESTS").is_none() {
        eprintln!("skipped: set HWMEDIA_VAAPI_TESTS=1 on a machine with a VA-API device");
        return None;
    }
    let b = VaapiBackend::probe();
    if b.capabilities()
        .find(Media::Video, Direction::Decode, &Codec::Vp9)
        .is_empty()
    {
        panic!(
            "HWMEDIA_VAAPI_TESTS is set but the capability table has no vp9 Decode entry: {}",
            b.status()
        );
    }
    Some(b)
}

fn chunks() -> Vec<Chunk> {
    let mut at = 32;
    let mut out = Vec::new();
    while at + 12 <= IVF.len() {
        let size = u32::from_le_bytes(IVF[at..at + 4].try_into().unwrap()) as usize;
        let pts = u64::from_le_bytes(IVF[at + 4..at + 12].try_into().unwrap()) as i64;
        let data = IVF[at + 12..at + 12 + size].to_vec();
        let key = data[0] & 0b100 == 0;
        out.push(Chunk::new(data, pts * 40_000, key));
        at += 12 + size;
    }
    out
}

fn decode(b: &VaapiBackend) -> Vec<VideoFrame> {
    let mut dec = b
        .open_video_decoder(VideoDecoderConfig {
            codec: Codec::Vp9,
            width: 330,
            height: 250,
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
    for mut chunk in chunks() {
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

#[test]
fn vp9_alt_ref_frames_match_the_reference_decode() {
    let Some(b) = backend() else { return };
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
            got == want,
            "frame {n} differs, PSNR {:.2} dB",
            psnr(got, want)
        );
    }
}
