#![cfg(all(target_os = "linux", feature = "vaapi"))]

use std::sync::Arc;

use hwmedia::conformance::gradient_rgba;
use hwmedia::{
    Backend, Chunk, Codec, Direction, ErrorKind, Event, FrameData, ImageData, ImageDecoderConfig,
    ImageEncoderConfig, LinuxBackend, Media, OutputPreference, PixelFormat, VaapiBackend,
};

const QUADRANTS: [[u8; 3]; 4] = [[200, 30, 40], [20, 180, 60], [30, 40, 220], [128, 128, 128]];

fn backend() -> Option<Arc<dyn Backend>> {
    if std::env::var_os("HWMEDIA_VAAPI_TESTS").is_none() {
        println!("skipped: set HWMEDIA_VAAPI_TESTS=1 on a machine with a VA-API device");
        return None;
    }
    let backend = Arc::new(LinuxBackend::from_parts(vec![Arc::new(
        VaapiBackend::probe(),
    )]));
    if backend
        .capabilities()
        .find(Media::Image, Direction::Decode, &Codec::Jpeg)
        .is_empty()
    {
        println!("skipped, the VA-API driver has no JPEG");
        return None;
    }
    Some(backend)
}

fn fixture(name: &str) -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/jpeg")
        .join(name);
    std::fs::read(path).unwrap()
}

fn run<I: std::fmt::Debug, O>(
    instance: &mut dyn hwmedia::Instance<Input = I, Output = O>,
    input: I,
) -> Result<O, hwmedia::Error> {
    assert!(instance.submit(input).is_ok());
    match instance.poll() {
        Some(Event::Output(output)) => Ok(output),
        Some(Event::Error(e)) => Err(e),
        _ => panic!("no event"),
    }
}

fn decode(
    backend: &Arc<dyn Backend>,
    data: Vec<u8>,
    format: PixelFormat,
) -> Result<ImageData, hwmedia::Error> {
    let mut decoder = backend.open_image_decoder(ImageDecoderConfig {
        codec: Codec::Jpeg,
        output: OutputPreference::Cpu(format),
        allow_not_hardware: false,
    })?;
    run(decoder.as_mut(), Chunk::new(data, 0, true))
}

fn encode(backend: &Arc<dyn Backend>, image: ImageData, quality: u8) -> Chunk {
    let mut encoder = backend
        .open_image_encoder(ImageEncoderConfig {
            codec: Codec::Jpeg,
            width: image.width,
            height: image.height,
            quality,
            allow_not_hardware: false,
        })
        .unwrap();
    run(encoder.as_mut(), image).unwrap()
}

fn pixels(image: &ImageData) -> (&[u8], usize) {
    let FrameData::Cpu { planes, .. } = &image.data else {
        panic!("not a CPU image")
    };
    (&planes[0].data, planes[0].stride)
}

fn check_quadrants(name: &str, image: &ImageData, gray: bool) {
    let (data, stride) = pixels(image);
    let (w, h) = (image.width as usize, image.height as usize);
    for (i, want) in QUADRANTS.iter().enumerate() {
        let x = (i % 2) * w / 2 + w / 4;
        let y = (i / 2) * h / 2 + h / 4;
        let got = &data[y * stride + x * 4..][..3];
        let luma =
            (0.299 * f32::from(want[0]) + 0.587 * f32::from(want[1]) + 0.114 * f32::from(want[2]))
                .round() as u8;
        let want = if gray { [luma; 3] } else { *want };
        for c in 0..3 {
            assert!(
                got[c].abs_diff(want[c]) <= 8,
                "{name} quadrant {i}: {got:?} is not {want:?}"
            );
        }
    }
}

#[test]
fn every_jpeg_sampling_decodes_to_its_colours() {
    let Some(backend) = backend() else { return };
    for (name, width, height) in [
        ("q420.jpg", 64, 48),
        ("q420_odd.jpg", 70, 38),
        ("q420_restart.jpg", 64, 48),
        ("q422.jpg", 64, 48),
        ("q440.jpg", 64, 48),
        ("q444.jpg", 64, 48),
        ("q411.jpg", 64, 48),
        ("gray.jpg", 64, 48),
    ] {
        let image = decode(&backend, fixture(name), PixelFormat::Rgba8)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!((image.width, image.height), (width, height), "{name}");
        check_quadrants(name, &image, name == "gray.jpg");
        let nv12 = decode(&backend, fixture(name), PixelFormat::Nv12)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let FrameData::Cpu { planes, .. } = &nv12.data else {
            panic!("{name}: not a CPU image")
        };
        assert_eq!(planes[0].data.len(), (width * height) as usize, "{name}");
        assert_eq!(
            planes[1].data.len(),
            (width.div_ceil(2) * 2 * height.div_ceil(2)) as usize,
            "{name}"
        );
        println!("ok {name} {width}x{height}");
    }
}

#[test]
fn a_progressive_jpeg_is_unsupported() {
    let Some(backend) = backend() else { return };
    let error = decode(&backend, fixture("progressive.jpg"), PixelFormat::Rgba8).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unsupported, "{error}");
}

#[test]
fn encoded_sizes_and_qualities_decode_again() {
    let Some(backend) = backend() else { return };
    for (width, height) in [(32, 32), (70, 38), (641, 359), (1920, 1080), (4096, 4096)] {
        let source = gradient_rgba(width, height);
        let mut sizes = Vec::new();
        for quality in [10, 50, 95] {
            let chunk = encode(&backend, source.clone(), quality);
            sizes.push(chunk.data.len());
            let image = decode(&backend, chunk.data, PixelFormat::Rgba8).unwrap();
            assert_eq!((image.width, image.height), (width, height));
            if quality == 95 {
                let (got, stride) = pixels(&image);
                let (want, _) = pixels(&source);
                let total: u64 = (0..(width * height * 4) as usize)
                    .map(|at| {
                        let row = at / (width as usize * 4);
                        let col = at % (width as usize * 4);
                        u64::from(got[row * stride + col].abs_diff(want[at]))
                    })
                    .sum();
                let mean = total as f64 / f64::from(width * height * 4);
                assert!(mean < 4.0, "{width}x{height}: mean error {mean}");
                println!("ok {width}x{height} mean error {mean:.2} bytes {sizes:?}");
            }
        }
        assert!(sizes[0] < sizes[2], "{width}x{height}: {sizes:?}");
    }
}

#[test]
fn nv12_input_encodes() {
    let Some(backend) = backend() else { return };
    let chunk = encode(&backend, gradient_rgba(64, 48), 95);
    let nv12 = decode(&backend, chunk.data, PixelFormat::Nv12).unwrap();
    let again = encode(&backend, nv12, 95);
    let image = decode(&backend, again.data, PixelFormat::Rgba8).unwrap();
    let (got, _) = pixels(&image);
    let source = gradient_rgba(64, 48);
    let (want, _) = pixels(&source);
    let worst = got.iter().zip(want).map(|(a, b)| a.abs_diff(*b)).max();
    assert!(worst.unwrap() <= 24, "{worst:?}");
}

#[test]
fn image_rows_come_from_the_driver() {
    let Some(backend) = backend() else { return };
    for direction in [Direction::Decode, Direction::Encode] {
        let caps = backend.capabilities();
        let rows = caps.find(Media::Image, direction, &Codec::Jpeg);
        assert!(!rows.is_empty(), "{direction:?}");
        for row in rows {
            assert!(row.max_width > 0 && row.max_height > 0);
            println!(
                "{direction:?} {}x{} {:?} {}",
                row.max_width, row.max_height, row.chroma_formats, row.provider
            );
        }
    }
}
