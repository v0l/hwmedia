#![cfg(all(feature = "conformance", target_os = "android"))]

use std::sync::Arc;
use std::time::{Duration, Instant};

use hwmedia::conformance::{
    run_audio, run_images, run_skipping, AudioStreams, AudioSubject, ImageSubject, RealStreams,
    Subject,
};
use hwmedia::{
    AudioData, AudioDecoderConfig, AudioEncoderConfig, Chunk, Codec, Direction, Event, FrameData,
    Implementation, Media, PixelFormat, Plane, RateControl, SampleFormat, Samples,
    VideoDecoderConfig, VideoEncoderConfig, VideoEncoderInput, VideoFrame,
};

#[path = "support/streams.rs"]
mod streams;

const W: u32 = 640;
const H: u32 = 360;

fn dims(codec: &Codec) -> (u32, u32) {
    let caps = hwmedia::android::backend().capabilities();
    let limit = caps
        .find(Media::Video, Direction::Encode, codec)
        .iter()
        .map(|e| (e.max_width, e.max_height))
        .max()
        .unwrap_or((W, H));
    (W.min(limit.0) & !1, H.min(limit.1) & !1)
}

fn frame_sized(w: u32, h: u32, pts: i64) -> VideoFrame {
    let mut data = vec![128u8; (w * h * 3 / 2) as usize];
    for y in 0..h {
        for x in 0..w {
            data[(y * w + x) as usize] = (20 + x * 120 / w + y * 60 / h) as u8;
        }
    }
    VideoFrame {
        width: w,
        height: h,
        pts_us: pts,
        duration_us: None,
        color: Default::default(),
        hdr: None,
        data: FrameData::Cpu {
            format: PixelFormat::Nv12,
            planes: vec![Plane {
                data,
                stride: w as usize,
            }],
        },
    }
}

fn frame(pts: i64) -> VideoFrame {
    frame_sized(W, H, pts)
}

fn encoder_config(codec: Codec) -> VideoEncoderConfig {
    let (width, height) = dims(&codec);
    VideoEncoderConfig {
        codec,
        width,
        height,
        frame_rate_num: 30,
        frame_rate_den: 1,
        bitrate_bps: 2_000_000,
        rate_control: RateControl::Cbr,
        allow_not_hardware: true,
        ..Default::default()
    }
}

fn drain_until_flushed<T>(
    inst: &mut dyn hwmedia::Instance<Input = impl Sized, Output = T>,
    id: hwmedia::FlushId,
) -> Vec<T> {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut out = Vec::new();
    while Instant::now() < deadline {
        match inst.poll() {
            Some(Event::Output(o)) => out.push(o),
            Some(Event::Flushed(got)) if got == id => return out,
            Some(Event::Error(e)) => panic!("{e}"),
            _ => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    panic!("flush never completed");
}

fn key_chunk(codec: Codec) -> Chunk {
    let (w, h) = dims(&codec);
    let mut encoder = hwmedia::android::backend()
        .open_video_encoder(encoder_config(codec))
        .expect("open encoder");
    assert!(encoder
        .submit(VideoEncoderInput {
            frame: frame_sized(w, h, 0),
            key_frame: true
        })
        .is_ok());
    let id = encoder.flush().unwrap();
    let chunks = drain_until_flushed(encoder.as_mut(), id);
    encoder.close();
    chunks
        .into_iter()
        .find(|c| c.key)
        .expect("a key chunk from the encoder")
}

fn print_caps() {
    println!("{}", hwmedia::android::backend().capabilities().table());
}

fn video_subject(codec: Codec) -> Subject {
    print_caps();
    let key = key_chunk(codec.clone());
    let (w, h) = dims(&codec);
    Subject {
        name: format!("android {codec}"),
        factory: Box::new(hwmedia::android::backend),
        video_decoder: VideoDecoderConfig {
            codec: codec.clone(),
            width: w,
            height: h,
            allow_not_hardware: true,
            ..Default::default()
        },
        video_encoder: encoder_config(codec),
        unsupported_codec: Codec::ProRes,
        real: Some(RealStreams {
            chunk: Arc::new(move |pts| {
                let mut c = key.clone();
                c.pts_us = pts;
                c
            }),
            frame: Arc::new(move |pts| frame_sized(w, h, pts)),
            decoder_outputs_sorted: false,
        }),
    }
}

fn emulator_skips(codec: &Codec) -> Vec<(&'static str, &'static str)> {
    let caps = hwmedia::android::backend().capabilities();
    let hardware = caps
        .find(Media::Video, Direction::Decode, codec)
        .iter()
        .any(|e| e.implementation == Implementation::Hardware);
    if hardware {
        return Vec::new();
    }
    let mut skips = vec![(
        "video_decoder_instance_limit_is_enforced",
        "the selected decoder is NotHardware and the emulator goldfish codec fails configure with media status -10000 after about 18 to 21 open instances, so the limit probe needs a device",
    )];
    if *codec == Codec::Vp9 {
        let lost = "the selected decoder is NotHardware and the emulator goldfish vp9 decoder returns no output for these chunks, so this needs a device";
        skips.push(("video_decoder_flush_barrier_ordering", lost));
        skips.push(("video_decoder_reset_drops_pending_work", lost));
        skips.push(("video_decoder_timestamps_survive_round_trip", lost));
    }
    skips
}

fn check_video(codec: Codec) {
    let skips = emulator_skips(&codec);
    let report = run_skipping(&video_subject(codec), &skips);
    for line in report.lines() {
        println!("{line}");
    }
    assert!(report.passed());
}

#[test]
fn android_native_output_is_a_hardware_buffer() {
    let key = key_chunk(Codec::H264);
    let mut decoder = hwmedia::android::backend()
        .open_video_decoder(VideoDecoderConfig {
            codec: Codec::H264,
            width: W,
            height: H,
            output: hwmedia::OutputPreference::Native,
            allow_not_hardware: true,
            ..Default::default()
        })
        .expect("open native decoder");
    assert!(decoder.submit(key).is_ok());
    let id = decoder.flush().unwrap();
    let frames = drain_until_flushed(decoder.as_mut(), id);
    assert_eq!(frames.len(), 1);
    match &frames[0].data {
        FrameData::Native(native) => {
            assert_eq!(native.kind, hwmedia::NativeKind::AHardwareBuffer);
            assert_ne!(native.handle, 0);
        }
        other => panic!("expected a native frame, got {other:?}"),
    }
    let held = frames.into_iter().next().unwrap();
    decoder.close();
    drop(held);
}

#[test]
fn android_encoder_flush_counts() {
    let mut config = encoder_config(Codec::H264);
    config.rate_control = RateControl::Vbr;
    config.bitrate_bps = 20_000_000;
    let mut enc = hwmedia::android::backend()
        .open_video_encoder(config)
        .unwrap();
    for round in 0..3i64 {
        for n in 0..7i64 {
            let pts = (round * 7 + n) * 33_333;
            loop {
                let input = VideoEncoderInput {
                    frame: frame(pts),
                    key_frame: false,
                };
                if enc.submit(input).is_ok() {
                    break;
                }
                let _ = enc.poll();
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let id = enc.flush().unwrap();
        let out = drain_until_flushed(enc.as_mut(), id);
        assert_eq!(out.len(), 7, "round {round}");
    }
}

#[test]
fn android_hevc_conformance() {
    check_video(Codec::Hevc);
}

#[test]
fn android_vp9_conformance() {
    check_video(Codec::Vp9);
}

#[test]
fn android_h264_conformance() {
    check_video(Codec::H264);
}

#[test]
fn android_software_codecs_are_never_reported_as_hardware() {
    let caps = hwmedia::android::backend().capabilities();
    for entry in &caps.entries {
        if entry.media == Media::Image {
            assert_eq!(entry.implementation, Implementation::NotHardware);
        }
    }
    let google = caps.entries.iter().filter(|e| e.media == Media::Audio);
    for entry in google {
        println!(
            "{:?} {} {:?}",
            entry.direction, entry.codec, entry.implementation
        );
    }
}

#[test]
fn android_refuses_not_hardware_without_the_flag() {
    let backend = hwmedia::android::backend();
    let caps = backend.capabilities();
    for entry in &caps.entries {
        if entry.implementation == Implementation::NotHardware
            && entry.media == Media::Video
            && entry.direction == Direction::Decode
        {
            let err = backend
                .open_video_decoder(VideoDecoderConfig {
                    codec: entry.codec.clone(),
                    width: 320,
                    height: 240,
                    allow_not_hardware: false,
                    ..Default::default()
                })
                .err()
                .expect("must refuse");
            assert_eq!(err.kind, hwmedia::ErrorKind::NoHardware, "{}", entry.codec);
        }
    }
}

const AUDIO_RATE: u32 = 48_000;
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
    let mut encoder = hwmedia::android::backend()
        .open_audio_encoder(audio_encoder_config(codec))
        .expect("open audio encoder");
    for n in 0..12i64 {
        let block = audio_block(n * 1_000_000 * AUDIO_FRAMES as i64 / i64::from(AUDIO_RATE));
        loop {
            match encoder.submit(block.clone()) {
                Ok(()) => break,
                Err(_) => {
                    let _ = encoder.poll();
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }
    let id = encoder.flush().unwrap();
    let chunks = drain_until_flushed(encoder.as_mut(), id);
    encoder.close();
    assert!(chunks.len() >= 3, "{} chunks", chunks.len());
    chunks
}

fn audio_subject(codec: Codec) -> AudioSubject {
    let chunks = encoded_chunks(codec.clone());
    let template = chunks[2].clone();
    AudioSubject {
        name: format!("android {codec}"),
        factory: Box::new(hwmedia::android::backend),
        decoder: AudioDecoderConfig {
            codec: codec.clone(),
            sample_rate: AUDIO_RATE,
            channels: 2,
            object_audio: false,
            side_data: template.side_data.clone(),
            sample_format: None,
            allow_not_hardware: true,
        },
        encoder: audio_encoder_config(codec),
        unsupported_codec: Codec::Alac,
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

fn decode_all<T>(
    mut inst: Box<dyn hwmedia::Instance<Input = Chunk, Output = T>>,
    chunks: Vec<Chunk>,
) -> Vec<T> {
    let mut out = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    for mut chunk in chunks {
        loop {
            assert!(Instant::now() < deadline, "submit never accepted");
            match inst.submit(chunk) {
                Ok(()) => break,
                Err(hwmedia::SubmitError::Full(back)) => chunk = back,
                Err(hwmedia::SubmitError::Failed(e, _)) => panic!("{e}"),
            }
            match inst.poll() {
                Some(Event::Output(o)) => out.push(o),
                Some(Event::Error(e)) => panic!("{e}"),
                _ => std::thread::sleep(Duration::from_millis(1)),
            }
        }
    }
    let id = inst.flush().unwrap();
    out.extend(drain_until_flushed(inst.as_mut(), id));
    inst.close();
    out
}

#[test]
fn android_vp8_and_av1_fixtures_decode_every_frame() {
    let subjects: [(Codec, &[u8], u32, u32); 2] = [
        (Codec::Vp8, include_bytes!("fixtures/vp8.ivf"), 320, 240),
        (Codec::Av1, include_bytes!("fixtures/av1_8.ivf"), 192, 160),
    ];
    for (codec, data, width, height) in subjects {
        let chunks = streams::ivf_units(data);
        let count = chunks.len();
        let decoder = hwmedia::android::backend()
            .open_video_decoder(VideoDecoderConfig {
                codec: codec.clone(),
                width,
                height,
                allow_not_hardware: true,
                ..Default::default()
            })
            .expect("open video decoder");
        let frames = decode_all(decoder, chunks);
        println!("{codec}: {} of {count} frames", frames.len());
        assert_eq!(frames.len(), count, "{codec}");
        assert!(frames
            .iter()
            .all(|f| (f.width, f.height) == (width, height)));
    }
}

#[test]
fn android_aac_fixture_decodes() {
    let mut rest: &[u8] = include_bytes!("fixtures/sine.aac");
    let mut chunks = Vec::new();
    while rest.len() > 7 {
        let len = (usize::from(rest[3] & 3) << 11)
            | (usize::from(rest[4]) << 3)
            | usize::from(rest[5] >> 5);
        let pts = chunks.len() as i64 * 21_333;
        chunks.push(Chunk::new(rest[7..len].to_vec(), pts, true));
        rest = &rest[len..];
    }
    let decoder = hwmedia::android::backend()
        .open_audio_decoder(AudioDecoderConfig {
            codec: Codec::Aac,
            sample_rate: 48000,
            channels: 2,
            side_data: vec![hwmedia::SideData::AudioSpecificConfig(vec![0x11, 0x90])],
            allow_not_hardware: true,
            ..Default::default()
        })
        .expect("open audio decoder");
    let frames: usize = decode_all(decoder, chunks)
        .iter()
        .map(AudioData::frames)
        .sum();
    println!("aac: {frames} frames");
    assert!(frames >= 4000, "aac: {frames} frames");
}

fn fixture_config(codec: Codec, side_data: Vec<hwmedia::SideData>) -> AudioDecoderConfig {
    AudioDecoderConfig {
        codec,
        sample_rate: 48000,
        channels: 2,
        side_data,
        allow_not_hardware: true,
        ..Default::default()
    }
}

fn decoded_fixture(codec: Codec, side_data: Vec<hwmedia::SideData>, packets: Vec<&[u8]>) -> usize {
    let decoder = hwmedia::android::backend()
        .open_audio_decoder(fixture_config(codec.clone(), side_data))
        .expect("open audio decoder");
    let chunks = packets
        .iter()
        .zip(0..)
        .map(|(p, n)| Chunk::new(p.to_vec(), n * 24_000, true))
        .collect();
    let out = decode_all(decoder, chunks);
    assert!(out
        .iter()
        .all(|a| (a.sample_rate, a.channels) == (48000, 2)));
    let frames = out.iter().map(AudioData::frames).sum();
    println!("{codec}: {frames} frames");
    frames
}

#[test]
fn android_mp3_fixture_decodes() {
    let data: &[u8] = include_bytes!("fixtures/sine.mp3");
    let frames = decoded_fixture(Codec::Mp3, Vec::new(), data.chunks(384).collect());
    assert!(frames >= 4000, "mp3: {frames} frames");
}

#[test]
fn android_flac_fixture_decodes_every_sample() {
    let data: &[u8] = include_bytes!("fixtures/sine.flac");
    let packets = vec![&data[8286..9583], &data[9583..]];
    let header = vec![hwmedia::SideData::Raw(data[..8286].to_vec())];
    assert_eq!(decoded_fixture(Codec::Flac, header, packets), 4800);
    let err = hwmedia::android::backend()
        .open_audio_decoder(fixture_config(Codec::Flac, Vec::new()))
        .err()
        .expect("refused without the header");
    assert_eq!(err.kind, hwmedia::ErrorKind::InvalidConfig);
}

#[test]
fn android_vp8_encoder_conformance() {
    check_video(Codec::Vp8);
}

#[test]
fn android_av1_encoder_conformance() {
    check_video(Codec::Av1);
}

#[test]
fn android_webp_fixture_decodes() {
    let decoder = hwmedia::android::backend()
        .open_image_decoder(hwmedia::ImageDecoderConfig {
            codec: Codec::Webp,
            output: hwmedia::OutputPreference::Cpu(PixelFormat::Rgba8),
            allow_not_hardware: true,
        })
        .expect("open image decoder");
    let data = include_bytes!("fixtures/red.webp").to_vec();
    let images = decode_all(decoder, vec![Chunk::new(data, 0, true)]);
    assert_eq!(images.len(), 1);
    assert_eq!((images[0].width, images[0].height), (64, 48));
    let FrameData::Cpu { planes, .. } = &images[0].data else {
        panic!("not a CPU image");
    };
    let pixel = &planes[0].data[..4];
    println!("webp: first pixel {pixel:?}");
    assert!(
        pixel[0] > 200 && pixel[1] < 60 && pixel[2] < 60,
        "{pixel:?}"
    );
}

#[test]
fn android_encoder_chunks_start_with_the_bitstream_not_the_codec_config() {
    type StartsRight = fn(&[u8]) -> bool;
    let subjects: [(Codec, StartsRight); 3] = [
        (Codec::Vp8, |d| d[3..6] == [0x9d, 0x01, 0x2a]),
        (Codec::Vp9, |d| d[0] & 0xc0 == 0x80),
        (Codec::Av1, |d| d[..2] == [0x12, 0x00]),
    ];
    for (codec, starts_right) in subjects {
        let mut encoder = hwmedia::android::backend()
            .open_video_encoder(encoder_config(codec.clone()))
            .unwrap();
        let (w, h) = dims(&codec);
        let mut input = VideoEncoderInput {
            frame: frame_sized(w, h, 0),
            key_frame: true,
        };
        while let Err(hwmedia::SubmitError::Full(back)) = encoder.submit(input) {
            input = back;
            std::thread::sleep(Duration::from_millis(1));
        }
        let id = encoder.flush().unwrap();
        let chunks = drain_until_flushed(encoder.as_mut(), id);
        let head = &chunks[0].data[..8];
        assert!(chunks[0].key && starts_right(head), "{codec}: {head:02x?}");
    }
}

#[test]
fn android_opus_conformance() {
    check_audio(Codec::Opus);
}

#[test]
fn android_aac_conformance() {
    check_audio(Codec::Aac);
}

fn image_subject(codec: Codec) -> ImageSubject {
    ImageSubject {
        name: format!("android {codec}"),
        factory: Box::new(hwmedia::android::backend),
        codec,
        allow_not_hardware: true,
        verify_pixels: true,
        unsupported_codec: Codec::Heic,
    }
}

fn check_image(codec: Codec) {
    let report = run_images(&image_subject(codec));
    for line in report.lines() {
        println!("{line}");
    }
    assert!(report.passed());
}

#[test]
fn android_jpeg_image_conformance() {
    check_image(Codec::Jpeg);
}

#[test]
fn android_png_image_conformance() {
    check_image(Codec::Png);
}

fn tunnel_config(codec: Codec) -> hwmedia::PresentedVideoDecoderConfig {
    hwmedia::PresentedVideoDecoderConfig {
        decoder: VideoDecoderConfig {
            codec,
            width: 640,
            height: 360,
            allow_not_hardware: true,
            ..Default::default()
        },
        target: hwmedia::PresentTarget::Tunnel {
            audio_session_id: 1,
            window: 1,
        },
        clock: hwmedia::ClockOwner::Platform,
    }
}

#[test]
fn android_tunnel_open_follows_the_tunneled_capability() {
    print_caps();
    let backend = hwmedia::android::backend();
    let caps = backend.capabilities();
    for entry in &caps.entries {
        if entry.media != Media::Video || entry.direction != Direction::Decode {
            continue;
        }
        assert_eq!(
            entry.output.present.is_some(),
            entry.tunneled,
            "{} presents exactly when it tunnels",
            entry.codec
        );
        if !entry.tunneled {
            let err = backend
                .open_presented_video_decoder(tunnel_config(entry.codec.clone()))
                .err()
                .expect("refused");
            assert_eq!(err.kind, hwmedia::ErrorKind::Unsupported);
        }
    }
}

#[test]
fn android_probe_agrees_with_dumpsys() {
    let Ok(out) = std::process::Command::new("dumpsys")
        .arg("media.player")
        .output()
    else {
        println!("dumpsys is not available, skipped");
        return;
    };
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let infos = hwmedia::android::dump::parse_media_codec_dump(&text);
    assert!(!infos.is_empty(), "dumpsys media.player listed no codec");
    let from_dump = hwmedia::android::dump::capabilities_from_infos(&infos);
    let device = hwmedia::android::backend().capabilities();
    println!("device probe\n{}", device.table());
    println!("dumpsys\n{}", from_dump.table());
    let audio_decoders = |caps: &hwmedia::Capabilities| {
        let mut codecs: Vec<String> = caps
            .entries
            .iter()
            .filter(|e| e.media == Media::Audio && e.direction == Direction::Decode)
            .map(|e| e.codec.to_string())
            .collect();
        codecs.sort();
        codecs.dedup();
        codecs
    };
    assert_eq!(audio_decoders(&device), audio_decoders(&from_dump));
    for entry in device
        .entries
        .iter()
        .filter(|e| e.media == Media::Video && e.direction == Direction::Decode)
    {
        let dumped = from_dump.find(Media::Video, Direction::Decode, &entry.codec);
        assert!(!dumped.is_empty(), "{} missing from dumpsys", entry.codec);
        assert_eq!(
            entry.tunneled,
            dumped.iter().any(|d| d.tunneled),
            "tunneled for {}",
            entry.codec
        );
        assert_eq!(
            entry.secure,
            dumped.iter().any(|d| d.secure),
            "secure for {}",
            entry.codec
        );
    }
}
