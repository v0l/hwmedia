#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use hwmedia::{
        Backend, Chunk, Codec, Event, FrameData, ImageData, ImageDecoderConfig, ImageEncoderConfig,
        Instance, OutputPreference, PixelFormat, Plane,
    };

    fn run<I, O>(
        instance: &mut dyn Instance<Input = I, Output = O>,
        input: I,
    ) -> Result<O, Box<dyn std::error::Error>> {
        instance
            .submit(input)
            .map_err(|_| "the input was refused")?;
        match instance.poll() {
            Some(Event::Output(output)) => Ok(output),
            Some(Event::Error(e)) => Err(e.into()),
            _ => Err("no output".into()),
        }
    }

    let backend = hwmedia::VaapiBackend::probe();
    println!("{}", backend.status());
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        [] => print!("{}", backend.capabilities().table()),
        ["decode", input, output] => {
            let mut decoder = backend.open_image_decoder(ImageDecoderConfig {
                codec: Codec::Jpeg,
                output: OutputPreference::Cpu(PixelFormat::Rgba8),
                allow_not_hardware: false,
            })?;
            let image = run(decoder.as_mut(), Chunk::new(std::fs::read(input)?, 0, true))?;
            let FrameData::Cpu { planes, .. } = &image.data else {
                return Err("not a CPU image".into());
            };
            std::fs::write(output, &planes[0].data)?;
            println!("decoded {}x{} rgba8", image.width, image.height);
        }
        ["encode", width, height, quality, input, output] => {
            let (width, height): (u32, u32) = (width.parse()?, height.parse()?);
            let mut encoder = backend.open_image_encoder(ImageEncoderConfig {
                codec: Codec::Jpeg,
                width,
                height,
                quality: quality.parse()?,
                allow_not_hardware: false,
            })?;
            let image = ImageData {
                width,
                height,
                color: Default::default(),
                data: FrameData::Cpu {
                    format: PixelFormat::Rgba8,
                    planes: vec![Plane {
                        data: std::fs::read(input)?,
                        stride: width as usize * 4,
                    }],
                },
            };
            let chunk = run(encoder.as_mut(), image)?;
            std::fs::write(output, &chunk.data)?;
            println!("encoded {width}x{height} to {} bytes", chunk.data.len());
        }
        _ => {
            return Err(
                "usage: linux_probe [decode IN.jpg OUT.rgba | encode W H QUALITY IN.rgba OUT.jpg]"
                    .into(),
            )
        }
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {}
