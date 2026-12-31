use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::Mutex;

use crate::jfif::{jfif_color, jfif_nv12, jfif_rgba};
use crate::parse::jpeg::{self, Sampling};
use crate::{
    Chunk, Error, ErrorKind, FrameData, ImageData, ImageEncoderConfig, PixelFormat, Plane,
    Primaries, Result,
};
use objc2_core_foundation::CFRetained;
use objc2_core_media::{kCMVideoCodecType_JPEG, CMSampleBuffer, CMTime};
use objc2_core_video::{kCVPixelFormatType_420YpCbCr8BiPlanarFullRange, CVImageBuffer};
use objc2_video_toolbox::{
    kVTCompressionPropertyKey_Quality, VTDecodeFrameFlags, VTDecodeInfoFlags,
    VTDecompressionOutputCallbackRecord, VTEncodeInfoFlags, VTSessionSetProperty,
};

use crate::apple::cf::{check, float, invalid_time, os_error, time_us, Status};
use crate::apple::convert::rgba_color;
use crate::apple::decoder;
use crate::apple::encoder::sample_bytes;
use crate::apple::frames::{self, PixelBuffer};
use crate::apple::imageio::{colour_space_of, icc_profile};
use crate::apple::probe::create_encoder_session;

const ICC_TAG: &[u8] = b"ICC_PROFILE\0";

type Slot<T> = Mutex<Option<(Status, Option<T>)>>;

fn refused(why: impl std::fmt::Display) -> Error {
    Error::no_hardware(format!("the JPEG hardware cannot take this image: {why}"))
}

fn refusal_of(error: Error) -> Error {
    match error.kind {
        ErrorKind::Unsupported | ErrorKind::Platform(_) => refused(error),
        _ => error,
    }
}

fn take<T>(slot: Slot<T>, what: &str) -> Result<T> {
    let (status, value) = slot
        .into_inner()
        .unwrap()
        .ok_or_else(|| Error::invalid_state(format!("{what} gave no result")))?;
    check(what, status)?;
    value.ok_or_else(|| Error::invalid_state(format!("{what} gave no output")))
}

unsafe extern "C-unwind" fn on_picture(
    refcon: *mut c_void,
    _: *mut c_void,
    status: Status,
    _: VTDecodeInfoFlags,
    image: *mut CVImageBuffer,
    _: CMTime,
    _: CMTime,
) {
    let slot = unsafe { &*(refcon as *const Slot<PixelBuffer>) };
    let picture = NonNull::new(image).map(|raw| PixelBuffer(unsafe { CFRetained::retain(raw) }));
    *slot.lock().unwrap() = Some((status, picture));
}

unsafe extern "C-unwind" fn on_jpeg(
    refcon: *mut c_void,
    _: *mut c_void,
    status: Status,
    _: VTEncodeInfoFlags,
    sample: *mut CMSampleBuffer,
) {
    let slot = unsafe { &*(refcon as *const Slot<Result<Vec<u8>>>) };
    let bytes = NonNull::new(sample).map(|raw| sample_bytes(unsafe { raw.as_ref() }));
    *slot.lock().unwrap() = Some((status, bytes));
}

fn primaries_of(data: &[u8], header: &[u8]) -> Result<Primaries> {
    if !header.windows(ICC_TAG.len()).any(|w| w == ICC_TAG) {
        return Ok(Primaries::Bt709);
    }
    colour_space_of(data)?.ok_or_else(|| refused("its ICC profile is neither sRGB nor Display P3"))
}

pub(crate) fn decode(data: &[u8], format: PixelFormat) -> Result<ImageData> {
    let picture = jpeg::parse(data).map_err(|e| match e.kind {
        ErrorKind::Unsupported => refused(e),
        _ => e,
    })?;
    let keeps_chroma = matches!(
        (picture.sampling, format),
        (Sampling::Gray | Sampling::Yuv420, _)
            | (Sampling::Yuv422 | Sampling::Yuv444, PixelFormat::Nv12)
    );
    if !keeps_chroma {
        return Err(refused(format!(
            "{:?} chroma would be lost in {format:?} output",
            picture.sampling
        )));
    }
    let header = &data[..data.len() - picture.scan.len()];
    let primaries = primaries_of(data, header)?;
    let (width, height) = (picture.width, picture.height);
    let buffer = decode_picture(data, width, height).map_err(refusal_of)?;
    let mut planes = frames::read_planes(&buffer.0)?;
    let color = if format == PixelFormat::Nv12 {
        jfif_color(primaries)
    } else {
        let [y, uv] = planes.as_slice() else {
            return Err(Error::invalid_state("the JPEG decoder gave no NV12 planes"));
        };
        planes = vec![jfif_rgba(width, height, y, uv)?];
        rgba_color(primaries)
    };
    Ok(ImageData {
        width,
        height,
        color,
        data: FrameData::Cpu { format, planes },
    })
}

fn decode_picture(data: &[u8], width: u32, height: u32) -> Result<PixelBuffer> {
    let description = decoder::describe_plain_video(&crate::Codec::Jpeg, width, height, None)?;
    let slot: Slot<PixelBuffer> = Mutex::new(None);
    let record = VTDecompressionOutputCallbackRecord {
        decompressionOutputCallback: Some(on_picture),
        decompressionOutputRefCon: &slot as *const _ as *mut c_void,
    };
    let code = kCVPixelFormatType_420YpCbCr8BiPlanarFullRange;
    let session = decoder::create_session(&description, record, Some(code), false)?;
    let sample =
        decoder::sample_buffer(&description, data, time_us(0), invalid_time(), time_us(0))?;
    let mut info = VTDecodeInfoFlags(0);
    let status =
        unsafe { session.decode_frame(&sample, VTDecodeFrameFlags(0), ptr::null_mut(), &mut info) };
    unsafe {
        let _ = session.wait_for_asynchronous_frames();
        session.invalidate();
    }
    check("VTDecompressionSessionDecodeFrame", status)?;
    take(slot, "JPEG decode")
}

pub(crate) fn encode(image: &ImageData, config: &ImageEncoderConfig) -> Result<Chunk> {
    let (y, uv) = jfif_nv12(image)?;
    let width = image.width as usize;
    let planes = [
        Plane {
            data: y,
            stride: width,
        },
        Plane {
            data: uv,
            stride: width.div_ceil(2) * 2,
        },
    ];
    let code = kCVPixelFormatType_420YpCbCr8BiPlanarFullRange;
    let buffer = frames::new_pixel_buffer(image.width, image.height, code).map_err(refusal_of)?;
    frames::fill_from_cpu(&buffer, PixelFormat::Nv12, &planes)?;
    let mut jpeg = encode_picture(&buffer, config).map_err(refusal_of)?;
    if image.color.primaries == Primaries::DisplayP3 {
        insert_icc(&mut jpeg, &icc_profile(true)?)?;
    }
    Ok(Chunk::new(jpeg, 0, true))
}

fn encode_picture(buffer: &PixelBuffer, config: &ImageEncoderConfig) -> Result<Vec<u8>> {
    let slot: Slot<Result<Vec<u8>>> = Mutex::new(None);
    let session = create_encoder_session(
        kCMVideoCodecType_JPEG,
        config.width,
        config.height,
        false,
        Some((on_jpeg, &slot as *const _ as *mut c_void)),
        None,
    )?;
    if config.quality != 0 {
        let quality = float(f64::from(config.quality.min(100)) / 100.0);
        let status = unsafe {
            VTSessionSetProperty(
                session.as_ref(),
                kVTCompressionPropertyKey_Quality,
                Some(quality.as_ref()),
            )
        };
        check("setting the JPEG quality", status)?;
    }
    let mut info = VTEncodeInfoFlags(0);
    let status = unsafe {
        session.encode_frame(
            &buffer.0,
            time_us(0),
            invalid_time(),
            None,
            ptr::null_mut(),
            &mut info,
        )
    };
    let completed = unsafe { session.complete_frames(invalid_time()) };
    unsafe { session.invalidate() };
    if status != 0 {
        return Err(os_error("VTCompressionSessionEncodeFrame", status));
    }
    check("VTCompressionSessionCompleteFrames", completed)?;
    take(slot, "JPEG encode")?
}

fn insert_icc(jpeg: &mut Vec<u8>, profile: &[u8]) -> Result<()> {
    let length = u16::try_from(2 + ICC_TAG.len() + 2 + profile.len())
        .map_err(|_| Error::invalid_state("the ICC profile does not fit one JPEG segment"))?;
    let mut segment = vec![0xff, 0xe2];
    segment.extend_from_slice(&length.to_be_bytes());
    segment.extend_from_slice(ICC_TAG);
    segment.extend_from_slice(&[1, 1]);
    segment.extend_from_slice(profile);
    jpeg.splice(2..2, segment);
    Ok(())
}
