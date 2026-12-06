#![cfg(target_os = "linux")]

use std::time::{Duration, Instant};

use hwmedia_core::{
    Backend, Chunk, Codec, Event, FrameData, Instance, PixelFormat, Plane, RateControl,
    SubmitError, VideoDecoderConfig, VideoEncoderConfig, VideoEncoderInput, VideoFrame,
};
use hwmedia_linux::NvidiaBackend;

const W: u32 = 640;
const H: u32 = 360;

fn backend() -> Option<NvidiaBackend> {
    if std::env::var_os("HWMEDIA_GPU_TESTS").is_none() {
        println!("skipped: set HWMEDIA_GPU_TESTS=1 and run under gpu-run");
        return None;
    }
    match NvidiaBackend::probe() {
        Ok(b) => Some(b),
        Err(e) => {
            println!("skipped: {e}");
            None
        }
    }
}

fn nv12(pts: i64, n: u32) -> VideoFrame {
    let mut data = vec![0u8; (W * H * 3 / 2) as usize];
    for y in 0..H {
        for x in 0..W {
            data[(y * W + x) as usize] = (20 + x * 120 / W + y * 60 / H + n) as u8;
        }
    }
    for v in data[(W * H) as usize..].iter_mut() {
        *v = 128;
    }
    VideoFrame {
        width: W,
        height: H,
        pts_us: pts,
        duration_us: None,
        color: Default::default(),
        hdr: None,
        data: FrameData::Cpu {
            format: PixelFormat::Nv12,
            planes: vec![Plane {
                data,
                stride: W as usize,
            }],
        },
    }
}

fn encoder_config(codec: Codec) -> VideoEncoderConfig {
    VideoEncoderConfig {
        codec,
        width: W,
        height: H,
        frame_rate_num: 30,
        frame_rate_den: 1,
        bitrate_bps: 4_000_000,
        rate_control: RateControl::Cbr,
        ..Default::default()
    }
}

fn decoder_config(codec: Codec) -> VideoDecoderConfig {
    VideoDecoderConfig {
        codec,
        width: W,
        height: H,
        ..Default::default()
    }
}

fn drain<I, O>(
    inst: &mut dyn Instance<Input = I, Output = O>,
    sink: &mut Vec<Event<O>>,
    until: impl Fn(&[Event<O>]) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        match inst.poll() {
            Some(Event::Error(e)) => panic!("error event: {e}"),
            Some(event) => {
                sink.push(event);
                if until(sink) {
                    return;
                }
            }
            None => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    panic!("timed out waiting for events");
}

fn encode_stream(backend: &NvidiaBackend, codec: Codec, count: u32, key_at: &[u32]) -> Vec<Chunk> {
    let mut encoder = backend
        .open_video_encoder(encoder_config(codec))
        .expect("open encoder");
    let mut events = Vec::new();
    for n in 0..count {
        let mut input = VideoEncoderInput {
            frame: nv12(i64::from(n) * 33_333, n),
            key_frame: key_at.contains(&n),
        };
        loop {
            match encoder.submit(input) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => {
                    input = back;
                    if let Some(e) = encoder.poll() {
                        events.push(e);
                    } else {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
                Err(SubmitError::Failed(e, _)) => panic!("submit failed: {e}"),
            }
        }
    }
    let id = encoder.flush().expect("flush");
    drain(encoder.as_mut(), &mut events, |ev| {
        ev.iter()
            .any(|e| matches!(e, Event::Flushed(got) if *got == id))
    });
    encoder.close();
    events
        .into_iter()
        .filter_map(|e| match e {
            Event::Output(c) => Some(c),
            _ => None,
        })
        .collect()
}

fn decode_stream(backend: &NvidiaBackend, codec: Codec, chunks: &[Chunk]) -> Vec<VideoFrame> {
    let mut decoder = backend
        .open_video_decoder(decoder_config(codec))
        .expect("open decoder");
    let mut events = Vec::new();
    for chunk in chunks {
        let mut input = chunk.clone();
        loop {
            match decoder.submit(input) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => {
                    input = back;
                    if let Some(e) = decoder.poll() {
                        events.push(e);
                    } else {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
                Err(SubmitError::Failed(e, _)) => panic!("submit failed: {e}"),
            }
        }
    }
    let id = decoder.flush().expect("flush");
    drain(decoder.as_mut(), &mut events, |ev| {
        ev.iter()
            .any(|e| matches!(e, Event::Flushed(got) if *got == id))
    });
    decoder.close();
    events
        .into_iter()
        .filter_map(|e| match e {
            Event::Output(f) => Some(f),
            _ => None,
        })
        .collect()
}

fn luma_psnr(a: &VideoFrame, b: &VideoFrame) -> f64 {
    let (FrameData::Cpu { planes: pa, .. }, FrameData::Cpu { planes: pb, .. }) = (&a.data, &b.data)
    else {
        panic!("cpu frames expected");
    };
    let n = (W * H) as usize;
    println!("dec {:?} src {:?}", &pa[0].data[..8], &pb[0].data[..8]);
    let mut err = 0f64;
    for i in 0..n {
        let d = f64::from(pa[0].data[i]) - f64::from(pb[0].data[i]);
        err += d * d;
    }
    let mse = err / n as f64;
    if mse == 0.0 {
        99.0
    } else {
        10.0 * (255.0f64 * 255.0 / mse).log10()
    }
}

fn round_trip(codec: Codec) {
    let Some(backend) = backend() else { return };
    if backend
        .capabilities()
        .find(
            hwmedia_core::Media::Video,
            hwmedia_core::Direction::Encode,
            &codec,
        )
        .is_empty()
    {
        println!("skipped: no {codec} encoder on this GPU");
        return;
    }
    let chunks = encode_stream(&backend, codec.clone(), 30, &[10]);
    assert_eq!(chunks.len(), 30, "encoder lost frames");
    assert!(chunks[0].key, "first chunk is a key chunk");
    assert!(chunks[10].key, "requested key frame is a key chunk");
    assert!(!chunks[1].key && !chunks[9].key, "unrequested key frames");
    let pts: Vec<i64> = chunks.iter().map(|c| c.pts_us).collect();
    let want: Vec<i64> = (0..30).map(|n| i64::from(n) * 33_333).collect();
    assert_eq!(pts, want);
    let frames = decode_stream(&backend, codec, &chunks);
    assert_eq!(frames.len(), 30, "decoder lost frames");
    for (n, frame) in frames.iter().enumerate() {
        assert_eq!(frame.pts_us, want[n]);
        assert_eq!((frame.width, frame.height), (W, H));
        let psnr = luma_psnr(frame, &nv12(want[n], n as u32));
        assert!(psnr > 28.0, "frame {n} psnr {psnr}");
    }
}

#[test]
fn h264_round_trip() {
    round_trip(Codec::H264);
}

#[test]
fn hevc_round_trip() {
    round_trip(Codec::Hevc);
}

#[test]
fn av1_round_trip() {
    round_trip(Codec::Av1);
}

#[test]
fn no_driver_reports_no_hardware() {
    let err = NvidiaBackend::probe_ordinal(9999)
        .err()
        .expect("ordinal 9999 must not exist");
    assert_eq!(err.kind, hwmedia_core::ErrorKind::NoHardware);
}

#[test]
fn delta_first_is_refused() {
    let Some(backend) = backend() else { return };
    let mut decoder = backend
        .open_video_decoder(decoder_config(Codec::H264))
        .unwrap();
    match decoder.submit(Chunk::new(vec![0; 8], 0, false)) {
        Err(SubmitError::Failed(e, _)) => assert_eq!(e.kind, hwmedia_core::ErrorKind::InvalidState),
        _ => panic!("delta chunk accepted first"),
    }
}

#[test]
fn closed_instances_refuse_work() {
    let Some(backend) = backend() else { return };
    let mut encoder = backend
        .open_video_encoder(encoder_config(Codec::H264))
        .unwrap();
    encoder.close();
    encoder.close();
    assert!(encoder.poll().is_none());
    assert!(encoder.flush().is_err());
    assert!(encoder.reset().is_err());
    let input = VideoEncoderInput {
        frame: nv12(0, 0),
        key_frame: true,
    };
    match encoder.submit(input) {
        Err(SubmitError::Failed(e, _)) => assert_eq!(e.kind, hwmedia_core::ErrorKind::InvalidState),
        _ => panic!("submit after close accepted"),
    }
}

#[test]
fn encoder_back_pressure_and_reset() {
    let Some(backend) = backend() else { return };
    let mut encoder = backend
        .open_video_encoder(encoder_config(Codec::H264))
        .unwrap();
    let mut full = false;
    for n in 0..64u32 {
        let input = VideoEncoderInput {
            frame: nv12(i64::from(n), n),
            key_frame: n == 0,
        };
        match encoder.submit(input) {
            Ok(()) => {}
            Err(SubmitError::Full(_)) => {
                full = true;
                break;
            }
            Err(SubmitError::Failed(e, _)) => panic!("{e}"),
        }
    }
    assert!(full, "queue never reported Full");
    encoder.reset().unwrap();
    let mut events = Vec::new();
    let input = VideoEncoderInput {
        frame: nv12(5_000_000, 1),
        key_frame: false,
    };
    encoder.submit(input).map_err(|_| ()).unwrap();
    let id = encoder.flush().unwrap();
    drain(encoder.as_mut(), &mut events, |ev| {
        ev.iter()
            .any(|e| matches!(e, Event::Flushed(got) if *got == id))
    });
    let outputs: Vec<i64> = events
        .iter()
        .filter_map(|e| match e {
            Event::Output(c) => Some(c.pts_us),
            _ => None,
        })
        .collect();
    assert_eq!(outputs, vec![5_000_000]);
}
