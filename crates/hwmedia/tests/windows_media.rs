#![cfg(target_os = "windows")]

use std::time::{Duration, Instant};

use hwmedia::windows::backend;
use hwmedia::{
    AudioData, AudioDecoderConfig, AudioEncoderConfig, Chunk, Codec, Direction, Error, ErrorKind,
    Event, FrameData, ImageData, ImageDecoderConfig, ImageEncoderConfig, Implementation, Media,
    PixelFormat, Plane, SampleFormat, Samples, SideData,
};

fn collect<O>(inst: &mut dyn hwmedia::Instance<Input = impl Sized, Output = O>) -> Vec<O> {
    let id = inst.flush().unwrap();
    let mut out = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        match inst.poll() {
            Some(Event::Output(o)) => out.push(o),
            Some(Event::Flushed(g)) if g == id => return out,
            Some(Event::Error(e)) => panic!("{e}"),
            _ => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    panic!("flush never arrived");
}

fn drive_all<I, O>(
    inst: &mut dyn hwmedia::Instance<Input = I, Output = O>,
    inputs: Vec<I>,
) -> Vec<O> {
    let mut out = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    for mut input in inputs {
        loop {
            match inst.submit(input) {
                Ok(()) => break,
                Err(hwmedia::SubmitError::Full(back)) => {
                    input = back;
                    match inst.poll() {
                        Some(Event::Output(o)) => out.push(o),
                        Some(Event::Error(e)) => panic!("{e}"),
                        _ => std::thread::sleep(Duration::from_millis(1)),
                    }
                    assert!(Instant::now() < deadline, "queue stayed full");
                }
                Err(hwmedia::SubmitError::Failed(e, _)) => panic!("{e}"),
            }
        }
    }
    out.extend(collect(inst));
    out
}

fn sine(frames: usize, rate: u32) -> AudioData {
    let samples: Vec<i16> = (0..frames)
        .map(|n| ((n as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 12000.0) as i16)
        .collect();
    AudioData {
        sample_rate: rate,
        channels: 1,
        format: SampleFormat::I16Interleaved,
        pts_us: 0,
        samples: Samples::I16(samples),
    }
}

#[test]
fn aac_round_trip_keeps_the_tone() {
    let b = backend();
    let mut enc = b
        .open_audio_encoder(AudioEncoderConfig {
            codec: Codec::Aac,
            sample_rate: 48000,
            channels: 1,
            bitrate_bps: 96_000,
            allow_not_hardware: true,
        })
        .unwrap();
    let input = sine(48000, 48000);
    let Samples::I16(original) = input.samples.clone() else {
        unreachable!()
    };
    let inputs: Vec<AudioData> = original
        .chunks(4800)
        .map(|piece| {
            let mut a = input.clone();
            a.samples = Samples::I16(piece.to_vec());
            a
        })
        .collect();
    let chunks: Vec<Chunk> = drive_all(enc.as_mut(), inputs);
    assert!(chunks.len() > 30, "got {} chunks", chunks.len());
    let asc = chunks[0]
        .side_data
        .iter()
        .find_map(|s| match s {
            SideData::AudioSpecificConfig(a) => Some(a.clone()),
            _ => None,
        })
        .expect("asc");
    assert!(asc.len() >= 2);
    let mut dec = b
        .open_audio_decoder(AudioDecoderConfig {
            codec: Codec::Aac,
            sample_rate: 48000,
            channels: 1,
            side_data: vec![SideData::AudioSpecificConfig(asc)],
            sample_format: None,
            allow_not_hardware: true,
            object_audio: false,
        })
        .unwrap();
    let pcm: Vec<AudioData> = drive_all(dec.as_mut(), chunks);
    let mut decoded = Vec::new();
    for p in &pcm {
        let Samples::I16(v) = &p.samples else {
            panic!("format")
        };
        decoded.extend_from_slice(v);
    }
    assert!(decoded.len() >= 40000, "decoded {}", decoded.len());
    let energy = |v: &[i16]| v.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / v.len() as f64;
    let mid = &decoded[8000..decoded.len() - 8000];
    let ratio = energy(mid) / energy(&original);
    assert!((0.5..2.0).contains(&ratio), "energy ratio {ratio}");
}

#[test]
fn aac_is_reported_as_not_hardware() {
    let caps = backend().capabilities();
    for direction in [Direction::Decode, Direction::Encode] {
        let found = caps.find(Media::Audio, direction, &Codec::Aac);
        assert!(!found.is_empty());
        assert!(found
            .iter()
            .all(|e| e.implementation == Implementation::NotHardware));
    }
    let refused = backend()
        .open_audio_encoder(AudioEncoderConfig {
            codec: Codec::Aac,
            sample_rate: 48000,
            channels: 1,
            bitrate_bps: 96_000,
            allow_not_hardware: false,
        })
        .err()
        .expect("must refuse");
    assert_eq!(refused.kind, ErrorKind::NoHardware);
}

#[test]
fn wic_images_are_reported_as_not_hardware() {
    let caps = backend().capabilities();
    for codec in [Codec::Jpeg, Codec::Png] {
        for direction in [Direction::Decode, Direction::Encode] {
            let found = caps.find(Media::Image, direction, &codec);
            assert!(!found.is_empty(), "{codec} {direction:?}");
            assert!(found
                .iter()
                .all(|e| e.implementation == Implementation::NotHardware));
        }
    }
}

fn gradient(w: u32, h: u32) -> ImageData {
    let mut data = Vec::new();
    for y in 0..h {
        for x in 0..w {
            data.extend_from_slice(&[(x * 255 / w) as u8, (y * 255 / h) as u8, 90, 255]);
        }
    }
    ImageData {
        width: w,
        height: h,
        color: Default::default(),
        data: FrameData::Cpu {
            format: PixelFormat::Rgba8,
            planes: vec![Plane {
                data,
                stride: w as usize * 4,
            }],
        },
    }
}

fn round_trip(codec: Codec) -> (ImageData, ImageData) {
    let b = backend();
    let image = gradient(64, 48);
    let mut enc = b
        .open_image_encoder(ImageEncoderConfig {
            codec: codec.clone(),
            width: 64,
            height: 48,
            quality: 95,
            allow_not_hardware: true,
        })
        .unwrap();
    enc.submit(image.clone()).unwrap();
    let chunks: Vec<Chunk> = collect(enc.as_mut());
    assert_eq!(chunks.len(), 1);
    let mut dec = b
        .open_image_decoder(ImageDecoderConfig {
            codec,
            allow_not_hardware: true,
            ..Default::default()
        })
        .unwrap();
    dec.submit(chunks[0].clone()).unwrap();
    let mut out: Vec<ImageData> = collect(dec.as_mut());
    assert_eq!(out.len(), 1);
    (image, out.remove(0))
}

fn pixels(image: &ImageData) -> &[u8] {
    match &image.data {
        FrameData::Cpu { planes, .. } => &planes[0].data,
        _ => panic!("native"),
    }
}

#[test]
fn every_offered_still_format_decodes_to_its_colour() {
    let files: [(Codec, &[u8]); 3] = [
        (
            Codec::Webp,
            include_bytes!("../src/windows/stills/flat.webp"),
        ),
        (
            Codec::Avif,
            include_bytes!("../src/windows/stills/flat.avif"),
        ),
        (
            Codec::Heic,
            include_bytes!("../src/windows/stills/flat.heic"),
        ),
    ];
    let caps = backend().capabilities();
    for (codec, data) in files {
        let offered = !caps
            .find(Media::Image, Direction::Decode, &codec)
            .is_empty();
        let opened = backend().open_image_decoder(ImageDecoderConfig {
            codec: codec.clone(),
            allow_not_hardware: true,
            ..Default::default()
        });
        if !offered {
            let e = opened.err().expect("a format the probe does not offer");
            assert_eq!(e.kind, ErrorKind::Unsupported, "{codec}: {e}");
            continue;
        }
        let mut decoder = opened.unwrap_or_else(|e| panic!("{codec}: {e}"));
        decoder.submit(Chunk::new(data.to_vec(), 0, true)).unwrap();
        let out: Vec<ImageData> = collect(decoder.as_mut());
        assert_eq!(out.len(), 1, "{codec}");
        assert_eq!((out[0].width, out[0].height), (64, 48), "{codec}");
        let pixel = &pixels(&out[0])[..4];
        for (got, want) in pixel.iter().zip([0x32u8, 0x64, 0xc8, 0xff]) {
            assert!(got.abs_diff(want) < 10, "{codec}: {pixel:?}");
        }
    }
}

#[test]
fn aac_round_trips_at_every_offered_rate_and_channel_count() {
    let b = backend();
    let caps = b.capabilities();
    let encode = caps.find(Media::Audio, Direction::Encode, &Codec::Aac);
    let decode = caps.find(Media::Audio, Direction::Decode, &Codec::Aac);
    for entry in &encode {
        for &rate in &entry.sample_rates {
            assert!(decode.iter().any(|d| d.sample_rates.contains(&rate)));
            for channels in 1..=entry.max_channels {
                let label = format!("{rate} Hz {channels} channels");
                let config = AudioEncoderConfig {
                    codec: Codec::Aac,
                    sample_rate: rate,
                    channels,
                    bitrate_bps: 96_000 * u32::from(channels),
                    allow_not_hardware: true,
                };
                let mut encoder = match b.open_audio_encoder(config) {
                    Ok(encoder) => encoder,
                    Err(e) => {
                        assert_eq!(e.kind, ErrorKind::Unsupported, "{label}: {e}");
                        println!("{label}: refused, {e}");
                        continue;
                    }
                };
                let mono = sine(rate as usize, rate);
                let Samples::I16(tone) = &mono.samples else {
                    unreachable!()
                };
                let inputs = tone
                    .chunks(4096)
                    .map(|piece| AudioData {
                        channels,
                        samples: Samples::I16(
                            piece
                                .iter()
                                .flat_map(|s| std::iter::repeat_n(*s, usize::from(channels)))
                                .collect(),
                        ),
                        ..mono.clone()
                    })
                    .collect();
                let chunks: Vec<Chunk> = drive_all(encoder.as_mut(), inputs);
                if decode.iter().all(|d| d.max_channels < channels) {
                    println!("{label}: encoded, more channels than the decoder offers");
                    continue;
                }
                let mut decoder = b
                    .open_audio_decoder(AudioDecoderConfig {
                        codec: Codec::Aac,
                        sample_rate: rate,
                        channels,
                        side_data: chunks[0].side_data.clone(),
                        sample_format: None,
                        allow_not_hardware: true,
                        object_audio: false,
                    })
                    .unwrap_or_else(|e| panic!("{label}: {e}"));
                let pcm: Vec<AudioData> = drive_all(decoder.as_mut(), chunks);
                let mut decoded = Vec::new();
                for part in &pcm {
                    assert_eq!(
                        (part.sample_rate, part.channels),
                        (rate, channels),
                        "{label}"
                    );
                    let Samples::I16(v) = &part.samples else {
                        panic!("{label}: format")
                    };
                    decoded.extend_from_slice(v);
                }
                let energy = |v: &[i16]| {
                    v.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / v.len() as f64
                };
                let quarter = decoded.len() / 4;
                let ratio = energy(&decoded[quarter..3 * quarter]) / energy(tone);
                assert!((0.5..2.0).contains(&ratio), "{label}: energy ratio {ratio}");
                println!("{label}: ok, energy ratio {ratio:.2}");
            }
        }
    }
}

#[test]
fn png_round_trip_is_exact() {
    let (a, b) = round_trip(Codec::Png);
    assert_eq!((b.width, b.height), (64, 48));
    assert_eq!(pixels(&a), pixels(&b));
}

#[test]
fn jpeg_round_trip_is_close() {
    let (a, b) = round_trip(Codec::Jpeg);
    assert_eq!((b.width, b.height), (64, 48));
    let worst = pixels(&a)
        .iter()
        .zip(pixels(&b))
        .map(|(x, y)| x.abs_diff(*y))
        .max()
        .unwrap();
    assert!(worst < 24, "worst {worst}");
}

#[test]
fn image_decoder_refuses_bad_data_with_an_error_event() {
    let mut dec = backend()
        .open_image_decoder(ImageDecoderConfig {
            codec: Codec::Png,
            allow_not_hardware: true,
            ..Default::default()
        })
        .unwrap();
    dec.submit(Chunk::new(vec![1, 2, 3, 4], 0, true)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut errored = false;
    while Instant::now() < deadline {
        if let Some(Event::Error(Error { .. })) = dec.poll() {
            errored = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(errored);
}
