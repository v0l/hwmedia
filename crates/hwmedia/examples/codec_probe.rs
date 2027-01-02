#[cfg(not(target_arch = "wasm32"))]
#[path = "../tests/support/streams.rs"]
mod streams;

#[cfg(not(target_arch = "wasm32"))]
mod cli {
    use std::io::Write;
    use std::time::{Duration, Instant};

    use hwmedia::{
        Backend, ChromaFormat, Chunk, Codec, Error, ErrorKind, Event, FrameData, ImageData,
        ImageDecoderConfig, ImageEncoderConfig, Instance, OutputPreference, PixelFormat, Plane,
        SubmitError, VideoDecoderConfig, VideoEncoderConfig, VideoEncoderInput, VideoFrame,
    };

    use super::streams;

    const USAGE: &str = "usage: codec_probe [--nvidia]
       codec_probe decode h264|hevc|vp9|av1|prores WIDTH HEIGHT nv12|p010|native INPUT [OUTPUT.yuv]
       codec_probe encode h264|hevc|vp9|prores WIDTH HEIGHT nv12|p010 INPUT.yuv OUTPUT
       codec_probe decode jpeg INPUT OUTPUT.rgba
       codec_probe encode jpeg WIDTH HEIGHT QUALITY INPUT.rgba OUTPUT.jpg
h264 input is Annex B with access unit delimiters, hevc is Annex B, vp9 and av1 input is IVF,
prores input is frames back to back. p010 implies 10 bit. vp9 encode output is IVF.
--nvidia drives the NVIDIA backend, which also takes vp8, av1 encode and i444 or i444p16 frames.";

    #[cfg(all(target_os = "linux", feature = "vaapi"))]
    fn backend() -> std::sync::Arc<dyn Backend> {
        let backend = hwmedia::VaapiBackend::probe();
        println!("{}", backend.status());
        std::sync::Arc::new(backend)
    }

    #[cfg(not(all(target_os = "linux", feature = "vaapi")))]
    fn backend() -> std::sync::Arc<dyn Backend> {
        hwmedia::backend()
    }

    #[cfg(all(target_os = "linux", target_pointer_width = "64", feature = "nvidia"))]
    fn nvidia() -> Result<std::sync::Arc<dyn Backend>, Failure> {
        Ok(std::sync::Arc::new(hwmedia::NvidiaBackend::probe()?))
    }

    #[cfg(not(all(target_os = "linux", target_pointer_width = "64", feature = "nvidia")))]
    fn nvidia() -> Result<std::sync::Arc<dyn Backend>, Failure> {
        Err(Failure::Usage)
    }

    const STALL: Duration = Duration::from_secs(10);

    pub enum Failure {
        Usage,
        Codec(Error),
        Io(std::io::Error),
    }

    impl From<Error> for Failure {
        fn from(e: Error) -> Self {
            Failure::Codec(e)
        }
    }

    impl From<std::io::Error> for Failure {
        fn from(e: std::io::Error) -> Self {
            Failure::Io(e)
        }
    }

    pub fn main() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let code = match run(&args) {
            Ok(()) => 0,
            Err(Failure::Usage) => {
                eprintln!("{USAGE}");
                64
            }
            Err(Failure::Codec(e)) => {
                eprintln!("{e}");
                if e.kind == ErrorKind::Unsupported {
                    2
                } else {
                    1
                }
            }
            Err(Failure::Io(e)) => {
                eprintln!("{e}");
                1
            }
        };
        std::process::exit(code);
    }

    fn run(args: &[&str]) -> Result<(), Failure> {
        let (backend, args) = match args {
            ["--nvidia", rest @ ..] => (nvidia()?, rest),
            _ => (backend(), args),
        };
        match args {
            [] => {
                probe(&*backend);
                Ok(())
            }
            ["decode", "jpeg", input, output] => decode_jpeg(&*backend, input, output),
            ["encode", "jpeg", width, height, quality, input, output] => {
                let config = ImageEncoderConfig {
                    codec: Codec::Jpeg,
                    width: number(width)?,
                    height: number(height)?,
                    quality: u8::try_from(number(quality)?).map_err(|_| Failure::Usage)?,
                    allow_not_hardware: false,
                };
                encode_jpeg(&*backend, config, input, output)
            }
            ["decode", codec, width, height, delivery, input, output @ ..] if output.len() <= 1 => {
                let delivery_format = delivery.strip_prefix("native-").unwrap_or(delivery);
                let (chroma, bit_depth) = match delivery_format {
                    "native" => (ChromaFormat::Yuv420, 8),
                    other => shape(other)?,
                };
                let config = VideoDecoderConfig {
                    codec: parse_codec(codec)?,
                    width: number(width)?,
                    height: number(height)?,
                    chroma,
                    bit_depth,
                    output: if delivery.starts_with("native") {
                        OutputPreference::Native
                    } else {
                        OutputPreference::Cpu(pixel_format(delivery)?)
                    },
                    ..Default::default()
                };
                decode(&*backend, config, input, output.first().copied())
            }
            ["encode", codec, width, height, format, input, output] => {
                let (chroma, bit_depth) = shape(format)?;
                let config = VideoEncoderConfig {
                    chroma,
                    bit_depth,
                    codec: parse_codec(codec)?,
                    width: number(width)?,
                    height: number(height)?,
                    frame_rate_num: 30,
                    frame_rate_den: 1,
                    bitrate_bps: number(width)?
                        .saturating_mul(number(height)?)
                        .saturating_mul(6),
                    ..Default::default()
                };
                encode(&*backend, config, input, output)
            }
            _ => Err(Failure::Usage),
        }
    }

    fn number(text: &str) -> Result<u32, Failure> {
        text.parse().map_err(|_| Failure::Usage)
    }

    fn pixel_format(text: &str) -> Result<PixelFormat, Failure> {
        match text {
            "nv12" => Ok(PixelFormat::Nv12),
            "p010" => Ok(PixelFormat::P010),
            "i444" => Ok(PixelFormat::I444),
            "i444p16" => Ok(PixelFormat::I444P16),
            "nv16" => Ok(PixelFormat::Nv16),
            "p210" => Ok(PixelFormat::P210),
            _ => Err(Failure::Usage),
        }
    }

    fn shape(format: &str) -> Result<(ChromaFormat, u8), Failure> {
        match format {
            "nv12" => Ok((ChromaFormat::Yuv420, 8)),
            "p010" => Ok((ChromaFormat::Yuv420, 10)),
            "i444" => Ok((ChromaFormat::Yuv444, 8)),
            "i444p16" => Ok((ChromaFormat::Yuv444, 10)),
            "nv16" => Ok((ChromaFormat::Yuv422, 8)),
            "p210" => Ok((ChromaFormat::Yuv422, 10)),
            _ => Err(Failure::Usage),
        }
    }

    fn parse_codec(text: &str) -> Result<Codec, Failure> {
        match text {
            "h264" => Ok(Codec::H264),
            "hevc" => Ok(Codec::Hevc),
            "vp8" => Ok(Codec::Vp8),
            "vp9" => Ok(Codec::Vp9),
            "av1" => Ok(Codec::Av1),
            "prores" => Ok(Codec::ProRes),
            _ => Err(Failure::Usage),
        }
    }

    fn probe(backend: &dyn Backend) {
        let capabilities = backend.capabilities();
        print!("{}", capabilities.table());
        for e in capabilities.entries {
            let profiles: Vec<u32> = e.profiles.iter().map(|p| p.profile).collect();
            println!(
                "{:?} {}: profiles {profiles:?} depths {:?} chroma {:?} native {:?} rate {:?} min {}x{} max {}x{}",
                e.direction,
                e.codec.name(),
                e.bit_depths,
                e.chroma_formats,
                e.native,
                e.rate_control,
                e.min_width,
                e.min_height,
                e.max_width,
                e.max_height
            );
        }
    }

    fn pump<I, O>(
        instance: &mut dyn Instance<Input = I, Output = O>,
        inputs: impl Iterator<Item = Result<I, Failure>>,
        mut output: impl FnMut(O) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        let mut flushed = None;
        let mut moved = Instant::now();
        let mut inputs = inputs.peekable();
        let mut held: Option<I> = None;
        loop {
            if held.is_none() {
                held = inputs.next().transpose()?;
            }
            match held.take() {
                Some(input) => match instance.submit(input) {
                    Ok(()) => moved = Instant::now(),
                    Err(SubmitError::Full(back)) => held = Some(back),
                    Err(SubmitError::Failed(e, _)) => return Err(e.into()),
                },
                None if flushed.is_none() => flushed = Some(instance.flush()?),
                None => {}
            }
            while let Some(event) = instance.poll() {
                moved = Instant::now();
                match event {
                    Event::Output(o) => output(o)?,
                    Event::Flushed(id) if Some(id) == flushed => return Ok(()),
                    Event::Error(e) => return Err(e.into()),
                    _ => {}
                }
            }
            if moved.elapsed() > STALL {
                return Err(std::io::Error::other("no progress for 10 s").into());
            }
            if held.is_some() || flushed.is_some() {
                std::thread::sleep(Duration::from_micros(200));
            }
        }
    }

    fn access_units(codec: &Codec, data: &[u8]) -> Vec<Chunk> {
        match codec {
            Codec::H264 => streams::annex_b_units(data, |h| h & 0x1f == 9, 1),
            Codec::Hevc => streams::hevc_units(data, streams::FRAME_US),
            Codec::ProRes => prores_frames(data),
            _ => streams::ivf_units(data),
        }
    }

    fn prores_frames(mut data: &[u8]) -> Vec<Chunk> {
        let mut out = Vec::new();
        while let Some(size) = data.first_chunk::<4>() {
            let size = (u32::from_be_bytes(*size) as usize).clamp(4, data.len());
            let pts = out.len() as i64 * streams::FRAME_US;
            out.push(Chunk::new(data[..size].to_vec(), pts, true));
            data = &data[size..];
        }
        out
    }

    fn decode(
        backend: &dyn Backend,
        config: VideoDecoderConfig,
        input: &str,
        path: Option<&str>,
    ) -> Result<(), Failure> {
        let chunks = access_units(&config.codec, &std::fs::read(input)?);
        let submitted = chunks.len();
        if chunks.is_empty() {
            return Err(std::io::Error::other("no access units found in the input").into());
        }
        let mut decoder = backend.open_video_decoder(config)?;
        let mut file = path.map(std::fs::File::create).transpose()?;
        let mut frames = 0;
        let mut shape = String::new();
        let started = Instant::now();
        pump(&mut *decoder, chunks.into_iter().map(Ok), |frame| {
            frames += 1;
            shape = format!("{}x{} ", frame.width, frame.height);
            match &frame.data {
                FrameData::Cpu { format, planes } => {
                    shape += &format!("{format:?}");
                    if let Some(file) = &mut file {
                        if let [packed] = planes.as_slice() {
                            file.write_all(&packed.data)?;
                            return Ok(());
                        }
                        let sample = if *format == PixelFormat::P010 { 2 } else { 1 };
                        let (width, height) = (frame.width as usize, frame.height as usize);
                        for (n, plane) in planes.iter().enumerate() {
                            let (row, rows) = if n == 0 {
                                (width * sample, height)
                            } else {
                                (width.div_ceil(2) * 2 * sample, height.div_ceil(2))
                            };
                            for line in plane.data.chunks(plane.stride).take(rows) {
                                file.write_all(&line[..row])?;
                            }
                        }
                    }
                }
                FrameData::Native(n) => {
                    shape += &format!(
                        "{:?} fourcc {} modifier {:#x} planes {}",
                        n.kind,
                        String::from_utf8_lossy(&n.drm_fourcc.to_le_bytes()),
                        n.drm_modifier,
                        n.dma_planes.len()
                    );
                }
            }
            Ok(())
        })?;
        println!(
            "decoded {frames} frames from {submitted} chunks, {shape}, in {:.0} ms",
            started.elapsed().as_secs_f64() * 1000.0
        );
        Ok(())
    }

    fn decode_jpeg(backend: &dyn Backend, input: &str, output: &str) -> Result<(), Failure> {
        let mut decoder = backend.open_image_decoder(ImageDecoderConfig {
            codec: Codec::Jpeg,
            output: OutputPreference::Cpu(PixelFormat::Rgba8),
            allow_not_hardware: false,
        })?;
        let chunk = Chunk::new(std::fs::read(input)?, 0, true);
        pump(&mut *decoder, std::iter::once(Ok(chunk)), |image| {
            if let FrameData::Cpu { planes, .. } = &image.data {
                std::fs::write(output, &planes[0].data)?;
            }
            println!("decoded {}x{} rgba8 on hardware", image.width, image.height);
            Ok(())
        })
    }

    fn encode_jpeg(
        backend: &dyn Backend,
        config: ImageEncoderConfig,
        input: &str,
        output: &str,
    ) -> Result<(), Failure> {
        let image = ImageData {
            width: config.width,
            height: config.height,
            color: Default::default(),
            data: FrameData::Cpu {
                format: PixelFormat::Rgba8,
                planes: vec![Plane {
                    data: std::fs::read(input)?,
                    stride: config.width as usize * 4,
                }],
            },
        };
        let mut encoder = backend.open_image_encoder(config)?;
        pump(&mut *encoder, std::iter::once(Ok(image)), |chunk: Chunk| {
            std::fs::write(output, &chunk.data)?;
            println!("encoded {} bytes on hardware", chunk.data.len());
            Ok(())
        })
    }

    fn ivf_header(width: u32, height: u32, rate: u32, scale: u32) -> Vec<u8> {
        let mut header = b"DKIF\0\0\x20\0VP90".to_vec();
        header.extend_from_slice(&(width as u16).to_le_bytes());
        header.extend_from_slice(&(height as u16).to_le_bytes());
        header.extend_from_slice(&rate.to_le_bytes());
        header.extend_from_slice(&scale.to_le_bytes());
        header.resize(32, 0);
        header
    }

    fn encode(
        backend: &dyn Backend,
        config: VideoEncoderConfig,
        input: &str,
        output: &str,
    ) -> Result<(), Failure> {
        let (width, height) = (config.width, config.height);
        let raw = std::fs::read(input)?;
        let wide = config.chroma == ChromaFormat::Yuv444;
        let (format, sample) = match (wide, config.bit_depth > 8) {
            (false, false) => (PixelFormat::Nv12, 1),
            (false, true) => (PixelFormat::P010, 2),
            (true, false) => (PixelFormat::I444, 1),
            (true, true) => (PixelFormat::I444P16, 2),
        };
        let halved = config.chroma == ChromaFormat::Yuv422;
        let format = match (halved, sample) {
            (true, 1) => PixelFormat::Nv16,
            (true, _) => PixelFormat::P210,
            _ => format,
        };
        let row = width as usize * sample;
        let shapes: Vec<(usize, usize)> = if wide {
            vec![(row, height as usize); 3]
        } else {
            vec![
                (row, height as usize),
                (
                    width.div_ceil(2) as usize * 2 * sample,
                    if halved {
                        height as usize
                    } else {
                        height.div_ceil(2) as usize
                    },
                ),
            ]
        };
        let size: usize = shapes.iter().map(|(stride, rows)| stride * rows).sum();
        let ivf = config.codec == Codec::Vp9;
        let (rate, scale) = (config.frame_rate_num, config.frame_rate_den);
        let mut encoder = backend.open_video_encoder(config)?;
        let mut file = std::fs::File::create(output)?;
        if ivf {
            file.write_all(&ivf_header(width, height, rate, scale))?;
        }
        let (mut chunks, mut bytes) = (0, 0);
        let started = Instant::now();
        let frames = raw.chunks_exact(size.max(1)).enumerate().map(|(n, data)| {
            let mut rest = data;
            let planes = shapes
                .iter()
                .map(|&(stride, rows)| {
                    let (plane, after) = rest.split_at(stride * rows);
                    rest = after;
                    Plane {
                        data: plane.to_vec(),
                        stride,
                    }
                })
                .collect();
            Ok(VideoEncoderInput {
                frame: VideoFrame {
                    width,
                    height,
                    pts_us: n as i64 * streams::FRAME_US,
                    duration_us: None,
                    color: Default::default(),
                    hdr: None,
                    data: FrameData::Cpu { format, planes },
                },
                key_frame: n == 0,
            })
        });
        pump(&mut *encoder, frames, |chunk: Chunk| {
            chunks += 1;
            bytes += chunk.data.len();
            if ivf {
                file.write_all(&(chunk.data.len() as u32).to_le_bytes())?;
                file.write_all(&(chunks as u64 - 1).to_le_bytes())?;
            }
            file.write_all(&chunk.data)?;
            Ok(())
        })?;
        println!(
            "encoded {chunks} chunks, {bytes} bytes, in {:.0} ms",
            started.elapsed().as_secs_f64() * 1000.0
        );
        Ok(())
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    cli::main();
}

#[cfg(target_arch = "wasm32")]
fn main() {}
