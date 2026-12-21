#![cfg(all(feature = "conformance", target_os = "macos"))]

use std::sync::Arc;
use std::time::{Duration, Instant};

use hwmedia::conformance::{run, run_audio, AudioStreams, AudioSubject, RealStreams, Subject};
use hwmedia::{
    AudioData, AudioDecoderConfig, AudioEncoderConfig, Chunk, Codec, Event, FrameData, PixelFormat,
    Plane, RateControl, SampleFormat, Samples, VideoDecoderConfig, VideoEncoderConfig,
    VideoEncoderInput, VideoFrame,
};

const W: u32 = 640;
const H: u32 = 360;

fn frame(pts: i64) -> VideoFrame {
    let mut data = vec![128u8; (W * H * 3 / 2) as usize];
    for y in 0..H {
        for x in 0..W {
            data[(y * W + x) as usize] = (20 + x * 120 / W + y * 60 / H) as u8;
        }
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
        bitrate_bps: 2_000_000,
        rate_control: RateControl::Vbr,
        ..Default::default()
    }
}

fn key_chunk(codec: Codec) -> Chunk {
    let mut encoder = hwmedia::apple::open_encoder_with_options(
        encoder_config(codec),
        hwmedia::apple::EncoderOptions {
            frame_reordering: true,
        },
    )
    .expect("open encoder");
    assert!(encoder
        .submit(VideoEncoderInput {
            frame: frame(0),
            key_frame: true
        })
        .is_ok());
    let id = encoder.flush().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut chunk = None;
    while Instant::now() < deadline {
        match encoder.poll() {
            Some(Event::Output(c)) => chunk = Some(c),
            Some(Event::Flushed(got)) if got == id => break,
            Some(Event::Error(e)) => panic!("{e}"),
            _ => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    encoder.close();
    chunk.expect("key chunk")
}

fn subject(codec: Codec) -> Option<Subject> {
    let probe = hwmedia::apple::backend();
    if probe
        .capabilities()
        .find(hwmedia::Media::Video, hwmedia::Direction::Encode, &codec)
        .is_empty()
    {
        println!("skipped: no hardware {codec} encoder");
        return None;
    }
    let key = key_chunk(codec.clone());
    Some(Subject {
        name: format!("apple {codec}"),
        factory: Box::new(hwmedia::apple::backend),
        video_decoder: VideoDecoderConfig {
            codec: codec.clone(),
            width: W,
            height: H,
            ..Default::default()
        },
        video_encoder: encoder_config(codec),
        unsupported_codec: Codec::Vp8,
        real: Some(RealStreams {
            chunk: Arc::new(move |pts| {
                let mut c = key.clone();
                c.pts_us = pts;
                c
            }),
            frame: Arc::new(frame),
            decoder_outputs_sorted: true,
        }),
    })
}

static HARDWARE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn check(codec: Codec) {
    let _serial = HARDWARE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(subject) = subject(codec) else {
        return;
    };
    let report = run(&subject);
    for line in report.lines() {
        println!("{line}");
    }
    assert!(report.passed());
}

#[test]
fn apple_h264_conformance() {
    check(Codec::H264);
}

#[test]
fn apple_hevc_conformance() {
    check(Codec::Hevc);
}

const AUDIO_RATE: u32 = 44_100;
const AUDIO_FRAMES: usize = 1024;

fn audio_block(pts_us: i64) -> AudioData {
    let first = pts_us * i64::from(AUDIO_RATE) / 1_000_000;
    let mut samples = Vec::with_capacity(AUDIO_FRAMES * 2);
    for n in 0..AUDIO_FRAMES as i64 {
        let t = (first + n) as f32 / AUDIO_RATE as f32;
        samples.push((t * 440.0 * std::f32::consts::TAU).sin() * 0.5);
        samples.push((t * 660.0 * std::f32::consts::TAU).sin() * 0.4);
    }
    AudioData {
        sample_rate: AUDIO_RATE,
        channels: 2,
        format: SampleFormat::F32Interleaved,
        pts_us,
        samples: Samples::F32(samples),
    }
}

fn audio_encoder_config(codec: Codec) -> AudioEncoderConfig {
    AudioEncoderConfig {
        codec,
        sample_rate: AUDIO_RATE,
        channels: 2,
        bitrate_bps: 128_000,
        allow_not_hardware: true,
    }
}

fn encoded_chunks(codec: Codec) -> Vec<Chunk> {
    let mut encoder = hwmedia::apple::backend()
        .open_audio_encoder(audio_encoder_config(codec))
        .expect("open audio encoder");
    for n in 0..12i64 {
        let block = audio_block(n * 1_000_000 * AUDIO_FRAMES as i64 / i64::from(AUDIO_RATE));
        assert!(encoder.submit(block).is_ok());
    }
    let id = encoder.flush().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut chunks = Vec::new();
    while Instant::now() < deadline {
        match encoder.poll() {
            Some(Event::Output(c)) => chunks.push(c),
            Some(Event::Flushed(got)) if got == id => break,
            Some(Event::Error(e)) => panic!("{e}"),
            _ => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    encoder.close();
    assert!(chunks.len() >= 3);
    chunks
}

fn audio_subject(codec: Codec) -> AudioSubject {
    let chunks = encoded_chunks(codec.clone());
    let template = chunks[2].clone();
    AudioSubject {
        name: format!("apple {codec}"),
        factory: Box::new(hwmedia::apple::backend),
        decoder: AudioDecoderConfig {
            codec: codec.clone(),
            sample_rate: AUDIO_RATE,
            channels: 2,
            side_data: template.side_data.clone(),
            sample_format: None,
            allow_not_hardware: true,
            object_audio: false,
        },
        encoder: audio_encoder_config(codec),
        unsupported_codec: Codec::Flac,
        real: Some(AudioStreams {
            chunk: Arc::new(move |pts| {
                let mut c = template.clone();
                c.pts_us = pts;
                c
            }),
            block: Arc::new(audio_block),
        }),
    }
}

fn check_audio(codec: Codec) {
    let report = run_audio(&audio_subject(codec));
    for line in report.lines() {
        println!("{line}");
    }
    assert!(report.passed());
}

#[test]
fn apple_aac_conformance() {
    check_audio(Codec::Aac);
}

#[test]
fn apple_alac_conformance() {
    check_audio(Codec::Alac);
}
