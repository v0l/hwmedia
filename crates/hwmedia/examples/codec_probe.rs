#[cfg(not(target_arch = "wasm32"))]
#[path = "../tests/support/streams.rs"]
mod streams;

#[cfg(not(target_arch = "wasm32"))]
mod cli {
    use std::io::Write;
    use std::time::{Duration, Instant};

    use hwmedia::{
        Backend, Chunk, Codec, Error, ErrorKind, Event, FrameData, Instance, OutputPreference,
        PixelFormat, Plane, SubmitError, VideoDecoderConfig, VideoEncoderConfig, VideoEncoderInput,
        VideoFrame,
    };

    use super::streams;

    const USAGE: &str = "usage: codec_probe
       codec_probe decode h264|hevc|vp9|av1|prores WIDTH HEIGHT nv12|p010|native INPUT [OUTPUT.yuv]
       codec_probe encode h264|hevc|prores WIDTH HEIGHT nv12|p010 INPUT.yuv OUTPUT
h264 and hevc input is Annex B with access unit delimiters, vp9 and av1 input is IVF,
prores input is frames back to back. p010 implies 10 bit.";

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
        let backend = backend();
        match args {
            [] => {
                probe(&*backend);
                Ok(())
            }
            ["decode", codec, width, height, delivery, input, output @ ..] if output.len() <= 1 => {
                let config = VideoDecoderConfig {
                    codec: parse_codec(codec)?,
                    width: number(width)?,
                    height: number(height)?,
                    bit_depth: if *delivery == "p010" { 10 } else { 8 },
                    output: match *delivery {
                        "native" => OutputPreference::Native,
                        other => OutputPreference::Cpu(pixel_format(other)?),
                    },
                    ..Default::default()
                };
                decode(&*backend, config, input, output.first().copied())
            }
            ["encode", codec, width, height, format, input, output] => {
                let format = pixel_format(format)?;
                let config = VideoEncoderConfig {
                    codec: parse_codec(codec)?,
                    width: number(width)?,
                    height: number(height)?,
                    frame_rate_num: 30,
                    frame_rate_den: 1,
                    bitrate_bps: number(width)?
                        .saturating_mul(number(height)?)
                        .saturating_mul(6),
                    bit_depth: if format == PixelFormat::P010 { 10 } else { 8 },
                    ..Default::default()
                };
                encode(&*backend, config, format, input, output)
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
            _ => Err(Failure::Usage),
        }
    }

    fn parse_codec(text: &str) -> Result<Codec, Failure> {
        match text {
            "h264" => Ok(Codec::H264),
            "hevc" => Ok(Codec::Hevc),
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

    fn encode(
        backend: &dyn Backend,
        config: VideoEncoderConfig,
        format: PixelFormat,
        input: &str,
        output: &str,
    ) -> Result<(), Failure> {
        let (width, height) = (config.width, config.height);
        let raw = std::fs::read(input)?;
        let sample = if format == PixelFormat::P010 { 2 } else { 1 };
        let stride = width as usize * sample;
        let luma = stride * height as usize;
        let size = luma + width.div_ceil(2) as usize * 2 * sample * height.div_ceil(2) as usize;
        let mut encoder = backend.open_video_encoder(config)?;
        let mut file = std::fs::File::create(output)?;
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
                            stride,
                        }],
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

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    cli::main();
}

#[cfg(target_arch = "wasm32")]
fn main() {}
