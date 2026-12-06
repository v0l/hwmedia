#![cfg(all(feature = "conformance", any(target_os = "macos", target_os = "ios")))]

use hwmedia::conformance::{run_images, ImageSubject};
use hwmedia::{Codec, Direction, Implementation, Media};

fn subject(codec: Codec, verify_pixels: bool) -> ImageSubject {
    ImageSubject {
        name: format!("apple {codec}"),
        factory: Box::new(|| hwmedia_apple::backend()),
        codec,
        allow_not_hardware: true,
        verify_pixels,
        unsupported_codec: Codec::Webp,
    }
}

fn run_codec(codec: Codec) {
    let backend = hwmedia_apple::backend();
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
    let backend = hwmedia_apple::backend();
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
