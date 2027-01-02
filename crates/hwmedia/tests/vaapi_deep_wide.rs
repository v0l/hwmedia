#![cfg(target_os = "linux")]

#[path = "support/streams.rs"]
mod streams;

use hwmedia::VaapiBackend;
use hwmedia::{
    Backend, ChromaFormat, Chunk, Codec, Direction, ErrorKind, Event, FrameData, Media,
    OutputPreference, PixelFormat, SubmitError, VideoDecoderConfig, VideoFrame,
};

const W: u32 = 320;
const H: u32 = 240;

struct Case {
    name: &'static str,
    codec: Codec,
    stream: &'static [u8],
    reference: &'static [u8],
    output: PixelFormat,
    profile: u32,
    bit_depth: u8,
    chroma: ChromaFormat,
    layout: Layout,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Layout {
    Semiplanar,
    Planar444,
}

macro_rules! case {
    ($name:expr, $codec:expr, $stream:expr, $reference:expr, $output:expr, $profile:expr, $depth:expr, $chroma:expr, $layout:expr) => {
        Case {
            name: $name,
            codec: $codec,
            stream: $stream,
            reference: $reference,
            output: $output,
            profile: $profile,
            bit_depth: $depth,
            chroma: $chroma,
            layout: $layout,
        }
    };
}

fn cases() -> Vec<Case> {
    vec![
        case!(
            "hevc_main12",
            Codec::Hevc,
            include_bytes!("fixtures/hevc_main12.h265"),
            include_bytes!("fixtures/hevc_main12.ref"),
            PixelFormat::P012,
            4,
            12,
            ChromaFormat::Yuv420,
            Layout::Semiplanar
        ),
        case!(
            "hevc_422_10",
            Codec::Hevc,
            include_bytes!("fixtures/hevc_422_10.h265"),
            include_bytes!("fixtures/hevc_422_10.ref"),
            PixelFormat::P210,
            4,
            10,
            ChromaFormat::Yuv422,
            Layout::Semiplanar
        ),
        case!(
            "hevc_422_12",
            Codec::Hevc,
            include_bytes!("fixtures/hevc_422_12.h265"),
            include_bytes!("fixtures/hevc_422_12.ref"),
            PixelFormat::P216,
            4,
            12,
            ChromaFormat::Yuv422,
            Layout::Semiplanar
        ),
        case!(
            "hevc_444_8",
            Codec::Hevc,
            include_bytes!("fixtures/hevc_444_8.h265"),
            include_bytes!("fixtures/hevc_444_8.ref"),
            PixelFormat::I444,
            4,
            8,
            ChromaFormat::Yuv444,
            Layout::Planar444
        ),
        case!(
            "hevc_444_10",
            Codec::Hevc,
            include_bytes!("fixtures/hevc_444_10.h265"),
            include_bytes!("fixtures/hevc_444_10.ref"),
            PixelFormat::I444P16,
            4,
            10,
            ChromaFormat::Yuv444,
            Layout::Planar444
        ),
        case!(
            "hevc_444_12",
            Codec::Hevc,
            include_bytes!("fixtures/hevc_444_12.h265"),
            include_bytes!("fixtures/hevc_444_12.ref"),
            PixelFormat::I444P12,
            4,
            12,
            ChromaFormat::Yuv444,
            Layout::Planar444
        ),
        case!(
            "vp9_1",
            Codec::Vp9,
            include_bytes!("fixtures/vp9_1.ivf"),
            include_bytes!("fixtures/vp9_1.ref"),
            PixelFormat::Nv16,
            1,
            8,
            ChromaFormat::Yuv422,
            Layout::Semiplanar
        ),
        case!(
            "vp9_2_10",
            Codec::Vp9,
            include_bytes!("fixtures/vp9_2_10.ivf"),
            include_bytes!("fixtures/vp9_2_10.ref"),
            PixelFormat::P010,
            2,
            10,
            ChromaFormat::Yuv420,
            Layout::Semiplanar
        ),
        case!(
            "vp9_2_12",
            Codec::Vp9,
            include_bytes!("fixtures/vp9_2_12.ivf"),
            include_bytes!("fixtures/vp9_2_12.ref"),
            PixelFormat::P012,
            2,
            12,
            ChromaFormat::Yuv420,
            Layout::Semiplanar
        ),
        case!(
            "vp9_3",
            Codec::Vp9,
            include_bytes!("fixtures/vp9_3.ivf"),
            include_bytes!("fixtures/vp9_3.ref"),
            PixelFormat::I444P16,
            3,
            10,
            ChromaFormat::Yuv444,
            Layout::Planar444
        ),
        case!(
            "av1_high_8",
            Codec::Av1,
            include_bytes!("fixtures/av1_high_8.ivf"),
            include_bytes!("fixtures/av1_high_8.ref"),
            PixelFormat::I444,
            1,
            8,
            ChromaFormat::Yuv444,
            Layout::Planar444
        ),
        case!(
            "av1_high_10",
            Codec::Av1,
            include_bytes!("fixtures/av1_high_10.ivf"),
            include_bytes!("fixtures/av1_high_10.ref"),
            PixelFormat::I444P16,
            1,
            10,
            ChromaFormat::Yuv444,
            Layout::Planar444
        ),
    ]
}

fn backend() -> Option<VaapiBackend> {
    if std::env::var_os("HWMEDIA_VAAPI_TESTS").is_none() {
        eprintln!("skipped: set HWMEDIA_VAAPI_TESTS=1 on a machine with a VA-API device");
        return None;
    }
    Some(VaapiBackend::probe())
}

fn chunks(case: &Case) -> Vec<Chunk> {
    match case.codec {
        Codec::Hevc => streams::hevc_units(case.stream, 100_000),
        Codec::Vp9 | Codec::Av1 => streams::ivf_units(case.stream),
        _ => unreachable!(),
    }
}

fn decode(b: &VaapiBackend, case: &Case) -> Result<Vec<VideoFrame>, hwmedia::Error> {
    let config = VideoDecoderConfig {
        codec: case.codec.clone(),
        width: W,
        height: H,
        profile: Some(case.profile),
        bit_depth: case.bit_depth,
        chroma: case.chroma,
        output: OutputPreference::Cpu(case.output),
        ..Default::default()
    };
    let mut dec = b.open_video_decoder(config)?;
    let mut frames = Vec::new();
    let mut drain = |dec: &mut Box<hwmedia::VideoDecoder>| -> Result<(), hwmedia::Error> {
        while let Some(e) = dec.poll() {
            match e {
                Event::Output(f) => frames.push(f),
                Event::Error(e) => return Err(e),
                _ => {}
            }
        }
        Ok(())
    };
    for mut chunk in chunks(case) {
        loop {
            match dec.submit(chunk) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => {
                    chunk = back;
                    drain(&mut dec)?;
                }
                Err(SubmitError::Failed(e, _)) => return Err(e),
            }
        }
        drain(&mut dec)?;
    }
    let id = dec.flush()?;
    loop {
        match dec.poll() {
            Some(Event::Output(f)) => frames.push(f),
            Some(Event::Flushed(got)) if got == id => break,
            Some(Event::Error(e)) => return Err(e),
            Some(_) => {}
            None => std::thread::sleep(std::time::Duration::from_millis(1)),
        }
    }
    Ok(frames)
}

fn bytes_per_sample(format: PixelFormat) -> usize {
    match format {
        PixelFormat::P010
        | PixelFormat::P210
        | PixelFormat::P012
        | PixelFormat::P216
        | PixelFormat::I444P16
        | PixelFormat::I444P12 => 2,
        _ => 1,
    }
}

fn chroma_size(case: &Case) -> (usize, usize) {
    match case.chroma {
        ChromaFormat::Yuv420 => ((W / 2) as usize, (H / 2) as usize),
        ChromaFormat::Yuv422 => ((W / 2) as usize, H as usize),
        ChromaFormat::Yuv444 => (W as usize, H as usize),
        ChromaFormat::Mono => (0, 0),
    }
}

fn frame_size(case: &Case) -> usize {
    let bps = bytes_per_sample(case.output);
    match case.layout {
        Layout::Semiplanar => {
            let (cw, ch) = chroma_size(case);
            (W as usize * H as usize + cw * ch * 2) * bps
        }
        Layout::Planar444 => (W as usize * H as usize * 3) * bps,
    }
}

fn plane_mismatch(got: &[u8], want: &[u8], stride: usize, rows: usize, cols: usize) -> usize {
    let mut bad = 0usize;
    for row in 0..rows {
        for col in 0..cols {
            if got[row * stride + col] != want[row * cols + col] {
                bad += 1;
            }
        }
    }
    bad
}

fn check_frame(case: &Case, frame: &VideoFrame, want: &[u8]) {
    let FrameData::Cpu { format, planes } = &frame.data else {
        panic!("{}: cpu frame expected", case.name);
    };
    assert_eq!(*format, case.output, "{}: wrong pixel format", case.name);
    let bps = bytes_per_sample(case.output);
    match case.layout {
        Layout::Semiplanar => {
            assert_eq!(planes.len(), 2, "{}: planes", case.name);
            assert_eq!(
                planes[0].stride,
                W as usize * bps,
                "{}: luma stride",
                case.name
            );
            assert_eq!(
                planes[1].stride,
                chroma_size(case).0 * 2 * bps,
                "{}: chroma stride",
                case.name
            );
            assert_eq!(
                planes[0].data.len(),
                W as usize * H as usize * bps,
                "{}: luma size",
                case.name
            );
            let (cw, ch) = chroma_size(case);
            assert_eq!(
                planes[1].data.len(),
                cw * ch * 2 * bps,
                "{}: chroma size",
                case.name
            );
            let luma_bad = plane_mismatch(
                &planes[0].data,
                want,
                planes[0].stride,
                H as usize,
                W as usize * bps,
            );
            let chroma_want = &want[W as usize * H as usize * bps..];
            let mut chroma_bad = 0usize;
            for row in 0..ch {
                for col in 0..cw {
                    for which in 0..2 {
                        let got_off = row * planes[1].stride + (col * 2 + which) * bps;
                        let want_off = (which * cw * ch + row * cw + col) * bps;
                        if planes[1].data[got_off..got_off + bps]
                            != chroma_want[want_off..want_off + bps]
                        {
                            chroma_bad += 1;
                        }
                    }
                }
            }
            assert_eq!(
                luma_bad + chroma_bad,
                0,
                "{}: luma {luma_bad} chroma {chroma_bad} samples differ",
                case.name
            );
        }
        Layout::Planar444 => {
            assert_eq!(planes.len(), 3, "{}: planes", case.name);
            let each = W as usize * H as usize * bps;
            for (i, plane) in planes.iter().enumerate() {
                assert_eq!(
                    plane.stride,
                    W as usize * bps,
                    "{}: plane {i} stride",
                    case.name
                );
                assert_eq!(plane.data.len(), each, "{}: plane {i} size", case.name);
                let want_plane = &want[i * each..(i + 1) * each];
                let bad = plane_mismatch(
                    &plane.data,
                    want_plane,
                    plane.stride,
                    H as usize,
                    W as usize * bps,
                );
                assert_eq!(bad, 0, "{}: plane {i}: {bad} samples differ", case.name);
            }
        }
    }
}

#[test]
fn deep_and_wide_formats_match_the_ffmpeg_decode() {
    let Some(b) = backend() else { return };
    for case in cases() {
        let caps = b.capabilities();
        let entries = caps.find(Media::Video, Direction::Decode, &case.codec);
        let advertised = entries.iter().any(|e| {
            e.bit_depths.contains(&case.bit_depth) && e.chroma_formats.contains(&case.chroma)
        });
        let frames = match decode(&b, &case) {
            Ok(frames) => frames,
            Err(e) => {
                assert_eq!(
                    e.kind,
                    ErrorKind::Unsupported,
                    "{}: open failed with {e}",
                    case.name
                );
                eprintln!("{}: unsupported by the driver: {}", case.name, e.message);
                continue;
            }
        };
        assert_eq!(frames.len(), 10, "{}: frame count", case.name);
        let size = frame_size(&case);
        assert_eq!(
            case.reference.len(),
            size * 10,
            "{}: reference size",
            case.name
        );
        for (n, frame) in frames.iter().enumerate() {
            check_frame(&case, frame, &case.reference[n * size..(n + 1) * size]);
        }
        assert!(
            advertised,
            "{}: decoded but capability table does not advertise {} bit {:?}",
            case.name, case.bit_depth, case.chroma
        );
    }
}
