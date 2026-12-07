#![cfg(all(target_os = "linux", target_pointer_width = "64"))]

use std::time::{Duration, Instant};

use hwmedia::NvidiaBackend;
use hwmedia::{
    Backend, Codec, Event, FrameData, OutputPreference, PixelFormat, SubmitError,
    VideoDecoderConfig,
};

#[path = "support/streams.rs"]
mod streams;

fn backend() -> Option<NvidiaBackend> {
    if std::env::var_os("HWMEDIA_GPU_TESTS").is_none() {
        println!("skipped: set HWMEDIA_GPU_TESTS=1 and run under gpu-run 1");
        return None;
    }
    NvidiaBackend::probe_ordinal(0).ok()
}

fn decode_checksums(backend: &NvidiaBackend, codec: Codec) -> Vec<u32> {
    let mut decoder = backend
        .open_video_decoder(VideoDecoderConfig {
            codec: codec.clone(),
            width: streams::WIDTH,
            height: streams::HEIGHT,
            output: OutputPreference::Cpu(PixelFormat::Nv12),
            ..Default::default()
        })
        .expect("open decoder");
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut frames = Vec::new();
    for chunk in streams::chunks(&codec) {
        let mut input = chunk;
        loop {
            assert!(Instant::now() < deadline, "decode timed out");
            match decoder.submit(input) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => {
                    input = back;
                    if let Some(Event::Output(f)) = decoder.poll() {
                        frames.push(f);
                    }
                }
                Err(SubmitError::Failed(e, _)) => panic!("{e}"),
            }
        }
    }
    let id = decoder.flush().unwrap();
    while Instant::now() < deadline {
        match decoder.poll() {
            Some(Event::Output(f)) => frames.push(f),
            Some(Event::Flushed(got)) if got == id => break,
            Some(Event::Error(e)) => panic!("{e}"),
            _ => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    decoder.close();
    frames.sort_by_key(|f| f.pts_us);
    frames
        .iter()
        .map(|f| {
            assert_eq!((f.width, f.height), (streams::WIDTH, streams::HEIGHT));
            let FrameData::Cpu { planes, .. } = &f.data else {
                panic!("cpu frame expected");
            };
            streams::adler32(&planes[0].data)
        })
        .collect()
}

fn matches_ffmpeg(codec: Codec) {
    let Some(backend) = backend() else { return };
    let want = streams::reference_adler32(&codec);
    assert_eq!(want.len(), 10);
    let got = decode_checksums(&backend, codec);
    assert_eq!(
        got, want,
        "decoded frames differ from the ffmpeg software decode"
    );
}

#[test]
fn h264_stream_decodes_like_ffmpeg() {
    matches_ffmpeg(Codec::H264);
}

#[test]
fn hevc_stream_decodes_like_ffmpeg() {
    matches_ffmpeg(Codec::Hevc);
}

#[test]
fn av1_stream_decodes_like_ffmpeg() {
    matches_ffmpeg(Codec::Av1);
}
