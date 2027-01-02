#![cfg(all(target_os = "linux", target_pointer_width = "64"))]

use std::process::Command;
use std::time::{Duration, Instant};

use hwmedia::NvidiaBackend;
use hwmedia::{
    Backend, ChromaFormat, Chunk, Codec, Direction, ErrorKind, Event, FrameData, Media,
    OutputPreference, PixelFormat, Plane, RateControl, SubmitError, VideoDecoderConfig,
    VideoEncoderConfig, VideoEncoderInput, VideoFrame,
};

#[path = "support/streams.rs"]
mod streams;

const W: u32 = 320;
const H: u32 = 240;
const DEADLINE: Duration = Duration::from_secs(60);

fn watchdog() {
    std::thread::spawn(|| {
        std::thread::sleep(DEADLINE + Duration::from_secs(15));
        eprintln!("watchdog: the test exceeded its deadline");
        std::process::exit(86);
    });
}

fn backend() -> Option<NvidiaBackend> {
    if std::env::var_os("HWMEDIA_GPU_TESTS").is_none() {
        println!("skipped: set HWMEDIA_GPU_TESTS=1 and run under gpu-run 1");
        return None;
    }
    watchdog();
    match NvidiaBackend::probe_ordinal(0) {
        Ok(b) => Some(b),
        Err(e) => {
            println!("skipped: {e}");
            None
        }
    }
}

struct Format {
    chroma: ChromaFormat,
    depth: u8,
    pixel: PixelFormat,
}

impl Format {
    fn new(chroma: ChromaFormat, depth: u8) -> Self {
        let pixel = match (chroma, depth > 8) {
            (ChromaFormat::Yuv444, false) => PixelFormat::I444,
            (ChromaFormat::Yuv444, true) => PixelFormat::I444P16,
            (ChromaFormat::Yuv422, false) => PixelFormat::Nv16,
            (ChromaFormat::Yuv422, true) => PixelFormat::P210,
            (_, false) => PixelFormat::Nv12,
            (_, true) => PixelFormat::P010,
        };
        Self {
            chroma,
            depth,
            pixel,
        }
    }

    fn bytes(&self) -> usize {
        if self.depth > 8 {
            2
        } else {
            1
        }
    }
}

struct Fixture {
    name: &'static str,
    codec: Codec,
    format: Format,
    chunks: Vec<Chunk>,
    crc: Vec<u32>,
}

fn fixtures() -> Vec<Fixture> {
    let h264 = |data: &'static [u8]| streams::annex_b_units(data, |h| h & 0x1f == 9, 1);
    let hevc = |data: &'static [u8]| streams::annex_b_units(data, |h| (h >> 1) & 0x3f == 35, 2);
    vec![
        Fixture {
            name: "H.264 High 4:4:4",
            codec: Codec::H264,
            format: Format::new(ChromaFormat::Yuv444, 8),
            chunks: h264(include_bytes!("fixtures/nvidia/h264_444.h264")),
            crc: streams::parse_framecrc(include_str!("fixtures/nvidia/h264_444.crc")),
        },
        Fixture {
            name: "HEVC Main10",
            codec: Codec::Hevc,
            format: Format::new(ChromaFormat::Yuv420, 10),
            chunks: hevc(include_bytes!("fixtures/nvidia/hevc_main10.h265")),
            crc: streams::parse_framecrc(include_str!("fixtures/nvidia/hevc_main10.crc")),
        },
        Fixture {
            name: "HEVC 4:4:4 8 bit",
            codec: Codec::Hevc,
            format: Format::new(ChromaFormat::Yuv444, 8),
            chunks: hevc(include_bytes!("fixtures/nvidia/hevc_444.h265")),
            crc: streams::parse_framecrc(include_str!("fixtures/nvidia/hevc_444.crc")),
        },
        Fixture {
            name: "HEVC 4:4:4 10 bit",
            codec: Codec::Hevc,
            format: Format::new(ChromaFormat::Yuv444, 10),
            chunks: hevc(include_bytes!("fixtures/nvidia/hevc_444_10.h265")),
            crc: streams::parse_framecrc(include_str!("fixtures/nvidia/hevc_444_10.crc")),
        },
        Fixture {
            name: "AV1 10 bit",
            codec: Codec::Av1,
            format: Format::new(ChromaFormat::Yuv420, 10),
            chunks: streams::ivf_units(include_bytes!("fixtures/nvidia/av1_10.ivf")),
            crc: streams::parse_framecrc(include_str!("fixtures/nvidia/av1_10.crc")),
        },
    ]
}

fn decoder_config(codec: &Codec, format: &Format) -> VideoDecoderConfig {
    VideoDecoderConfig {
        codec: codec.clone(),
        width: W,
        height: H,
        chroma: format.chroma,
        bit_depth: format.depth,
        output: OutputPreference::Cpu(format.pixel),
        ..Default::default()
    }
}

fn decode(
    backend: &NvidiaBackend,
    config: VideoDecoderConfig,
    chunks: &[Chunk],
) -> Vec<VideoFrame> {
    let mut decoder = backend.open_video_decoder(config).expect("open decoder");
    let deadline = Instant::now() + DEADLINE;
    let mut frames = Vec::new();
    for chunk in chunks {
        let mut input = chunk.clone();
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
    loop {
        assert!(Instant::now() < deadline, "flush timed out");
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
}

fn frame_bytes(frame: &VideoFrame) -> &[u8] {
    let FrameData::Cpu { planes, .. } = &frame.data else {
        panic!("cpu frame expected");
    };
    assert_eq!(planes.len(), 1);
    &planes[0].data
}

fn msb_aligned_to_lsb(bytes: &[u8]) -> Vec<u8> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .flat_map(|pair| (u16::from_le_bytes(*pair) >> 6).to_le_bytes())
        .collect()
}

fn software_comparable(frame: &VideoFrame, format: &Format) -> Vec<u8> {
    let bytes = frame_bytes(frame);
    if format.pixel == PixelFormat::I444P16 {
        msb_aligned_to_lsb(bytes)
    } else {
        bytes.to_vec()
    }
}

#[test]
fn decode_matches_software_or_is_refused_by_the_capability_query() {
    let Some(backend) = backend() else {
        return;
    };
    let caps = backend.capabilities();
    let mut decoded = 0;
    for fixture in fixtures() {
        let config = decoder_config(&fixture.codec, &fixture.format);
        match caps.check(Media::Video, Direction::Decode, &config) {
            Ok(()) => {
                let frames = decode(&backend, config, &fixture.chunks);
                assert_eq!(frames.len(), fixture.crc.len(), "{}", fixture.name);
                for (n, frame) in frames.iter().enumerate() {
                    assert_eq!((frame.width, frame.height), (W, H));
                    let got = streams::adler32(&software_comparable(frame, &fixture.format));
                    assert_eq!(got, fixture.crc[n], "{} frame {n}", fixture.name);
                }
                println!(
                    "{}: {} frames equal the software decode",
                    fixture.name,
                    frames.len()
                );
                decoded += 1;
            }
            Err(refusal) => {
                assert_eq!(refusal.kind, ErrorKind::Unsupported, "{}", fixture.name);
                let opened = backend.open_video_decoder(config);
                let error = opened.err().expect("an unsupported format must not open");
                assert_eq!(error.kind, ErrorKind::Unsupported, "{}", fixture.name);
                println!(
                    "{}: refused by the capability query: {refusal}",
                    fixture.name
                );
            }
        }
    }
    assert!(decoded > 0, "no format of the matrix decoded on this GPU");
}

fn source_frame(format: &Format, n: u32) -> VideoFrame {
    let (w, h) = (W as usize, H as usize);
    let max = if format.depth > 8 { 1023u32 } else { 255 };
    let sample = |plane: usize, x: usize, y: usize| -> u32 {
        let base = match plane {
            0 => 16 + (x * 200 / w + y * 30 / h + n as usize * 3) % 200,
            1 => 100 + (x * 40 / w + n as usize) % 60,
            _ => 140 + (y * 40 / h + n as usize * 2) % 60,
        } as u32;
        if format.depth > 8 {
            (base * max / 255).min(max)
        } else {
            base
        }
    };
    let (cw, ch) = match format.chroma {
        ChromaFormat::Yuv444 => (w, h),
        ChromaFormat::Yuv422 => (w / 2, h),
        _ => (w / 2, h / 2),
    };
    let mut data = Vec::new();
    let mut put = |value: u32| {
        if format.depth > 8 {
            data.extend_from_slice(&((value << 6) as u16).to_le_bytes());
        } else {
            data.push(value as u8);
        }
    };
    for y in 0..h {
        for x in 0..w {
            put(sample(0, x, y));
        }
    }
    if format.chroma == ChromaFormat::Yuv444 {
        for plane in 1..=2 {
            for y in 0..ch {
                for x in 0..cw {
                    put(sample(plane, x, y));
                }
            }
        }
    } else {
        for y in 0..ch {
            for x in 0..cw {
                put(sample(1, x, y));
                put(sample(2, x, y));
            }
        }
    }
    VideoFrame {
        width: W,
        height: H,
        pts_us: i64::from(n) * 33_333,
        duration_us: None,
        color: Default::default(),
        hdr: None,
        data: FrameData::Cpu {
            format: format.pixel,
            planes: vec![Plane {
                data,
                stride: w * format.bytes(),
            }],
        },
    }
}

fn encode(backend: &NvidiaBackend, config: VideoEncoderConfig, format: &Format) -> Vec<Chunk> {
    let mut encoder = backend.open_video_encoder(config).expect("open encoder");
    let deadline = Instant::now() + DEADLINE;
    let mut chunks = Vec::new();
    for n in 0..10u32 {
        let mut input = VideoEncoderInput {
            frame: source_frame(format, n),
            key_frame: n == 0,
        };
        loop {
            assert!(Instant::now() < deadline, "encode timed out");
            match encoder.submit(input) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => {
                    input = back;
                    if let Some(Event::Output(c)) = encoder.poll() {
                        chunks.push(c);
                    }
                }
                Err(SubmitError::Failed(e, _)) => panic!("{e}"),
            }
        }
    }
    let id = encoder.flush().unwrap();
    loop {
        assert!(Instant::now() < deadline, "flush timed out");
        match encoder.poll() {
            Some(Event::Output(c)) => chunks.push(c),
            Some(Event::Flushed(got)) if got == id => break,
            Some(Event::Error(e)) => panic!("{e}"),
            _ => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    encoder.close();
    chunks
}

fn lavfi_stream(codec: &Codec, width: u32, height: u32, pix_fmt: &str) -> Vec<Chunk> {
    let (encoder, muxer, extra) = match codec {
        Codec::H264 => ("libx264", "h264", ["-bsf:v", "h264_metadata=aud=insert"]),
        Codec::Hevc => ("libx265", "hevc", ["-x265-params", "log-level=none:aud=1"]),
        Codec::Vp8 => ("libvpx", "ivf", ["-deadline", "realtime"]),
        Codec::Vp9 => ("libvpx-vp9", "ivf", ["-deadline", "realtime"]),
        other => panic!("no software encoder for {other}"),
    };
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i"])
        .arg("testsrc2=size=1920x1088:rate=30")
        .arg("-vf")
        .arg(format!("format=yuv444p,crop={width}:{height}:exact=1"))
        .args(["-frames:v", "8", "-pix_fmt", pix_fmt, "-c:v", encoder])
        .args(
            ["-preset", "ultrafast"]
                .iter()
                .filter(|_| matches!(codec, Codec::H264 | Codec::Hevc)),
        )
        .args(extra)
        .args(["-f", muxer, "-"])
        .output()
        .expect("ffmpeg on the host");
    assert!(out.status.success());
    match codec {
        Codec::H264 => streams::annex_b_units(&out.stdout, |h| h & 0x1f == 9, 1),
        Codec::Hevc => streams::annex_b_units(&out.stdout, |h| (h >> 1) & 0x3f == 35, 2),
        _ => streams::ivf_units(&out.stdout),
    }
}

fn tight_bytes(frame: &VideoFrame) -> Vec<u8> {
    let FrameData::Cpu { planes, .. } = &frame.data else {
        panic!("cpu frame expected");
    };
    planes.iter().flat_map(|p| p.data.clone()).collect()
}

fn decode_result(
    backend: &NvidiaBackend,
    config: VideoDecoderConfig,
    chunks: &[Chunk],
) -> Result<Vec<VideoFrame>, hwmedia::Error> {
    let mut decoder = backend.open_video_decoder(config)?;
    let deadline = Instant::now() + DEADLINE;
    let mut frames = Vec::new();
    let mut pending = chunks.iter().cloned();
    let mut held = None;
    let mut flushed = None;
    while Instant::now() < deadline {
        match held.take().or_else(|| pending.next()) {
            Some(input) => match decoder.submit(input) {
                Ok(()) => {}
                Err(SubmitError::Full(back)) => held = Some(back),
                Err(SubmitError::Failed(e, _)) => return Err(e),
            },
            None if flushed.is_none() => flushed = Some(decoder.flush()?),
            None => std::thread::sleep(Duration::from_millis(1)),
        }
        while let Some(event) = decoder.poll() {
            match event {
                Event::Output(f) => frames.push(f),
                Event::Flushed(id) if Some(id) == flushed => return Ok(frames),
                Event::Error(e) => return Err(e),
                _ => {}
            }
        }
    }
    panic!("decode timed out");
}

fn cpu_config(codec: &Codec, width: u32, height: u32, pixel: PixelFormat) -> VideoDecoderConfig {
    VideoDecoderConfig {
        codec: codec.clone(),
        width,
        height,
        output: OutputPreference::Cpu(pixel),
        ..Default::default()
    }
}

#[test]
fn cropped_streams_decode_without_scaling() {
    let Some(backend) = backend() else { return };
    for codec in [Codec::H264, Codec::Hevc] {
        for (w, h) in [(322, 242), (1920, 1080), (854, 480)] {
            let chunks = lavfi_stream(&codec, w, h, "yuv420p");
            let config = cpu_config(&codec, w, h, PixelFormat::Nv12);
            let frames = decode_result(&backend, config, &chunks).expect("decode");
            let size = (w * h * 3 / 2) as usize;
            let want = software_frames(&codec, &chunks, "nv12", size);
            assert_eq!(frames.len(), want.len(), "{codec} {w}x{h}");
            for (n, (got, want)) in frames.iter().zip(&want).enumerate() {
                assert!(
                    tight_bytes(got) == *want,
                    "{codec} {w}x{h} frame {n} differs from the software decode"
                );
            }
        }
    }
}

#[test]
fn odd_sized_420_encodes_are_unsupported() {
    let Some(backend) = backend() else { return };
    for codec in [Codec::H264, Codec::Hevc, Codec::Av1] {
        for (width, height) in [(321, 240), (320, 241)] {
            let config = VideoEncoderConfig {
                width,
                height,
                ..encoder_config(&codec, &Format::new(ChromaFormat::Yuv420, 8))
            };
            let refused = backend.open_video_encoder(config).map(|_| ());
            assert_eq!(
                refused.map_err(|e| e.kind),
                Err(ErrorKind::Unsupported),
                "{codec} {width}x{height}"
            );
        }
    }
}

#[test]
fn odd_sized_streams_keep_every_chroma_sample() {
    let Some(backend) = backend() else { return };
    let (w, h) = (321u32, 241u32);
    for codec in [Codec::Vp9] {
        let chunks = lavfi_stream(&codec, w, h, "yuv420p");
        let config = cpu_config(&codec, w, h, PixelFormat::Nv12);
        let frames = decode_result(&backend, config, &chunks).expect("decode");
        let size = (w * h) as usize + 322 * 121;
        let want = software_frames(&codec, &chunks, "nv12", size);
        assert_eq!(frames.len(), want.len(), "{codec}");
        for (n, (frame, want)) in frames.iter().zip(&want).enumerate() {
            assert_eq!((frame.width, frame.height), (w, h));
            let FrameData::Cpu { planes, .. } = &frame.data else {
                panic!("cpu frame expected");
            };
            let stride = planes[0].stride;
            let got: Vec<u8> = planes[0]
                .data
                .chunks(stride)
                .enumerate()
                .flat_map(|(row, data)| data[..if row < 241 { 321 } else { 322 }].to_vec())
                .collect();
            assert!(
                got == *want,
                "{codec} frame {n} differs from the software decode"
            );
        }
    }
}

#[test]
fn odd_sized_vp8_is_unsupported_instead_of_cropped() {
    let Some(backend) = backend() else { return };
    for (w, h) in [(321, 241), (320, 241), (321, 240)] {
        let chunks = lavfi_stream(&Codec::Vp8, w, h, "yuv420p");
        let config = cpu_config(&Codec::Vp8, w, h, PixelFormat::Nv12);
        let got = decode_result(&backend, config, &chunks).map(|f| f.len());
        assert_eq!(
            got.as_ref().map_err(|e| e.kind).err(),
            Some(ErrorKind::Unsupported),
            "{w}x{h}: {got:?}"
        );
    }
}

#[test]
fn a_stream_of_another_depth_than_the_output_is_unsupported() {
    let Some(backend) = backend() else { return };
    for (codec, stream, asked) in [
        (Codec::H264, "yuv420p10le", PixelFormat::Nv12),
        (Codec::Hevc, "yuv420p10le", PixelFormat::Nv12),
        (Codec::Hevc, "yuv420p", PixelFormat::P010),
    ] {
        let chunks = lavfi_stream(&codec, 320, 240, stream);
        let mut config = cpu_config(&codec, 320, 240, asked);
        config.bit_depth = if asked == PixelFormat::P010 { 10 } else { 8 };

        let got = decode_result(&backend, config, &chunks).map(|f| f.len());
        assert_eq!(
            got.as_ref().map_err(|e| e.kind).err(),
            Some(ErrorKind::Unsupported),
            "{codec} {stream} as {asked:?}: {got:?}"
        );
    }
}

#[test]
fn reported_minimum_sizes_are_where_the_hardware_starts() {
    let Some(backend) = backend() else { return };
    for direction in [Direction::Decode, Direction::Encode] {
        for codec in [Codec::H264, Codec::Hevc, Codec::Av1] {
            let found = backend.capabilities();
            for entry in found.find(Media::Video, direction, &codec) {
                let (width, height) = (entry.min_width, entry.min_height);
                println!("{direction:?} {codec}: {width}x{height}");
                assert!(width > 0 && height > 0, "{direction:?} {codec}");
                if direction == Direction::Decode {
                    continue;
                }
                let (width, height) = (width.next_multiple_of(2), height.next_multiple_of(2));
                let config = encoder_config(&codec, &Format::new(ChromaFormat::Yuv420, 8));
                let sized = |width, height| VideoEncoderConfig {
                    width,
                    height,
                    ..config.clone()
                };
                backend
                    .open_video_encoder(sized(width, height))
                    .map(drop)
                    .unwrap_or_else(|e| panic!("{codec} {width}x{height}: {e}"));
                for (w, h) in [(width - 2, height), (width, height - 2)] {
                    let e = backend.open_video_encoder(sized(w, h)).err();
                    assert_eq!(e.map(|e| e.kind), Some(ErrorKind::Unsupported), "{w}x{h}");
                }
            }
        }
    }
}

#[test]
fn sizes_below_the_hardware_minimum_are_unsupported() {
    let Some(backend) = backend() else { return };
    for codec in [Codec::H264, Codec::Hevc] {
        let chunks = lavfi_stream(&codec, 32, 32, "yuv420p");
        let config = cpu_config(&codec, 32, 32, PixelFormat::Nv12);
        match decode_result(&backend, config, &chunks) {
            Ok(frames) => assert_eq!(frames.len(), chunks.len(), "{codec}"),
            Err(e) => assert_eq!(e.kind, ErrorKind::Unsupported, "{codec}: {e}"),
        }
    }
    for codec in [Codec::H264, Codec::Hevc, Codec::Av1] {
        for (w, h) in [(16, 16), (64, 64)] {
            let config = encoder_config(&codec, &Format::new(ChromaFormat::Yuv420, 8));
            let config = VideoEncoderConfig {
                width: w,
                height: h,
                ..config
            };
            if let Err(e) = backend.open_video_encoder(config) {
                assert_eq!(e.kind, ErrorKind::Unsupported, "{codec} {w}x{h}: {e}");
            }
        }
    }
}

fn software_decode(codec: &Codec, chunks: &[Chunk], pix_fmt: &str) -> Vec<Vec<u8>> {
    let size = match pix_fmt {
        "yuv444p" => (W * H * 3) as usize,
        "yuv444p10le" => (W * H * 6) as usize,
        "yuv420p10le" => (W * H * 3) as usize,
        "yuv422p" => (W * H * 2) as usize,
        "yuv422p10le" => (W * H * 4) as usize,
        _ => (W * H * 3 / 2) as usize,
    };
    software_frames(codec, chunks, pix_fmt, size)
}

fn software_frames(codec: &Codec, chunks: &[Chunk], pix_fmt: &str, size: usize) -> Vec<Vec<u8>> {
    let dir = std::env::temp_dir().join(format!(
        "hwmedia-nvidia-formats-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let (extension, muxer) = match codec {
        Codec::H264 => ("h264", "h264"),
        Codec::Hevc => ("h265", "hevc"),
        Codec::Av1 => ("obu", "obu"),
        Codec::Vp8 | Codec::Vp9 => ("ivf", "ivf"),
        other => panic!("no raw stream for {other}"),
    };
    let input = dir.join(format!("stream.{extension}"));
    let output = dir.join("frames.yuv");
    let ivf = [Codec::Vp8, Codec::Vp9].contains(codec);
    let mut bytes: Vec<u8> = Vec::new();
    if ivf {
        bytes.extend_from_slice(b"DKIF\0\0\x20\0");
        bytes.extend_from_slice(if *codec == Codec::Vp8 {
            b"VP80"
        } else {
            b"VP90"
        });
        bytes.extend_from_slice(&[0; 4]);
        bytes.extend_from_slice(&30u32.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&[0; 8]);
    }
    for (n, chunk) in chunks.iter().enumerate() {
        if ivf {
            bytes.extend_from_slice(&(chunk.data.len() as u32).to_le_bytes());
            bytes.extend_from_slice(&(n as u64).to_le_bytes());
        }
        bytes.extend_from_slice(&chunk.data);
    }
    std::fs::write(&input, bytes).unwrap();
    let status = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", muxer, "-i"])
        .arg(&input)
        .args(["-f", "rawvideo", "-pix_fmt", pix_fmt])
        .arg(&output)
        .status()
        .expect("ffmpeg on the host");
    assert!(status.success());
    let raw = std::fs::read(&output).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    raw.chunks_exact(size).map(<[u8]>::to_vec).collect()
}

fn ffmpeg_profile(codec: &Codec, chunks: &[Chunk]) -> String {
    let dir = std::env::temp_dir().join(format!("hwmedia-nvidia-probe-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (extension, muxer) = match codec {
        Codec::H264 => ("h264", "h264"),
        Codec::Av1 => ("obu", "obu"),
        _ => ("h265", "hevc"),
    };
    let input = dir.join(format!("stream.{extension}"));
    let bytes: Vec<u8> = chunks.iter().flat_map(|c| c.data.clone()).collect();
    std::fs::write(&input, bytes).unwrap();
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-f",
            muxer,
            "-show_entries",
            "stream=profile,pix_fmt",
        ])
        .args(["-of", "csv=p=0"])
        .arg(&input)
        .output()
        .expect("ffprobe on the host");
    std::fs::remove_dir_all(&dir).ok();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn luma_psnr(source: &[u8], software: &[u8], deep: bool, luma: usize) -> f64 {
    let mut err = 0f64;
    for i in 0..luma {
        let (a, b) = if deep {
            (
                f64::from(u16::from_le_bytes([source[2 * i], source[2 * i + 1]]) >> 6),
                f64::from(u16::from_le_bytes([software[2 * i], software[2 * i + 1]])),
            )
        } else {
            (f64::from(source[i]), f64::from(software[i]))
        };
        err += (a - b) * (a - b);
    }
    let peak: f64 = if deep { 1023.0 } else { 255.0 };
    if err == 0.0 {
        return 99.0;
    }
    10.0 * (peak * peak / (err / luma as f64)).log10()
}

fn encoder_config(codec: &Codec, format: &Format) -> VideoEncoderConfig {
    VideoEncoderConfig {
        codec: codec.clone(),
        width: W,
        height: H,
        frame_rate_num: 30,
        frame_rate_den: 1,
        bitrate_bps: 4_000_000,
        rate_control: RateControl::Cbr,
        chroma: format.chroma,
        bit_depth: format.depth,
        ..Default::default()
    }
}

#[test]
fn semi_planar_422_matches_software_both_ways() {
    let Some(backend) = backend() else { return };
    let caps = backend.capabilities();
    let mut checked = 0;
    for codec in [Codec::H264, Codec::Hevc] {
        for (depth, source, layout) in [(8, "yuv422p", "nv16"), (10, "yuv422p10le", "p210le")] {
            let format = Format::new(ChromaFormat::Yuv422, depth);
            let size = (W * H * 2) as usize * format.bytes();
            let label = format!("{codec} 4:2:2 {depth} bit");

            let chunks = lavfi_stream(&codec, W, H, source);
            let config = decoder_config(&codec, &format);
            if caps.check(Media::Video, Direction::Decode, &config).is_ok() {
                let frames = decode(&backend, config, &chunks);
                let software = software_frames(&codec, &chunks, layout, size);
                assert_eq!(frames.len(), software.len(), "{label}");
                for (n, (frame, soft)) in frames.iter().zip(&software).enumerate() {
                    assert!(frame_bytes(frame) == soft, "{label} frame {n} differs");
                }
                println!("{label}: NVDEC equals the software decode");
                checked += 1;
            }

            let config = encoder_config(&codec, &format);
            if caps.check(Media::Video, Direction::Encode, &config).is_ok() {
                let chunks = encode(&backend, config, &format);
                let software = software_frames(&codec, &chunks, layout, size);
                assert_eq!(software.len(), 10, "{label}");
                for (n, soft) in software.iter().enumerate() {
                    let source = source_frame(&format, n as u32);
                    let FrameData::Cpu { planes, .. } = &source.data else {
                        unreachable!()
                    };
                    let luma = (W * H) as usize * format.bytes();
                    let samples = (W * H) as usize;
                    let chroma = &planes[0].data[luma..];
                    let soft = if depth > 8 {
                        msb_aligned_to_lsb(&soft[luma..])
                    } else {
                        soft[luma..].to_vec()
                    };
                    let psnr = luma_psnr(chroma, &soft, depth > 8, samples);
                    assert!(psnr > 28.0, "{label} frame {n}: chroma PSNR {psnr}");
                }
                println!("{label}: NVENC chroma survives the software decode");
                checked += 1;
            }
        }
    }
    assert!(checked > 0, "this GPU offers no 4:2:2");
}

#[test]
fn semi_planar_422_cuda_frames_encode_without_a_copy() {
    let Some(backend) = backend() else { return };
    let caps = backend.capabilities();
    for (depth, source, layout) in [(8, "yuv422p", "nv16"), (10, "yuv422p10le", "p210le")] {
        let format = Format::new(ChromaFormat::Yuv422, depth);
        let mut config = decoder_config(&Codec::Hevc, &format);
        config.output = OutputPreference::Native;
        let encoding = encoder_config(&Codec::Hevc, &format);
        if caps
            .check(Media::Video, Direction::Decode, &config)
            .is_err()
            || caps
                .check(Media::Video, Direction::Encode, &encoding)
                .is_err()
        {
            println!("{depth} bit 4:2:2 is not offered");
            continue;
        }
        let chunks = lavfi_stream(&Codec::Hevc, W, H, source);
        let size = (W * H * 2) as usize * format.bytes();
        let want = software_frames(&Codec::Hevc, &chunks, layout, size);
        let frames = decode(&backend, config, &chunks);
        let mut encoder = backend.open_video_encoder(encoding).unwrap();
        let mut encoded = Vec::new();
        let deadline = Instant::now() + DEADLINE;
        for (n, frame) in frames.into_iter().enumerate() {
            let mut input = VideoEncoderInput {
                frame,
                key_frame: n == 0,
            };
            while let Err(e) = encoder.submit(input) {
                let SubmitError::Full(back) = e else {
                    panic!("native {depth} bit 4:2:2 frame refused");
                };
                input = back;
                assert!(Instant::now() < deadline, "encode timed out");
                if let Some(Event::Output(c)) = encoder.poll() {
                    encoded.push(c);
                }
            }
        }
        let id = encoder.flush().unwrap();
        loop {
            assert!(Instant::now() < deadline, "flush timed out");
            match encoder.poll() {
                Some(Event::Output(c)) => encoded.push(c),
                Some(Event::Flushed(got)) if got == id => break,
                Some(Event::Error(e)) => panic!("{e}"),
                _ => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        let got = software_frames(&Codec::Hevc, &encoded, layout, size);
        assert_eq!(got.len(), want.len());
        for (a, b) in want.iter().zip(&got) {
            let (a, b) = if depth > 8 {
                (msb_aligned_to_lsb(a), msb_aligned_to_lsb(b))
            } else {
                (a.clone(), b.clone())
            };
            let peak = if depth > 8 { 1023.0 } else { 255.0 };
            let width = format.bytes();
            let error: f64 = a
                .chunks(width)
                .zip(b.chunks(width))
                .map(|(a, b)| {
                    let value = |v: &[u8]| {
                        v.iter()
                            .rev()
                            .fold(0u32, |sum, byte| (sum << 8) | u32::from(*byte))
                    };
                    (f64::from(value(a)) - f64::from(value(b))).powi(2)
                })
                .sum::<f64>()
                / (a.len() / width) as f64;
            let psnr = 10.0 * (peak * peak / error.max(1e-9)).log10();
            assert!(psnr > 28.0, "{depth} bit CUDA 4:2:2: PSNR {psnr}");
        }
        println!("{depth} bit 4:2:2 CUDA frames encode without a copy");
    }
}

#[test]
fn encode_decodes_in_software_or_is_refused_by_the_capability_query() {
    let Some(backend) = backend() else {
        return;
    };
    let caps = backend.capabilities();
    let matrix = [
        (
            Codec::H264,
            ChromaFormat::Yuv444,
            8,
            "yuv444p",
            "High 4:4:4 Predictive",
        ),
        (
            Codec::H264,
            ChromaFormat::Yuv420,
            10,
            "yuv420p10le",
            "High 10",
        ),
        (
            Codec::Hevc,
            ChromaFormat::Yuv420,
            10,
            "yuv420p10le",
            "Main 10",
        ),
        (
            Codec::H264,
            ChromaFormat::Yuv422,
            8,
            "yuv422p",
            "High 4:2:2",
        ),
        (
            Codec::H264,
            ChromaFormat::Yuv422,
            10,
            "yuv422p10le",
            "High 4:2:2",
        ),
        (
            Codec::H264,
            ChromaFormat::Yuv444,
            10,
            "yuv444p10le",
            "High 4:4:4 Predictive",
        ),
        (Codec::Hevc, ChromaFormat::Yuv422, 8, "yuv422p", "Rext"),
        (Codec::Hevc, ChromaFormat::Yuv422, 10, "yuv422p10le", "Rext"),
        (Codec::Hevc, ChromaFormat::Yuv444, 8, "yuv444p", "Rext"),
        (Codec::Hevc, ChromaFormat::Yuv444, 10, "yuv444p10le", "Rext"),
        (Codec::Av1, ChromaFormat::Yuv420, 10, "yuv420p10le", "Main"),
        (Codec::Av1, ChromaFormat::Yuv444, 8, "yuv444p", "High"),
    ];
    let mut encoded = 0;
    for (codec, chroma, depth, pix_fmt, profile) in matrix {
        let format = Format::new(chroma, depth);
        let config = encoder_config(&codec, &format);
        let label = format!("{codec} {chroma:?} {depth} bit");
        match caps.check(Media::Video, Direction::Encode, &config) {
            Ok(()) => {
                let chunks = encode(&backend, config, &format);
                assert_eq!(chunks.len(), 10, "{label}");
                assert!(chunks[0].key, "{label}");
                let probed = ffmpeg_profile(&codec, &chunks);
                assert!(
                    probed.contains(profile) && probed.contains(pix_fmt),
                    "{label}: ffprobe says {probed}"
                );
                let software = software_decode(&codec, &chunks, pix_fmt);
                assert_eq!(software.len(), 10, "{label}");
                let mut worst = f64::MAX;
                for (n, soft) in software.iter().enumerate() {
                    let source = source_frame(&format, n as u32);
                    let FrameData::Cpu { planes, .. } = &source.data else {
                        unreachable!()
                    };
                    let luma = (W * H) as usize;
                    worst = worst.min(luma_psnr(&planes[0].data, soft, depth > 8, luma));
                }
                println!("{label}: software decode of the NVENC stream, worst PSNR {worst:.2} dB");
                assert!(worst > 28.0, "{label}: worst PSNR {worst}");
                encoded += 1;
            }
            Err(refusal) => {
                assert_eq!(refusal.kind, ErrorKind::Unsupported, "{label}");
                let error = backend
                    .open_video_encoder(config)
                    .err()
                    .expect("an unsupported format must not open");
                assert_eq!(error.kind, ErrorKind::Unsupported, "{label}");
                println!("{label}: refused by the capability query: {refusal}");
            }
        }
    }
    assert!(encoded > 0, "no format of the matrix encoded on this GPU");
}
