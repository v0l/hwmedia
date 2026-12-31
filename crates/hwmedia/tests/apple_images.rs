#![cfg(all(feature = "conformance", any(target_os = "macos", target_os = "ios")))]

use hwmedia::conformance::{run_images, ImageSubject};
use hwmedia::{Codec, Direction, Implementation, Media};

fn subject(codec: Codec, verify_pixels: bool) -> ImageSubject {
    ImageSubject {
        name: format!("apple {codec}"),
        factory: Box::new(|| hwmedia::apple::backend()),
        codec,
        allow_not_hardware: true,
        verify_pixels,
        unsupported_codec: Codec::Webp,
    }
}

fn run_codec(codec: Codec) {
    let backend = hwmedia::apple::backend();
    let caps = backend.capabilities();
    let can_encode = !caps
        .find(Media::Image, Direction::Encode, &codec)
        .is_empty();
    let can_decode = !caps
        .find(Media::Image, Direction::Decode, &codec)
        .is_empty();
    println!("{codec}: decode {can_decode} encode {can_encode}");
    for direction in [Direction::Decode, Direction::Encode] {
        for entry in caps.find(Media::Image, direction, &codec) {
            println!("  {direction:?} {:?}", entry.implementation);
        }
    }
    if !(can_encode && can_decode) {
        println!("{codec} is not offered both ways on this OS, round trip skipped");
        return;
    }
    let report = run_images(&subject(codec, true));
    for line in report.lines() {
        println!("{line}");
    }
    assert!(report.passed());
}

#[test]
fn apple_jpeg_conformance() {
    run_codec(Codec::Jpeg);
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod hardware_jpeg {
    use super::*;

    fn virtual_machine() -> bool {
        let out = std::process::Command::new("sysctl")
            .args(["-n", "kern.hv_vmm_present"])
            .output()
            .unwrap();
        let virtualized = out.stdout.starts_with(b"1");
        if virtualized {
            println!("skipped: a virtual machine has no JPEG engine");
        }
        virtualized
    }

    fn encode(image: hwmedia::ImageData, allow: bool) -> Result<hwmedia::Chunk, hwmedia::Error> {
        let mut encoder =
            hwmedia::apple::backend().open_image_encoder(hwmedia::ImageEncoderConfig {
                codec: Codec::Jpeg,
                width: image.width,
                height: image.height,
                quality: 95,
                allow_not_hardware: allow,
            })?;
        assert!(encoder.submit(image).is_ok());
        result(encoder.as_mut())
    }

    fn decode(
        chunk: hwmedia::Chunk,
        format: hwmedia::PixelFormat,
        allow: bool,
    ) -> Result<hwmedia::ImageData, hwmedia::Error> {
        let mut decoder =
            hwmedia::apple::backend().open_image_decoder(hwmedia::ImageDecoderConfig {
                codec: Codec::Jpeg,
                output: hwmedia::OutputPreference::Cpu(format),
                allow_not_hardware: allow,
            })?;
        assert!(decoder.submit(chunk).is_ok());
        result(decoder.as_mut())
    }

    fn fixture(bytes: &[u8]) -> hwmedia::Chunk {
        hwmedia::Chunk::new(bytes.to_vec(), 0, true)
    }

    #[test]
    fn jpeg_is_reported_as_hardware_both_ways() {
        if virtual_machine() {
            return;
        }
        let caps = hwmedia::apple::backend().capabilities();
        for direction in [Direction::Decode, Direction::Encode] {
            let entries = caps.find(Media::Image, direction, &Codec::Jpeg);
            assert_eq!(entries.len(), 1);
            assert_eq!(
                entries[0].implementation,
                Implementation::Hardware,
                "{direction:?}"
            );
        }
    }

    #[test]
    fn jpeg_round_trips_in_hardware_with_the_right_colours() {
        if virtual_machine() {
            return;
        }
        for primaries in [hwmedia::Primaries::Bt709, hwmedia::Primaries::DisplayP3] {
            let mut source = rgba_image(256, 128, primaries, 255);
            if let hwmedia::FrameData::Cpu { planes, .. } = &mut source.data {
                for (i, px) in planes[0].data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    *px = if i % 256 < 128 {
                        [220, 30, 40, 255]
                    } else {
                        [20, 200, 90, 255]
                    };
                }
            }
            let want = pixels(&source);
            let chunk = encode(source, false).unwrap();
            let decoded = decode(chunk, hwmedia::PixelFormat::Rgba8, false).unwrap();
            assert_eq!(decoded.color.primaries, primaries);
            let got = pixels(&decoded);
            let worst = worst_difference(&want, &got);
            for x in [0, 64, 126, 127, 128, 129, 192, 255] {
                let at = (64 * 256 + x) * 4;
                println!("{x}: {:?} {:?}", &want[at..at + 4], &got[at..at + 4]);
            }
            assert!(worst <= 4, "{primaries:?} differs by {worst}");
        }
    }

    #[test]
    fn jpeg_nv12_keeps_its_colours_in_another_codec() {
        if virtual_machine() {
            return;
        }
        let mut source = rgba_image(256, 128, hwmedia::Primaries::Bt709, 255);
        if let hwmedia::FrameData::Cpu { planes, .. } = &mut source.data {
            for px in planes[0].data.as_chunks_mut::<4>().0 {
                *px = [220, 30, 40, 255];
            }
        }
        let want = pixels(&source);
        let chunk = encode(source, false).unwrap();
        let nv12 = decode(chunk, hwmedia::PixelFormat::Nv12, false).unwrap();
        assert_eq!(nv12.color.matrix, hwmedia::Matrix::Bt601);
        let worst = worst_difference(&want, &pixels(&png_round_trip(nv12)));
        assert!(worst <= 4, "differs by {worst}");
    }

    #[test]
    fn what_the_jpeg_hardware_cannot_do_is_refused_or_allowed() {
        if virtual_machine() {
            return;
        }
        let cases: [(&str, &[u8]); 2] = [
            ("progressive", include_bytes!("fixtures/progressive.jpg")),
            ("4:4:4", include_bytes!("fixtures/yuv444.jpg")),
        ];
        for (name, bytes) in cases {
            let format = hwmedia::PixelFormat::Rgba8;
            let error = decode(fixture(bytes), format, false).unwrap_err();
            assert_eq!(
                error.kind,
                hwmedia::ErrorKind::NoHardware,
                "{name}: {error}"
            );
            assert_eq!(decode(fixture(bytes), format, true).unwrap().width, 64);
        }
        let nv12 = hwmedia::PixelFormat::Nv12;
        decode(fixture(include_bytes!("fixtures/yuv444.jpg")), nv12, false).unwrap();
        let small = rgba_image(2, 2, hwmedia::Primaries::Bt709, 255);
        let error = encode(small.clone(), false).unwrap_err();
        assert_eq!(error.kind, hwmedia::ErrorKind::NoHardware, "{error}");
        encode(small, true).unwrap();
    }
}

#[test]
fn apple_png_conformance() {
    run_codec(Codec::Png);
}

#[test]
fn apple_heic_conformance() {
    run_codec(Codec::Heic);
}

#[test]
fn apple_avif_conformance() {
    run_codec(Codec::Avif);
}

#[test]
fn apple_refuses_non_hardware_without_the_flag() {
    let backend = hwmedia::apple::backend();
    let caps = backend.capabilities();
    for entry in &caps.entries {
        if entry.media == Media::Image && entry.implementation == Implementation::NotHardware {
            let config = hwmedia::ImageDecoderConfig {
                codec: entry.codec.clone(),
                ..Default::default()
            };
            if entry.direction == Direction::Decode {
                let err = backend
                    .open_image_decoder(config)
                    .err()
                    .expect("must refuse");
                assert_eq!(err.kind, hwmedia::ErrorKind::NoHardware, "{}", entry.codec);
            }
        }
    }
}

fn rgba_image(
    width: u32,
    height: u32,
    primaries: hwmedia::Primaries,
    alpha: u8,
) -> hwmedia::ImageData {
    let mut image = hwmedia::conformance::gradient_rgba(width, height);
    image.color.primaries = primaries;
    if let hwmedia::FrameData::Cpu { planes, .. } = &mut image.data {
        for px in planes[0].data.as_chunks_mut::<4>().0 {
            px[3] = alpha;
        }
    }
    image
}

fn pump<I, O>(inst: &mut dyn hwmedia::Instance<Input = I, Output = O>) -> O {
    result(inst).unwrap_or_else(|e| panic!("error event: {e}"))
}

fn result<I, O>(
    inst: &mut dyn hwmedia::Instance<Input = I, Output = O>,
) -> Result<O, hwmedia::Error> {
    for _ in 0..5000 {
        match inst.poll() {
            Some(hwmedia::Event::Output(o)) => return Ok(o),
            Some(hwmedia::Event::Error(e)) => return Err(e),
            _ => std::thread::sleep(std::time::Duration::from_millis(1)),
        }
    }
    panic!("no output");
}

fn png_round_trip(image: hwmedia::ImageData) -> hwmedia::ImageData {
    let backend = hwmedia::apple::backend();
    let mut encoder = backend
        .open_image_encoder(hwmedia::ImageEncoderConfig {
            codec: Codec::Png,
            width: image.width,
            height: image.height,
            quality: 0,
            allow_not_hardware: true,
        })
        .unwrap();
    assert!(encoder.submit(image).is_ok());
    let chunk = pump(encoder.as_mut());
    let mut decoder = backend
        .open_image_decoder(hwmedia::ImageDecoderConfig {
            codec: Codec::Png,
            output: hwmedia::OutputPreference::Cpu(hwmedia::PixelFormat::Rgba8),
            allow_not_hardware: true,
        })
        .unwrap();
    assert!(decoder.submit(chunk).is_ok());
    pump(decoder.as_mut())
}

#[test]
fn every_picture_size_round_trips_in_every_codec_that_encodes() {
    let backend = hwmedia::apple::backend();
    let sizes = [
        (1, 1),
        (3, 5),
        (321, 243),
        (4032, 3024),
        (8192, 8192),
        (16_384, 64),
    ];
    let mut failures = Vec::new();
    for codec in [Codec::Jpeg, Codec::Png, Codec::Heic, Codec::Avif] {
        if backend
            .capabilities()
            .find(Media::Image, Direction::Encode, &codec)
            .is_empty()
        {
            println!("{codec}: no encoder");
            continue;
        }
        for (width, height) in sizes {
            let case = format!("{codec} {width}x{height}");
            let mut encoder = backend
                .open_image_encoder(hwmedia::ImageEncoderConfig {
                    codec: codec.clone(),
                    width,
                    height,
                    quality: 90,
                    allow_not_hardware: true,
                })
                .unwrap();
            if let Err(e) = encoder.submit(hwmedia::conformance::gradient_rgba(width, height)) {
                failures.push(format!("{case}: submit {}", refusal(e)));
                continue;
            }
            let chunk = match settle(encoder.as_mut()) {
                Ok(c) => c,
                Err(e) => {
                    println!("{case}: encode {:?} {e}", e.kind);
                    if e.kind != hwmedia::ErrorKind::Unsupported {
                        failures.push(format!("{case}: encode {e}"));
                    }
                    continue;
                }
            };
            let mut decoder = backend
                .open_image_decoder(hwmedia::ImageDecoderConfig {
                    codec: codec.clone(),
                    output: hwmedia::OutputPreference::Cpu(hwmedia::PixelFormat::Rgba8),
                    allow_not_hardware: true,
                })
                .unwrap();
            if let Err(e) = decoder.submit(chunk) {
                failures.push(format!("{case}: submit {}", refusal(e)));
                continue;
            }
            match settle(decoder.as_mut()) {
                Ok(out) if (out.width, out.height) == (width, height) => println!("{case}: ok"),
                Ok(out) => failures.push(format!("{case}: got {}x{}", out.width, out.height)),
                Err(e) => failures.push(format!("{case}: decode {e}")),
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn refusal<I>(error: hwmedia::SubmitError<I>) -> String {
    match error {
        hwmedia::SubmitError::Full(_) => "full".into(),
        hwmedia::SubmitError::Failed(e, _) => e.to_string(),
    }
}

fn settle<I, O>(
    inst: &mut dyn hwmedia::Instance<Input = I, Output = O>,
) -> Result<O, hwmedia::Error> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while std::time::Instant::now() < deadline {
        match inst.poll() {
            Some(hwmedia::Event::Output(o)) => return Ok(o),
            Some(hwmedia::Event::Error(e)) => return Err(e),
            _ => std::thread::sleep(std::time::Duration::from_millis(1)),
        }
    }
    panic!("no output");
}

fn pixels(image: &hwmedia::ImageData) -> Vec<u8> {
    match &image.data {
        hwmedia::FrameData::Cpu { planes, .. } => planes[0].data.clone(),
        _ => panic!("native frame"),
    }
}

fn worst_difference(a: &[u8], b: &[u8]) -> i32 {
    a.iter()
        .zip(b)
        .map(|(a, b)| (i32::from(*a) - i32::from(*b)).abs())
        .max()
        .unwrap()
}

#[test]
fn apple_png_keeps_alpha() {
    let source = rgba_image(32, 32, hwmedia::Primaries::Bt709, 100);
    let want = pixels(&source);
    let worst = worst_difference(&want, &pixels(&png_round_trip(source)));
    assert!(worst <= 2, "alpha png differs by {worst}");
}

#[test]
fn apple_png_keeps_display_p3() {
    let source = rgba_image(32, 32, hwmedia::Primaries::DisplayP3, 255);
    let want = pixels(&source);
    let decoded = png_round_trip(source);
    assert_eq!(decoded.color.primaries, hwmedia::Primaries::DisplayP3);
    let worst = worst_difference(&want, &pixels(&decoded));
    assert!(worst <= 2, "p3 png differs by {worst}");
}
