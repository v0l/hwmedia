#[cfg(target_os = "linux")]
#[path = "../tests/support/streams.rs"]
mod streams;

#[cfg(target_os = "linux")]
mod cli {
    use std::io::Write;
    use std::time::{Duration, Instant};

    use hwmedia::{
        Backend, Chunk, Codec, Error, ErrorKind, Event, FrameData, ImageData, ImageDecoderConfig,
        ImageEncoderConfig, Instance, OutputPreference, PixelFormat, Plane, SubmitError,
        VaapiBackend, VideoDecoderConfig, VideoEncoderConfig, VideoEncoderInput, VideoFrame,
    };

    use super::streams;

    const USAGE: &str = "usage: linux_probe
       linux_probe decode h264|hevc|vp9|av1 WIDTH HEIGHT nv12|p010|native INPUT [OUTPUT.yuv]
       linux_probe encode h264|hevc|vp9 WIDTH HEIGHT nv12|p010 INPUT OUTPUT
       linux_probe decode jpeg INPUT OUTPUT.rgba
       linux_probe encode jpeg WIDTH HEIGHT QUALITY INPUT.rgba OUTPUT.jpg
vp9 encode output is IVF
h264 and hevc input is Annex B with access unit delimiters, vp9 and av1 input is IVF";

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
        let backend = VaapiBackend::probe();
        println!("{}", backend.status());
        match args {
            [] => {
                probe(&backend);
                Ok(())
            }
            ["decode", "jpeg", input, output] => decode_jpeg(&backend, input, output),
            ["encode", "jpeg", width, height, quality, input, output] => {
                let config = ImageEncoderConfig {
                    codec: Codec::Jpeg,
                    width: number(width)?,
                    height: number(height)?,
                    quality: u8::try_from(number(quality)?).map_err(|_| Failure::Usage)?,
                    allow_not_hardware: false,
                };
                encode_jpeg(&backend, config, input, output)
            }
            ["decode", codec, width, height, delivery, input, output @ ..] if output.len() <= 1 => {
                let config = VideoDecoderConfig {
                    codec: parse_codec(codec)?,
                    width: number(width)?,
                    height: number(height)?,
                    output: match *delivery {
                        "nv12" => OutputPreference::Cpu(PixelFormat::Nv12),
                        "p010" => OutputPreference::Cpu(PixelFormat::P010),
                        "native" => OutputPreference::Native,
                        _ => return Err(Failure::Usage),
                    },
                    ..Default::default()
                };
                decode(&backend, config, input, output.first().copied())
            }
            ["encode", codec, width, height, format, input, output] => {
                let config = VideoEncoderConfig {
                    bit_depth: match *format {
                        "nv12" => 8,
                        "p010" => 10,
                        _ => return Err(Failure::Usage),
                    },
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
                encode(&backend, config, input, output)
            }
            _ => Err(Failure::Usage),
        }
    }

    fn number(text: &str) -> Result<u32, Failure> {
        text.parse().map_err(|_| Failure::Usage)
    }

    fn parse_codec(text: &str) -> Result<Codec, Failure> {
        match text {
            "h264" => Ok(Codec::H264),
            "hevc" => Ok(Codec::Hevc),
            "vp9" => Ok(Codec::Vp9),
            "av1" => Ok(Codec::Av1),
            _ => Err(Failure::Usage),
        }
    }

    fn probe(backend: &VaapiBackend) {
        let capabilities = backend.capabilities();
        print!("{}", capabilities.table());
        for e in capabilities.entries {
            let profiles: Vec<u32> = e.profiles.iter().map(|p| p.profile).collect();
            println!(
                "{:?} {}: profiles {profiles:?} depths {:?} chroma {:?} native {:?} rate {:?} max {}x{}",
                e.direction,
                e.codec.name(),
                e.bit_depths,
                e.chroma_formats,
                e.native,
                e.rate_control,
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
            Codec::Hevc => streams::annex_b_units(data, |h| (h >> 1) & 0x3f == 35, 2),
            _ => streams::ivf_units(data),
        }
    }

    fn decode(
        backend: &VaapiBackend,
        config: VideoDecoderConfig,
        input: &str,
        path: Option<&str>,
    ) -> Result<(), Failure> {
        let chunks = access_units(&config.codec, &std::fs::read(input)?);
        let submitted = chunks.len();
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
                        for plane in planes {
                            file.write_all(&plane.data)?;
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

    fn decode_jpeg(backend: &VaapiBackend, input: &str, output: &str) -> Result<(), Failure> {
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
            println!("decoded {}x{} rgba8", image.width, image.height);
            Ok(())
        })
    }

    fn encode_jpeg(
        backend: &VaapiBackend,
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
            println!("encoded {} bytes", chunk.data.len());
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
        backend: &VaapiBackend,
        config: VideoEncoderConfig,
        input: &str,
        output: &str,
    ) -> Result<(), Failure> {
        let (width, height) = (config.width, config.height);
        let raw = std::fs::read(input)?;
        let (format, sample) = if config.bit_depth > 8 {
            (PixelFormat::P010, 2)
        } else {
            (PixelFormat::Nv12, 1)
        };
        let luma = width as usize * height as usize * sample;
        let chroma = width.div_ceil(2) as usize * 2 * height.div_ceil(2) as usize * sample;
        let size = luma + chroma;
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
            Ok(VideoEncoderInput {
                frame: VideoFrame {
                    width,
                    height,
                    pts_us: n as i64 * streams::FRAME_US,
                    duration_us: None,
                    color: Default::default(),
                    hdr: None,
                    data: FrameData::Cpu {
                        format,
                        planes: vec![Plane {
                            data: data.to_vec(),
                            stride: width as usize * sample,
                        }],
                    },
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

#[cfg(target_os = "linux")]
fn main() {
    cli::main();
}

#[cfg(not(target_os = "linux"))]
fn main() {}
