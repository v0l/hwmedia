#![cfg(all(target_os = "linux", target_pointer_width = "64"))]

use std::time::{Duration, Instant};

use hwmedia::NvidiaBackend;
use hwmedia::{Backend, Chunk, Codec, Event, FrameData, SubmitError, VideoDecoderConfig};

const IVF: &[u8] = include_bytes!("fixtures/vp9.ivf");
const FIRST: &[u8] = include_bytes!("fixtures/vp9_first.nv12");

fn ivf_chunks() -> Vec<Chunk> {
    let mut at = 32;
    let mut out = Vec::new();
    while at + 12 <= IVF.len() {
        let size = u32::from_le_bytes(IVF[at..at + 4].try_into().unwrap()) as usize;
        let pts = u64::from_le_bytes(IVF[at + 4..at + 12].try_into().unwrap()) as i64;
        let data = IVF[at + 12..at + 12 + size].to_vec();
        out.push(Chunk::new(
            data,
            pts * 100_000,
            out.is_empty() || data_is_key(&IVF[at + 12..]),
        ));
        at += 12 + size;
    }
    out
}

fn data_is_key(frame: &[u8]) -> bool {
    frame[0] & 0b100 == 0
}

#[test]
fn vp9_decodes_ffmpeg_reference() {
    if std::env::var_os("HWMEDIA_GPU_TESTS").is_none() {
        println!("skipped: set HWMEDIA_GPU_TESTS=1 and run under gpu-run");
        return;
    }
    let backend = match NvidiaBackend::probe() {
        Ok(b) => b,
        Err(e) => {
            println!("skipped: {e}");
            return;
        }
    };
    let config = VideoDecoderConfig {
        codec: Codec::Vp9,
        width: 640,
        height: 360,
        ..Default::default()
    };
    let mut decoder = backend
        .open_video_decoder(config)
        .expect("open vp9 decoder");
    let chunks = ivf_chunks();
    let count = chunks.len();
    let mut events = Vec::new();
    for chunk in chunks {
        let mut input = chunk;
        loop {
            match decoder.submit(input) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => {
                    input = back;
                    match decoder.poll() {
                        Some(e) => events.push(e),
                        None => std::thread::sleep(Duration::from_millis(1)),
                    }
                }
                Err(SubmitError::Failed(e, _)) => panic!("{e}"),
            }
        }
    }
    let id = decoder.flush().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        match decoder.poll() {
            Some(Event::Error(e)) => panic!("{e}"),
            Some(e) => {
                let done = matches!(&e, Event::Flushed(got) if *got == id);
                events.push(e);
                if done {
                    break;
                }
            }
            None => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    let frames: Vec<_> = events
        .into_iter()
        .filter_map(|e| match e {
            Event::Output(f) => Some(f),
            _ => None,
        })
        .collect();
    assert_eq!(frames.len(), count);
    let FrameData::Cpu { planes, .. } = &frames[0].data else {
        panic!("cpu frame expected")
    };
    let luma = 640 * 360;
    let mut err = 0f64;
    for (&got, &want) in planes[0].data[..luma].iter().zip(&FIRST[..luma]) {
        let d = f64::from(got) - f64::from(want);
        err += d * d;
    }
    assert!(err / (luma as f64) < 1.0, "mse {}", err / luma as f64);
}
