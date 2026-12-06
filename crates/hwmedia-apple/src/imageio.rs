#![cfg(any(target_os = "macos", target_os = "ios"))]

use std::ffi::c_void;
use std::sync::Arc;

use hwmedia_core::{
    Backend, Capabilities, Chunk, Error, FrameData, ImageData, ImageDecoder, ImageDecoderConfig,
    ImageEncoder, ImageEncoderConfig, Layer, Media, OutputPreference, PixelFormat, Plane,
    Primaries, Result,
};

use crate::convert::{
    nv12_color, nv12_to_rgba, premultiply, rgba_color, rgba_to_nv12, unpremultiply,
};
use crate::ffi::*;
use crate::pipeline::Pipeline;
use crate::probe::{capabilities_from, uti_for, Probe};

const QUEUE: usize = 4;

pub fn run_probe() -> Probe {
    let source_types = unsafe { Cf::new(CGImageSourceCopyTypeIdentifiers()) }
        .map(|a| strings_from(a.raw()))
        .unwrap_or_default();
    let destination_types = unsafe { Cf::new(CGImageDestinationCopyTypeIdentifiers()) }
        .map(|a| strings_from(a.raw()))
        .unwrap_or_default();
    Probe {
        source_types,
        destination_types,
        hevc_hardware_decode: unsafe { VTIsHardwareDecodeSupported(HEVC) } != 0,
        hevc_hardware_encode: hevc_hardware_encoder(),
    }
}

#[cfg(target_os = "macos")]
fn hevc_hardware_encoder() -> bool {
    unsafe {
        let mut list: CFTypeRef = std::ptr::null();
        if VTCopyVideoEncoderList(std::ptr::null(), &mut list) != 0 {
            return false;
        }
        let Some(list) = Cf::new(list) else {
            return false;
        };
        for i in 0..CFArrayGetCount(list.raw()) {
            let entry = CFArrayGetValueAtIndex(list.raw(), i);
            let codec = CFDictionaryGetValue(entry, kVTVideoEncoderList_CodecType);
            let hardware = CFDictionaryGetValue(entry, kVTVideoEncoderList_IsHardwareAccelerated);
            if codec.is_null() || hardware.is_null() {
                continue;
            }
            let mut value: i32 = 0;
            CFNumberGetValue(codec, NUMBER_SINT32, &mut value as *mut i32 as *mut c_void);
            if value as u32 == HEVC && CFBooleanGetValue(hardware) != 0 {
                return true;
            }
        }
        false
    }
}

#[cfg(target_os = "ios")]
fn hevc_hardware_encoder() -> bool {
    false
}

pub struct AppleBackend {
    probe: Probe,
    caps: Capabilities,
}

impl AppleBackend {
    pub fn new() -> Self {
        Self::from_probe(run_probe())
    }

    pub fn from_probe(probe: Probe) -> Self {
        let caps = capabilities_from("apple", &probe);
        Self { probe, caps }
    }

    pub fn probe(&self) -> &Probe {
        &self.probe
    }
}

impl Default for AppleBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl Backend for AppleBackend {
    fn name(&self) -> &str {
        "apple"
    }

    fn capabilities(&self) -> Capabilities {
        self.caps.clone()
    }

    fn open_image_decoder(&self, config: ImageDecoderConfig) -> Result<Box<ImageDecoder>> {
        self.caps
            .check(Media::Image, hwmedia_core::Direction::Decode, &config)?;
        let format = match config.output {
            OutputPreference::Any | OutputPreference::Cpu(PixelFormat::Rgba8) => PixelFormat::Rgba8,
            OutputPreference::Cpu(PixelFormat::Nv12) => PixelFormat::Nv12,
            other => {
                return Err(Error::unsupported(
                    Layer::Backend,
                    format!("ImageIO decode cannot output {other:?}"),
                ))
            }
        };
        Ok(Box::new(Pipeline::new(QUEUE, move |chunk: Chunk| {
            decode(&chunk.data, format)
        })))
    }

    fn open_image_encoder(&self, config: ImageEncoderConfig) -> Result<Box<ImageEncoder>> {
        self.caps
            .check(Media::Image, hwmedia_core::Direction::Encode, &config)?;
        let uti = uti_for(&config.codec).ok_or_else(|| {
            Error::unsupported(
                Layer::Backend,
                format!("no ImageIO type for {}", config.codec),
            )
        })?;
        Ok(Box::new(Pipeline::new(QUEUE, move |image: ImageData| {
            encode(&image, uti, &config)
        })))
    }
}

pub fn backend() -> Arc<dyn Backend> {
    Arc::new(AppleBackend::new())
}

fn platform(what: &str) -> Error {
    Error::platform(-1, format!("ImageIO: {what}"))
}

fn named_space(p3: bool) -> Result<Cf> {
    unsafe {
        let name = if p3 {
            kCGColorSpaceDisplayP3
        } else {
            kCGColorSpaceSRGB
        };
        Cf::new(CGColorSpaceCreateWithName(name)).ok_or_else(|| platform("colour space"))
    }
}

fn source_is_p3(image: &Cf) -> bool {
    unsafe {
        let space = CGImageGetColorSpace(image.raw());
        if space.is_null() {
            return false;
        }
        let Some(name) = Cf::new(CGColorSpaceCopyName(space)) else {
            return false;
        };
        string_from(name.raw()) == string_from(kCGColorSpaceDisplayP3)
    }
}

fn bitmap_context(data: *mut c_void, width: usize, height: usize, space: &Cf) -> Result<Cf> {
    unsafe {
        Cf::new(CGBitmapContextCreate(
            data,
            width,
            height,
            8,
            width * 4,
            space.raw(),
            ALPHA_PREMULTIPLIED_LAST,
        ))
        .ok_or_else(|| platform("bitmap context"))
    }
}

pub fn decode(bytes: &[u8], format: PixelFormat) -> Result<ImageData> {
    let data = cf_data(bytes).ok_or_else(|| platform("data"))?;
    let source = unsafe { Cf::new(CGImageSourceCreateWithData(data.raw(), std::ptr::null())) }
        .ok_or_else(|| platform("the data is not an image"))?;
    if unsafe { CGImageSourceGetCount(source.raw()) } == 0 {
        return Err(platform("the image has no frames"));
    }
    let image = unsafe {
        Cf::new(CGImageSourceCreateImageAtIndex(
            source.raw(),
            0,
            std::ptr::null(),
        ))
    }
    .ok_or_else(|| platform("the image could not be decoded"))?;
    let (width, height) = unsafe { (CGImageGetWidth(image.raw()), CGImageGetHeight(image.raw())) };
    if width == 0 || height == 0 {
        return Err(platform("the image is empty"));
    }
    let p3 = source_is_p3(&image);
    let primaries = if p3 {
        Primaries::DisplayP3
    } else {
        Primaries::Bt709
    };
    let space = named_space(p3)?;
    let mut rgba = vec![0u8; width * height * 4];
    let context = bitmap_context(rgba.as_mut_ptr() as *mut c_void, width, height, &space)?;
    unsafe {
        CGContextDrawImage(
            context.raw(),
            CGRect {
                x: 0.0,
                y: 0.0,
                width: width as f64,
                height: height as f64,
            },
            image.raw(),
        );
    }
    drop(context);
    unpremultiply(&mut rgba);
    let (color, data) = match format {
        PixelFormat::Nv12 => {
            let (y, uv) = rgba_to_nv12(width, height, &rgba, width * 4);
            (
                nv12_color(primaries),
                FrameData::Cpu {
                    format,
                    planes: vec![y, uv],
                },
            )
        }
        _ => (
            rgba_color(primaries),
            FrameData::Cpu {
                format: PixelFormat::Rgba8,
                planes: vec![Plane {
                    data: rgba,
                    stride: width * 4,
                }],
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
    let (w, h) = (image.width as usize, image.height as usize);
    match &image.data {
        FrameData::Cpu {
            format: PixelFormat::Rgba8,
            planes,
        } if planes.len() == 1 => {
            let plane = &planes[0];
            let mut out = Vec::with_capacity(w * h * 4);
            for row in 0..h {
                out.extend_from_slice(&plane.data[row * plane.stride..row * plane.stride + w * 4]);
            }
            Ok(out)
        }
        FrameData::Cpu {
            format: PixelFormat::Nv12,
            planes,
        } if planes.len() == 2 => Ok(nv12_to_rgba(w, h, &planes[0], &planes[1])),
        _ => Err(Error::unsupported(
            Layer::Backend,
            "ImageIO encode takes Rgba8 or Nv12 CPU images",
        )),
    }
}

pub fn encode(image: &ImageData, uti: &str, config: &ImageEncoderConfig) -> Result<Chunk> {
    if image.width != config.width || image.height != config.height {
        return Err(Error::invalid_config(format!(
            "image is {}x{} but the encoder was opened for {}x{}",
            image.width, image.height, config.width, config.height
        )));
    }
    let (w, h) = (image.width as usize, image.height as usize);
    let mut rgba = rgba_of(image)?;
    premultiply(&mut rgba);
    let p3 = image.color.primaries == Primaries::DisplayP3;
    let space = named_space(p3)?;
    let context = bitmap_context(rgba.as_mut_ptr() as *mut c_void, w, h, &space)?;
    let cg_image = unsafe { Cf::new(CGBitmapContextCreateImage(context.raw())) }
        .ok_or_else(|| platform("image from pixels"))?;
    let out = unsafe { Cf::new(CFDataCreateMutable(std::ptr::null(), 0)) }
        .ok_or_else(|| platform("output data"))?;
    let uti = cf_string(uti).ok_or_else(|| platform("type string"))?;
    let destination = unsafe {
        Cf::new(CGImageDestinationCreateWithData(
            out.raw(),
            uti.raw(),
            1,
            std::ptr::null(),
        ))
    }
    .ok_or_else(|| Error::unsupported(Layer::Os, "ImageIO has no encoder for this type"))?;
    let properties = quality_properties(config.quality);
    unsafe {
        CGImageDestinationAddImage(
            destination.raw(),
            cg_image.raw(),
            properties.as_ref().map_or(std::ptr::null(), |p| p.raw()),
        );
        if CGImageDestinationFinalize(destination.raw()) == 0 {
            return Err(platform("the encoder failed to finish"));
        }
    }
    drop(context);
    drop(rgba);
    Ok(Chunk::new(data_bytes(&out), 0, true))
}

fn quality_properties(quality: u8) -> Option<Cf> {
    if quality == 0 {
        return None;
    }
    let value = f64::from(quality.min(100)) / 100.0;
    unsafe {
        let number = Cf::new(CFNumberCreate(
            std::ptr::null(),
            NUMBER_DOUBLE,
            &value as *const f64 as *const c_void,
        ))?;
        let keys = [kCGImageDestinationLossyCompressionQuality];
        let values = [number.raw()];
        Cf::new(CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        ))
    }
}
