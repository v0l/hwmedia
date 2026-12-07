use super::*;
use crate::{
    ImageData, ImageDecoderConfig, ImageEncoderConfig, Matrix, OutputPreference, Primaries, Range,
    Transfer,
};

pub struct ImageSubject {
    pub name: String,
    pub factory: Box<dyn Fn() -> Arc<dyn Backend>>,
    pub codec: Codec,
    pub allow_not_hardware: bool,
    pub verify_pixels: bool,
    pub unsupported_codec: Codec,
}

const IMAGE_SIZE: u32 = 32;

pub fn gradient_rgba(width: u32, height: u32) -> ImageData {
    let mut data = Vec::new();
    for y in 0..height {
        for x in 0..width {
            data.extend_from_slice(&[
                (x * 255 / width.max(1)) as u8,
                (y * 255 / height.max(1)) as u8,
                128,
                255,
            ]);
        }
    }
    ImageData {
        width,
        height,
        color: ColorSpace::default(),
        data: FrameData::Cpu {
            format: PixelFormat::Rgba8,
            planes: vec![Plane {
                data,
                stride: width as usize * 4,
            }],
        },
    }
}

fn encoder_config(subject: &ImageSubject) -> ImageEncoderConfig {
    ImageEncoderConfig {
        codec: subject.codec.clone(),
        width: IMAGE_SIZE,
        height: IMAGE_SIZE,
        quality: 90,
        allow_not_hardware: subject.allow_not_hardware,
    }
}

fn decoder_config(subject: &ImageSubject, output: OutputPreference) -> ImageDecoderConfig {
    ImageDecoderConfig {
        codec: subject.codec.clone(),
        output,
        allow_not_hardware: subject.allow_not_hardware,
    }
}

fn drain_one<I, O>(inst: &mut dyn Instance<Input = I, Output = O>) -> Result<O, String> {
    for _ in 0..PUMP_LIMIT {
        match inst.poll() {
            Some(Event::Output(o)) => return Ok(o),
            Some(Event::Error(e)) => return Err(format!("error event: {e}")),
            Some(_) => {}
            None => std::thread::sleep(POLL_WAIT),
        }
    }
    Err("no output arrived".into())
}

fn encode_sample(subject: &ImageSubject) -> Result<Chunk, String> {
    let backend = (subject.factory)();
    let mut encoder = backend
        .open_image_encoder(encoder_config(subject))
        .map_err(|e| format!("open encoder: {e}"))?;
    encoder
        .submit(gradient_rgba(IMAGE_SIZE, IMAGE_SIZE))
        .map_err(|_| "encoder refused the image".to_string())?;
    let chunk = drain_one(encoder.as_mut())?;
    check(!chunk.data.is_empty(), "encoder produced no bytes")?;
    Ok(chunk)
}

fn decode_with(
    subject: &ImageSubject,
    chunk: Chunk,
    output: OutputPreference,
) -> Result<ImageData, String> {
    let backend = (subject.factory)();
    let mut decoder = backend
        .open_image_decoder(decoder_config(subject, output))
        .map_err(|e| format!("open decoder: {e}"))?;
    decoder
        .submit(chunk)
        .map_err(|_| "decoder refused the chunk".to_string())?;
    drain_one(decoder.as_mut())
}

fn round_trip(subject: &ImageSubject) -> Check {
    let chunk = encode_sample(subject)?;
    let image = decode_with(subject, chunk, OutputPreference::Cpu(PixelFormat::Rgba8))?;
    if !subject.verify_pixels {
        return Ok(());
    }
    check(
        image.width == IMAGE_SIZE && image.height == IMAGE_SIZE,
        format!("decoded size is {}x{}", image.width, image.height),
    )?;
    let FrameData::Cpu { format, planes } = &image.data else {
        return Err("decoder returned a native frame for a CPU request".into());
    };
    check(
        *format == PixelFormat::Rgba8,
        "decoder did not return Rgba8",
    )?;
    let source = gradient_rgba(IMAGE_SIZE, IMAGE_SIZE);
    let FrameData::Cpu { planes: want, .. } = &source.data else {
        unreachable!()
    };
    let mut worst = 0i32;
    for row in 0..IMAGE_SIZE as usize {
        for col in 0..IMAGE_SIZE as usize * 4 {
            let a = planes[0].data[row * planes[0].stride + col] as i32;
            let b = want[0].data[row * want[0].stride + col] as i32;
            worst = worst.max((a - b).abs());
        }
    }
    check(worst <= 24, format!("pixels differ by up to {worst}"))
}

fn nv12_output(subject: &ImageSubject) -> Check {
    let chunk = encode_sample(subject)?;
    let image = decode_with(subject, chunk, OutputPreference::Cpu(PixelFormat::Nv12))?;
    if !subject.verify_pixels {
        return Ok(());
    }
    let FrameData::Cpu { format, planes } = &image.data else {
        return Err("decoder returned a native frame for a CPU request".into());
    };
    check(*format == PixelFormat::Nv12, "decoder did not return Nv12")?;
    check(planes.len() == 2, "Nv12 needs two planes")?;
    check(
        planes[0].data.len() >= (IMAGE_SIZE * IMAGE_SIZE) as usize,
        "luma plane is too small",
    )?;
    check(
        image.color.matrix != Matrix::Unspecified && image.color.range != Range::Unspecified,
        "Nv12 output did not name its matrix and range",
    )
}

fn colour_space_is_named(subject: &ImageSubject) -> Check {
    let chunk = encode_sample(subject)?;
    let image = decode_with(subject, chunk, OutputPreference::Cpu(PixelFormat::Rgba8))?;
    if !subject.verify_pixels {
        return Ok(());
    }
    check(
        image.color.primaries != Primaries::Unspecified
            && image.color.transfer != Transfer::Unspecified,
        "decoded image has no primaries or transfer",
    )
}

fn not_hardware_is_refused(subject: &ImageSubject) -> Check {
    let backend = (subject.factory)();
    let caps = backend.capabilities();
    let entries = caps.find(
        crate::Media::Image,
        crate::Direction::Decode,
        &subject.codec,
    );
    if entries
        .iter()
        .any(|e| e.implementation == crate::Implementation::Hardware)
    {
        return Ok(());
    }
    let mut config = decoder_config(subject, OutputPreference::Any);
    config.allow_not_hardware = false;
    match backend.open_image_decoder(config) {
        Err(e) if e.kind == ErrorKind::NoHardware => Ok(()),
        Err(e) => Err(format!("wrong refusal {e}")),
        Ok(_) => Err("a non hardware decoder opened without allow_not_hardware".into()),
    }
}

fn unsupported_is_refused(subject: &ImageSubject) -> Check {
    let backend = (subject.factory)();
    let config = ImageDecoderConfig {
        codec: subject.unsupported_codec.clone(),
        output: OutputPreference::Any,
        allow_not_hardware: true,
    };
    match backend.open_image_decoder(config) {
        Err(e) if e.kind == ErrorKind::Unsupported => {}
        Err(e) => return Err(format!("decoder: wrong refusal {e}")),
        Ok(_) => return Err("decoder: unsupported codec opened".into()),
    }
    let config = ImageEncoderConfig {
        codec: subject.unsupported_codec.clone(),
        width: IMAGE_SIZE,
        height: IMAGE_SIZE,
        quality: 90,
        allow_not_hardware: true,
    };
    match backend.open_image_encoder(config) {
        Err(e) if e.kind == ErrorKind::Unsupported => Ok(()),
        Err(e) => Err(format!("encoder: wrong refusal {e}")),
        Ok(_) => Err("encoder: unsupported codec opened".into()),
    }
}

fn garbage_is_an_error_event(subject: &ImageSubject) -> Check {
    if !subject.verify_pixels {
        return Ok(());
    }
    let backend = (subject.factory)();
    let mut decoder = backend
        .open_image_decoder(decoder_config(subject, OutputPreference::Any))
        .map_err(|e| format!("open decoder: {e}"))?;
    decoder
        .submit(Chunk::new(vec![1, 2, 3, 4, 5, 6, 7, 8], 0, true))
        .map_err(|_| "decoder refused the chunk".to_string())?;
    let mut saw_error = false;
    for _ in 0..PUMP_LIMIT {
        match decoder.poll() {
            Some(Event::Error(_)) => {
                saw_error = true;
                break;
            }
            Some(Event::Output(_)) => return Err("garbage decoded to an image".into()),
            Some(_) => {}
            None => std::thread::sleep(POLL_WAIT),
        }
    }
    check(saw_error, "garbage input gave no error event")?;
    check(
        matches!(
            decoder.submit(Chunk::new(vec![0; 4], 0, true)),
            Err(SubmitError::Failed(..))
        ),
        "a failed decoder accepted more input",
    )?;
    decoder.reset().map_err(|e| e.to_string())?;
    check(
        decoder.submit(Chunk::new(vec![0; 4], 0, true)).is_ok(),
        "reset did not clear the failed state",
    )
}

fn flush_and_close(subject: &ImageSubject) -> Check {
    let backend = (subject.factory)();
    let mut encoder = backend
        .open_image_encoder(encoder_config(subject))
        .map_err(|e| format!("open encoder: {e}"))?;
    let _ = encoder.submit(gradient_rgba(IMAGE_SIZE, IMAGE_SIZE));
    let id = encoder.flush().map_err(|e| e.to_string())?;
    let mut events = Vec::new();
    pump(
        encoder.as_mut(),
        &mut events,
        |e| matches!(e, Event::Flushed(got) if *got == id),
    )?;
    let at = flushed_at(&events, id).ok_or("flush id never arrived")?;
    check(
        events
            .iter()
            .enumerate()
            .all(|(i, e)| !matches!(e, Event::Output(_)) || i < at),
        "output crossed the flush barrier",
    )?;
    encoder.close();
    encoder.close();
    check(
        matches!(
            encoder.submit(gradient_rgba(IMAGE_SIZE, IMAGE_SIZE)),
            Err(SubmitError::Failed(e, _)) if e.kind == ErrorKind::InvalidState
        ),
        "submit after close was not InvalidState",
    )?;
    check(
        encoder.poll().is_none(),
        "poll after close returned an event",
    )
}

pub fn run_images(subject: &ImageSubject) -> Report {
    let results: Vec<(String, Check)> = vec![
        ("image_round_trip_rgba8".into(), round_trip(subject)),
        ("image_nv12_output".into(), nv12_output(subject)),
        (
            "image_colour_space_is_named".into(),
            colour_space_is_named(subject),
        ),
        (
            "image_not_hardware_is_refused".into(),
            not_hardware_is_refused(subject),
        ),
        (
            "image_unsupported_is_refused".into(),
            unsupported_is_refused(subject),
        ),
        (
            "image_garbage_is_an_error_event".into(),
            garbage_is_an_error_event(subject),
        ),
        ("image_flush_and_close".into(), flush_and_close(subject)),
    ];
    Report::new(results)
}
