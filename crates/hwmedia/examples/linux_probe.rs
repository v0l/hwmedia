#[cfg(target_os = "linux")]
#[path = "../tests/support/streams.rs"]
mod streams;

#[cfg(target_os = "linux")]
mod cli {
    use std::io::Write;
    use std::time::{Duration, Instant};

    use hwmedia::{
        Backend, ChromaFormat, Chunk, Codec, Error, ErrorKind, Event, FrameData, Instance,
        OutputPreference, PixelFormat, Plane, SubmitError, VaapiBackend, VideoDecoderConfig,
        VideoEncoderConfig, VideoEncoderInput, VideoFrame,
    };

    use super::streams;

    const USAGE: &str = "usage: linux_probe [--nvidia]
       linux_probe [--nvidia] decode h264|hevc|vp8|vp9|av1 WIDTH HEIGHT FORMAT|native[-FORMAT] INPUT [OUTPUT.yuv]
       linux_probe [--nvidia] encode h264|hevc|av1 WIDTH HEIGHT INPUT.yuv OUTPUT [FORMAT]
FORMAT is nv12, p010, i444 or i444p16 (10 bit formats are MSB aligned), default nv12
h264 and hevc input is Annex B with access unit delimiters, the others are IVF";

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
        match args {
            ["--nvidia", rest @ ..] => nvidia(rest),
            _ => {
                let backend = VaapiBackend::probe();
                println!("{}", backend.status());
                command(&backend, args)
            }
        }
    }

    #[cfg(feature = "nvidia")]
    fn nvidia(args: &[&str]) -> Result<(), Failure> {
        command(&hwmedia::NvidiaBackend::probe()?, args)
    }

    #[cfg(not(feature = "nvidia"))]
    fn nvidia(_: &[&str]) -> Result<(), Failure> {
        Err(Failure::Usage)
    }

    fn format(name: &str) -> Result<(PixelFormat, ChromaFormat, u8), Failure> {
        match name {
            "nv12" => Ok((PixelFormat::Nv12, ChromaFormat::Yuv420, 8)),
            "p010" => Ok((PixelFormat::P010, ChromaFormat::Yuv420, 10)),
            "i444" => Ok((PixelFormat::I444, ChromaFormat::Yuv444, 8)),
            "i444p16" => Ok((PixelFormat::I444P16, ChromaFormat::Yuv444, 10)),
            _ => Err(Failure::Usage),
        }
    }

    fn command(backend: &dyn Backend, args: &[&str]) -> Result<(), Failure> {
        match args {
            [] => {
                probe(backend);
                Ok(())
            }
            ["decode", codec, width, height, delivery, input, output @ ..] if output.len() <= 1 => {
                let (output_preference, chroma, bit_depth) =
                    match delivery.strip_prefix("native") {
                        Some(rest) => {
                            let name = rest.strip_prefix('-').unwrap_or("nv12");
                            let (_, chroma, depth) = format(name)?;
                            (OutputPreference::Native, chroma, depth)
                        }
                        None => {
                            let (pixel, chroma, depth) = format(delivery)?;
                            (OutputPreference::Cpu(pixel), chroma, depth)
                        }
                    };
                let config = VideoDecoderConfig {
                    codec: parse_codec(codec)?,
                    width: number(width)?,
                    height: number(height)?,
                    chroma,
                    bit_depth,
                    output: output_preference,
                    ..Default::default()
                };
                decode(backend, config, input, output.first().copied())
            }
            ["encode", codec, width, height, input, output, rest @ ..] if rest.len() <= 1 => {
                let (pixel, chroma, bit_depth) = format(rest.first().copied().unwrap_or("nv12"))?;
                let config = VideoEncoderConfig {
                    codec: parse_codec(codec)?,
                    width: number(width)?,
                    height: number(height)?,
                    chroma,
                    bit_depth,
                    frame_rate_num: 30,
                    frame_rate_den: 1,
                    bitrate_bps: number(width)?
                        .saturating_mul(number(height)?)
                        .saturating_mul(6),
                    ..Default::default()
                };
                encode(backend, config, pixel, input, output)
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
            "vp8" => Ok(Codec::Vp8),
            "vp9" => Ok(Codec::Vp9),
            "av1" => Ok(Codec::Av1),
            _ => Err(Failure::Usage),
        }
    }

    fn probe(backend: &dyn Backend) {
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
        backend: &dyn Backend,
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

    fn encode(
        backend: &dyn Backend,
        config: VideoEncoderConfig,
        pixel: PixelFormat,
        input: &str,
        output: &str,
    ) -> Result<(), Failure> {
        let (width, height) = (config.width, config.height);
        let raw = std::fs::read(input)?;
        let sample = match pixel {
            PixelFormat::P010 | PixelFormat::I444P16 => 2,
            _ => 1,
        };
        let (w, h) = (width as usize * sample, height as usize);
        let planes: Vec<(usize, usize)> = match pixel {
            PixelFormat::I444 | PixelFormat::I444P16 => vec![(w, h); 3],
            _ => vec![(w, h), (w.div_ceil(2 * sample) * 2 * sample, h.div_ceil(2))],
        };
        let size: usize = planes.iter().map(|(stride, rows)| stride * rows).sum();
        let mut encoder = backend.open_video_encoder(config)?;
        let mut file = std::fs::File::create(output)?;
        let (mut chunks, mut bytes) = (0, 0);
        let started = Instant::now();
        let frames = raw.chunks_exact(size.max(1)).enumerate().map(|(n, data)| {
            let mut rest = data;
            let planes = planes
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
                    data: FrameData::Cpu {
                        format: pixel,
                        planes,
                    },
                },
                key_frame: n == 0,
            })
        });
        pump(&mut *encoder, frames, |chunk: Chunk| {
            chunks += 1;
            bytes += chunk.data.len();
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
