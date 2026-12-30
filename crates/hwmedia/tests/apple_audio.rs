#![cfg(any(target_os = "macos", target_os = "ios"))]

use std::time::{Duration, Instant};

use hwmedia::apple::backend;
use hwmedia::{
    AudioData, AudioDecoderConfig, AudioEncoderConfig, Chunk, Codec, Direction, ErrorKind, Event,
    Instance, Media, SampleFormat, Samples, SideData,
};

const RATE: u32 = 44_100;
const CHANNELS: u16 = 2;
const BLOCK: usize = 1000;

fn sine(frames: usize, from: usize, format: SampleFormat) -> AudioData {
    let mut samples = Vec::with_capacity(frames * 2);
    for n in from..from + frames {
        let t = n as f32 / RATE as f32;
        samples.push((t * 440.0 * std::f32::consts::TAU).sin() * 0.5);
        samples.push((t * 660.0 * std::f32::consts::TAU).sin() * 0.4);
    }
    let pts_us = (from as i64 * 1_000_000) / i64::from(RATE);
    let samples = match format {
        SampleFormat::F32Interleaved => Samples::F32(samples),
        SampleFormat::I16Interleaved => {
            Samples::I16(samples.iter().map(|s| (s * 32768.0) as i16).collect())
        }
        SampleFormat::F32Planar => {
            let mut planar: Vec<f32> = samples.iter().step_by(2).copied().collect();
            planar.extend(samples.iter().skip(1).step_by(2));
            Samples::F32(planar)
        }
        SampleFormat::I16Planar => {
            let mut planar: Vec<i16> = samples
                .iter()
                .step_by(2)
                .map(|s| (s * 32768.0) as i16)
                .collect();
            planar.extend(
                samples
                    .iter()
                    .skip(1)
                    .step_by(2)
                    .map(|s| (s * 32768.0) as i16),
            );
            Samples::I16(planar)
        }
    };
    AudioData {
        sample_rate: RATE,
        channels: CHANNELS,
        format,
        pts_us,
        samples,
    }
}

fn drive<I, O>(inst: &mut dyn Instance<Input = I, Output = O>, inputs: Vec<I>) -> Vec<O> {
    let mut out = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    let collect = |inst: &mut dyn Instance<Input = I, Output = O>, out: &mut Vec<O>| {
        while let Some(event) = inst.poll() {
            match event {
                Event::Output(o) => out.push(o),
                Event::Error(e) => panic!("{e}"),
                _ => {}
            }
        }
    };
    for input in inputs {
        let mut input = input;
        loop {
            match inst.submit(input) {
                Ok(()) => break,
                Err(hwmedia::SubmitError::Full(back)) => {
                    input = back;
                    collect(inst, &mut out);
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(hwmedia::SubmitError::Failed(e, _)) => panic!("{e}"),
            }
        }
    }
    let id = inst.flush().unwrap();
    loop {
        assert!(Instant::now() < deadline, "flush never completed");
        match inst.poll() {
            Some(Event::Output(o)) => out.push(o),
            Some(Event::Flushed(got)) if got == id => break,
            Some(Event::Error(e)) => panic!("{e}"),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    out
}

fn encode(codec: Codec, blocks: usize, format: SampleFormat) -> (Vec<Chunk>, Vec<f32>) {
    let mut encoder = backend()
        .open_audio_encoder(AudioEncoderConfig {
            codec,
            sample_rate: RATE,
            channels: CHANNELS,
            bitrate_bps: 128_000,
            allow_not_hardware: true,
        })
        .expect("open encoder");
    let inputs: Vec<AudioData> = (0..blocks)
        .map(|b| sine(BLOCK, b * BLOCK, format))
        .collect();
    let reference = sine(blocks * BLOCK, 0, SampleFormat::F32Interleaved);
    let Samples::F32(reference) = reference.samples else {
        unreachable!()
    };
    let chunks = drive(encoder.as_mut(), inputs);
    encoder.close();
    (chunks, reference)
}

fn decode(codec: Codec, chunks: Vec<Chunk>, format: SampleFormat) -> Vec<AudioData> {
    let side_data = chunks
        .first()
        .map(|c| c.side_data.clone())
        .unwrap_or_default();
    let mut decoder = backend()
        .open_audio_decoder(AudioDecoderConfig {
            codec,
            sample_rate: RATE,
            channels: CHANNELS,
            side_data,
            sample_format: Some(format),
            allow_not_hardware: true,
            object_audio: false,
        })
        .expect("open decoder");
    let out = drive(decoder.as_mut(), chunks);
    decoder.close();
    out
}

fn flatten(decoded: &[AudioData]) -> Vec<f32> {
    let mut out = Vec::new();
    for d in decoded {
        match &d.samples {
            Samples::F32(v) => out.extend(v),
            Samples::I16(v) => out.extend(v.iter().map(|s| f32::from(*s) / 32768.0)),
        }
    }
    out
}

#[test]
fn every_rate_and_channel_count_round_trips_or_is_refused_at_open() {
    let rates = [8000, 16_000, 22_050, 44_100, 48_000, 96_000, 192_000];
    let mut failures = Vec::new();
    for codec in [Codec::Aac, Codec::Alac] {
        for rate in rates {
            for channels in [1u16, 2, 6, 8] {
                let case = format!("{codec} {rate} Hz {channels} ch");
                let opened = backend().open_audio_encoder(AudioEncoderConfig {
                    codec: codec.clone(),
                    sample_rate: rate,
                    channels,
                    bitrate_bps: 32_000 * u32::from(channels),
                    allow_not_hardware: true,
                });
                let mut encoder = match opened {
                    Ok(e) => e,
                    Err(e) => {
                        println!("{case}: encode refused {:?} {e}", e.kind);
                        if e.kind != ErrorKind::Unsupported {
                            failures.push(format!("{case}: {e}"));
                        }
                        continue;
                    }
                };
                let samples = vec![0.25f32; 4096 * usize::from(channels)];
                let input = AudioData {
                    sample_rate: rate,
                    channels,
                    format: SampleFormat::F32Interleaved,
                    pts_us: 0,
                    samples: Samples::F32(samples),
                };
                let chunks = drive(encoder.as_mut(), vec![input]);
                let side_data = chunks
                    .first()
                    .map(|c| c.side_data.clone())
                    .unwrap_or_default();
                let mut decoder = match backend().open_audio_decoder(AudioDecoderConfig {
                    codec: codec.clone(),
                    sample_rate: rate,
                    channels,
                    side_data,
                    sample_format: Some(SampleFormat::F32Interleaved),
                    allow_not_hardware: true,
                    object_audio: false,
                }) {
                    Ok(d) => d,
                    Err(e) => {
                        failures.push(format!("{case}: decode open {e}"));
                        continue;
                    }
                };
                let out = drive(decoder.as_mut(), chunks);
                let frames = flatten(&out).len() / usize::from(channels);
                if frames < 4096 || out.iter().any(|d| d.channels != channels) {
                    failures.push(format!("{case}: {frames} frames back"));
                }
                println!("{case}: {frames} frames");
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn caps_report_audio_codecs_as_not_hardware() {
    let caps = backend().capabilities();
    for codec in [Codec::Aac, Codec::Alac] {
        for direction in [Direction::Decode, Direction::Encode] {
            let found = caps.find(Media::Audio, direction, &codec);
            assert!(!found.is_empty(), "{codec} {direction:?} missing");
            assert!(found
                .iter()
                .all(|e| e.implementation == hwmedia::Implementation::NotHardware));
            assert!(found[0].sample_rates.contains(&44_100));
            assert!(found[0].max_channels >= 2);
        }
    }
    assert!(!caps
        .find(Media::Audio, Direction::Decode, &Codec::Opus)
        .is_empty());
    assert!(caps
        .find(Media::Audio, Direction::Encode, &Codec::Opus)
        .is_empty());
}

#[test]
fn audio_open_needs_allow_not_hardware() {
    let err = backend()
        .open_audio_encoder(AudioEncoderConfig {
            codec: Codec::Aac,
            sample_rate: RATE,
            channels: CHANNELS,
            bitrate_bps: 128_000,
            allow_not_hardware: false,
        })
        .err()
        .expect("refused");
    assert_eq!(err.kind, ErrorKind::NoHardware);
}

#[test]
fn alac_round_trip_is_lossless_with_timestamps() {
    let (chunks, reference) = encode(Codec::Alac, 20, SampleFormat::I16Interleaved);
    assert!(chunks[0].pts_us >= 0);
    let first = chunks[0].pts_us;
    let decoded = decode(Codec::Alac, chunks, SampleFormat::I16Interleaved);
    assert_eq!(decoded[0].pts_us, first);
    let flat = flatten(&decoded);
    assert_eq!(flat.len(), reference.len());
    for (got, want) in flat.iter().zip(&reference) {
        assert!((got - want).abs() <= 1.0 / 32768.0 + 1e-6);
    }
}

#[test]
fn aac_round_trip_keeps_the_signal_aligned() {
    let (chunks, reference) = encode(Codec::Aac, 40, SampleFormat::F32Interleaved);
    assert!(chunks[0].pts_us < 0, "priming must show as a negative pts");
    let packet_us = 1024i64 * 1_000_000 / i64::from(RATE);
    for pair in chunks.windows(2) {
        assert!((pair[1].pts_us - pair[0].pts_us - packet_us).abs() <= 1);
    }
    let decoded = decode(Codec::Aac, chunks, SampleFormat::F32Interleaved);
    let mut aligned = Vec::new();
    let mut frame_at = 0i64;
    for d in &decoded {
        let start = (d.pts_us * i64::from(RATE) + 500_000).div_euclid(1_000_000);
        let Samples::F32(v) = &d.samples else {
            unreachable!()
        };
        for (i, pair) in v.chunks(2).enumerate() {
            let at = start + i as i64;
            if at >= 0 {
                aligned.push((at, pair[0]));
            }
        }
        frame_at += d.frames() as i64;
    }
    assert!(frame_at > 0);
    let check = reference.len() / 2 - 2048;
    let mut error = 0f32;
    let mut counted = 0usize;
    for (at, sample) in aligned {
        let at = at as usize;
        if (4096..check).contains(&at) {
            error += (sample - reference[at * 2]).abs();
            counted += 1;
        }
    }
    assert!(counted > 10_000);
    assert!(
        error / (counted as f32) < 0.02,
        "mean error {}",
        error / counted as f32
    );
}

#[test]
fn encoder_publishes_the_audio_specific_config() {
    let (chunks, _) = encode(Codec::Aac, 4, SampleFormat::F32Interleaved);
    let asc = chunks[0]
        .side_data
        .iter()
        .find_map(|s| match s {
            SideData::AudioSpecificConfig(a) => Some(a.clone()),
            _ => None,
        })
        .expect("asc");
    assert_eq!(asc, vec![0x12, 0x10]);
}

fn ogg_packets(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut packets = Vec::new();
    let mut current = Vec::new();
    let mut at = 0;
    while at + 27 <= bytes.len() {
        assert_eq!(&bytes[at..at + 4], b"OggS");
        let segments = bytes[at + 26] as usize;
        let table = &bytes[at + 27..at + 27 + segments];
        let mut body = at + 27 + segments;
        for len in table {
            current.extend_from_slice(&bytes[body..body + *len as usize]);
            body += *len as usize;
            if *len < 255 {
                packets.push(std::mem::take(&mut current));
            }
        }
        at = body;
    }
    packets
}

#[test]
fn opus_stream_decodes_to_the_right_length_and_pitch() {
    let file = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/sine.opus"
    ))
    .unwrap();
    let packets = ogg_packets(&file);
    assert_eq!(&packets[0][..8], b"OpusHead");
    let chunks: Vec<Chunk> = packets
        .into_iter()
        .skip(2)
        .enumerate()
        .map(|(i, data)| {
            let mut c = Chunk::new(data, i as i64 * 20_000, true);
            c.duration_us = Some(20_000);
            c
        })
        .collect();
    let count = chunks.len();
    let mut decoder = backend()
        .open_audio_decoder(AudioDecoderConfig {
            codec: Codec::Opus,
            sample_rate: 48_000,
            channels: 2,
            side_data: Vec::new(),
            sample_format: None,
            allow_not_hardware: true,
            object_audio: false,
        })
        .expect("open opus decoder");
    let decoded = drive(decoder.as_mut(), chunks);
    decoder.close();
    assert_eq!(decoded.len(), count);
    assert_eq!(decoded[0].frames(), 840);
    assert_eq!(decoded[0].pts_us, 2_500);
    for (i, d) in decoded.iter().enumerate().skip(1) {
        assert_eq!(d.pts_us, i as i64 * 20_000);
        assert_eq!(d.frames(), 960, "packet {i}");
    }
    let flat = flatten(&decoded);
    let mono: Vec<f32> = flat.chunks(2).map(|p| p[0]).skip(2000).collect();
    let crossings = mono
        .windows(2)
        .filter(|w| w[0] <= 0.0 && w[1] > 0.0)
        .count();
    let seconds = mono.len() as f32 / 48_000.0;
    let hz = crossings as f32 / seconds;
    assert!((hz - 440.0).abs() < 15.0, "pitch {hz}");
}

#[test]
fn planar_and_i16_input_encode_the_same_audio() {
    for format in [SampleFormat::F32Planar, SampleFormat::I16Planar] {
        let (chunks, _) = encode(Codec::Alac, 6, format);
        let decoded = decode(Codec::Alac, chunks, SampleFormat::F32Planar);
        let Samples::F32(v) = &decoded[0].samples else {
            unreachable!()
        };
        let frames = decoded[0].frames();
        let want = sine(frames, 0, SampleFormat::F32Planar);
        let Samples::F32(w) = want.samples else {
            unreachable!()
        };
        assert_eq!(v.len(), w.len());
        for (a, b) in v.iter().zip(&w) {
            assert!((a - b).abs() < 2.0 / 32768.0);
        }
    }
}
