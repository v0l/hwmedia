use std::ffi::c_void;

use crate::{
    Capabilities, Chunk, Codec, CodecCaps, Direction, Error, FrameData, ImageData, ImageDecoder,
    ImageDecoderConfig, ImageEncoder, ImageEncoderConfig, Implementation, Layer, Media,
    OutputPreference, PixelFormat, Plane, Primaries, Result,
};

use crate::android::convert::{nv12_color, nv12_to_rgba_in, premultiply, rgba_color, rgba_to_nv12};
use crate::android::ffi::{api, BitmapInfo};
use crate::android::pipeline::Pipeline;

const QUEUE: usize = 4;
const BITMAP_RGBA_8888: i32 = 1;
const DATASPACE_SRGB: i32 = 142_671_872;
const COMPRESS_JPEG: i32 = 0;
const COMPRESS_PNG: i32 = 1;

pub(crate) fn capabilities(into: &mut Capabilities) {
    let a = api();
    if a.image_create.is_some() && a.image_decode.is_some() {
        for codec in [Codec::Jpeg, Codec::Png, Codec::Webp] {
            into.entries.push(CodecCaps::new(
                Media::Image,
                Direction::Decode,
                codec,
                Implementation::NotHardware,
            ));
        }
    }
    if a.bitmap_compress.is_some() {
        for codec in [Codec::Jpeg, Codec::Png] {
            into.entries.push(CodecCaps::new(
                Media::Image,
                Direction::Encode,
                codec,
                Implementation::NotHardware,
            ));
        }
    }
}

pub(crate) fn open_decoder(config: ImageDecoderConfig) -> Result<Box<ImageDecoder>> {
    let format = match config.output {
        OutputPreference::Any | OutputPreference::Cpu(PixelFormat::Rgba8) => PixelFormat::Rgba8,
        OutputPreference::Cpu(PixelFormat::Nv12) => PixelFormat::Nv12,
        other => {
            return Err(Error::unsupported(
                Layer::Backend,
                format!("the NDK image decoder cannot output {other:?}"),
            ))
        }
    };
    Ok(Box::new(Pipeline::new(QUEUE, move |chunk: Chunk| {
        decode(&chunk.data, format)
    })))
}

pub(crate) fn open_encoder(config: ImageEncoderConfig) -> Result<Box<ImageEncoder>> {
    let format = match config.codec {
        Codec::Jpeg => COMPRESS_JPEG,
        Codec::Png => COMPRESS_PNG,
        ref other => {
            return Err(Error::unsupported(
                Layer::Backend,
                format!("no NDK image encoder for {other}"),
            ))
        }
    };
    Ok(Box::new(Pipeline::new(QUEUE, move |image: ImageData| {
        encode(&image, format, &config)
    })))
}

fn failure(what: &str, code: i32) -> Error {
    Error::platform(i64::from(code), format!("{what} failed with {code}"))
}

struct Decoder(*mut c_void);

impl Drop for Decoder {
    fn drop(&mut self) {
        if let Some(delete) = api().image_delete {
            unsafe { delete(self.0) };
        }
    }
}

pub(crate) fn decode(bytes: &[u8], format: PixelFormat) -> Result<ImageData> {
    let a = api();
    let (Some(create), Some(header), Some(width_of), Some(height_of)) = (
        a.image_create,
        a.image_header,
        a.image_width,
        a.image_height,
    ) else {
        return Err(Error::unsupported(
            Layer::Os,
            "the NDK image decoder needs API 30",
        ));
    };
    let (Some(set_format), Some(min_stride), Some(decode_image), Some(set_unpremul)) = (
        a.image_set_format,
        a.image_min_stride,
        a.image_decode,
        a.image_set_unpremul,
    ) else {
        return Err(Error::unsupported(
            Layer::Os,
            "the NDK image decoder needs API 30",
        ));
    };
    let mut raw: *mut c_void = std::ptr::null_mut();
    let code = unsafe { create(bytes.as_ptr().cast(), bytes.len(), &mut raw) };
    if code != 0 || raw.is_null() {
        return Err(failure("AImageDecoder_createFromBuffer", code));
    }
    let decoder = Decoder(raw);
    let info = unsafe { header(decoder.0) };
    let (width, height) = unsafe { (width_of(info), height_of(info)) };
    if width <= 0 || height <= 0 {
        return Err(Error::platform(0, "the image is empty"));
    }
    let code = unsafe { set_format(decoder.0, BITMAP_RGBA_8888) };
    if code != 0 {
        return Err(failure("AImageDecoder_setAndroidBitmapFormat", code));
    }
    let code = unsafe { set_unpremul(decoder.0, true) };
    if code != 0 {
        return Err(failure("AImageDecoder_setUnpremultipliedRequired", code));
    }
    let stride = unsafe { min_stride(decoder.0) };
    let mut rgba = vec![0u8; stride * height as usize];
    let code = unsafe { decode_image(decoder.0, rgba.as_mut_ptr().cast(), stride, rgba.len()) };
    if code != 0 {
        return Err(failure("AImageDecoder_decodeImage", code));
    }
    let (width, height) = (width as usize, height as usize);
    let (color, data) = match format {
        PixelFormat::Nv12 => {
            let (y, uv) = rgba_to_nv12(width, height, &rgba, stride);
            (
                nv12_color(Primaries::Bt709),
                FrameData::Cpu {
                    format,
                    planes: vec![y, uv],
                },
            )
        }
        _ => (
            rgba_color(Primaries::Bt709),
            FrameData::Cpu {
                format: PixelFormat::Rgba8,
                planes: vec![Plane { data: rgba, stride }],
            },
        ),
    };
    Ok(ImageData {
        width: width as u32,
        height: height as u32,
        color,
        data,
    })
}

fn rgba_of(image: &ImageData) -> Result<Vec<u8>> {
    let FrameData::Cpu { format, planes } = &image.data else {
        return Err(Error::unsupported(
            Layer::Backend,
            "the image encoder takes CPU images",
        ));
    };
    let (w, h) = (image.width as usize, image.height as usize);
    match (format, planes.as_slice()) {
        (PixelFormat::Rgba8, [p]) => {
            let mut out = Vec::with_capacity(w * h * 4);
            for row in 0..h {
                let from = row * p.stride;
                let line = p
                    .data
                    .get(from..from + w * 4)
                    .ok_or_else(|| Error::invalid_config("image plane is too small"))?;
                out.extend_from_slice(line);
            }
            Ok(out)
        }
        (PixelFormat::Nv12, [y, uv]) => Ok(nv12_to_rgba_in(image.color, w, h, y, uv)),
        _ => Err(Error::unsupported(
            Layer::Backend,
            "the image encoder takes Rgba8 or Nv12",
        )),
    }
}

unsafe extern "C" fn write_chunk(context: *mut c_void, data: *const c_void, size: usize) -> bool {
    let out = &mut *(context as *mut Vec<u8>);
    out.extend_from_slice(std::slice::from_raw_parts(data.cast::<u8>(), size));
    true
}

pub(crate) fn encode(image: &ImageData, format: i32, config: &ImageEncoderConfig) -> Result<Chunk> {
    let Some(compress) = api().bitmap_compress else {
        return Err(Error::unsupported(
            Layer::Os,
            "AndroidBitmap_compress needs API 30",
        ));
    };
    if image.width != config.width || image.height != config.height {
        return Err(Error::invalid_config(
            "the image size differs from the encoder size",
        ));
    }
    let mut rgba = rgba_of(image)?;
    premultiply(&mut rgba);
    let info = BitmapInfo {
        width: image.width,
        height: image.height,
        stride: image.width * 4,
        format: BITMAP_RGBA_8888,
        flags: 0,
    };
    let quality = i32::from(config.quality.clamp(1, 100));
    let mut out: Vec<u8> = Vec::new();
    let code = unsafe {
        compress(
            &info,
            DATASPACE_SRGB,
            rgba.as_ptr().cast(),
            format,
            quality,
            (&mut out as *mut Vec<u8>).cast(),
            write_chunk,
        )
    };
    if code != 0 {
        return Err(failure("AndroidBitmap_compress", code));
    }
    Ok(Chunk::new(out, 0, true))
}
