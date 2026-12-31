use crate::{
    Chunk, Codec, CodecCaps, Direction, Error, Event, FrameData, ImageData, ImageDecoderConfig,
    ImageEncoderConfig, Implementation, Media, OutputPreference, PixelFormat, Plane,
};
use windows::core::{Interface, GUID, PWSTR};
use windows::Win32::Foundation::STG_E_INVALIDFUNCTION;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_ContainerFormatPng,
    GUID_WICPixelFormat32bppRGBA, IWICBitmapDecoderInfo, IWICBitmapEncoderInfo, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapEncoderNoCache, WICBitmapPaletteTypeCustom,
    WICComponentEnumerateDefault, WICDecodeMetadataCacheOnDemand, WICDecoder, WICEncoder,
};
use windows::Win32::System::Com::StructuredStorage::{IPropertyBag2, PROPBAG2};
use windows::Win32::System::Com::{
    CoCreateInstance, IEnumUnknown, IStream, CLSCTX_INPROC_SERVER, STATFLAG_NONAME, STATSTG,
    STREAM_SEEK_SET,
};
use windows::Win32::System::Variant::VT_R4;
use windows::Win32::UI::Shell::SHCreateMemStream;

use crate::windows::com::os;
use crate::windows::drive::{unsupported, Step};

fn factory() -> Result<IWICImagingFactory, Error> {
    crate::windows::com::init()?;
    unsafe {
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| os("WIC factory", e))
    }
}

fn mime_of_codec(codec: &Codec) -> Option<&'static str> {
    match codec {
        Codec::Jpeg => Some("image/jpeg"),
        Codec::Png => Some("image/png"),
        Codec::Heic => Some("image/heic"),
        Codec::Avif => Some("image/avif"),
        Codec::Webp => Some("image/webp"),
        _ => None,
    }
}

const IMAGE_CODECS: [Codec; 5] = [
    Codec::Jpeg,
    Codec::Png,
    Codec::Heic,
    Codec::Avif,
    Codec::Webp,
];

fn mime_types(read: impl Fn(&mut [u16], &mut u32) -> windows::core::Result<()>) -> String {
    let mut buffer = [0u16; 512];
    let mut len = 0u32;
    if read(&mut buffer, &mut len).is_err() {
        return String::new();
    }
    let end = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end]).to_lowercase()
}

fn enumerate_mimes(kind: windows::Win32::Graphics::Imaging::WICComponentType) -> Vec<String> {
    let Ok(factory) = factory() else {
        return Vec::new();
    };
    let Ok(list) = (unsafe {
        factory.CreateComponentEnumerator(kind.0 as u32, WICComponentEnumerateDefault.0 as u32)
    }) else {
        return Vec::new();
    };
    collect(&list, kind == WICDecoder)
}

fn collect(list: &IEnumUnknown, decoders: bool) -> Vec<String> {
    let mut out = Vec::new();
    loop {
        let mut item = [None];
        let mut fetched = 0u32;
        let hr = unsafe { list.Next(&mut item, Some(&mut fetched)) };
        if hr.is_err() || fetched == 0 {
            break;
        }
        let Some(unknown) = item[0].take() else {
            break;
        };
        let mimes = if decoders {
            unknown
                .cast::<IWICBitmapDecoderInfo>()
                .ok()
                .map(|i| mime_types(|b, n| unsafe { i.GetMimeTypes(b, n) }))
        } else {
            unknown
                .cast::<IWICBitmapEncoderInfo>()
                .ok()
                .map(|i| mime_types(|b, n| unsafe { i.GetMimeTypes(b, n) }))
        };
        if let Some(m) = mimes {
            out.push(m);
        }
    }
    out
}

fn canary(codec: &Codec) -> Option<&'static [u8]> {
    match codec {
        Codec::Webp => Some(include_bytes!("stills/flat.webp")),
        Codec::Avif => Some(include_bytes!("stills/flat.avif")),
        Codec::Heic => Some(include_bytes!("stills/flat.heic")),
        _ => None,
    }
}

pub(crate) fn entries() -> Vec<CodecCaps> {
    let factory = factory();
    offered(
        &enumerate_mimes(WICDecoder),
        &enumerate_mimes(WICEncoder),
        |data| {
            factory
                .as_ref()
                .is_ok_and(|f| decode_still(f, data).is_ok())
        },
    )
}

fn offered(
    decoders: &[String],
    encoders: &[String],
    decodes: impl Fn(&[u8]) -> bool,
) -> Vec<CodecCaps> {
    let mut out = Vec::new();
    for codec in IMAGE_CODECS {
        let Some(mime) = mime_of_codec(&codec) else {
            continue;
        };
        for (direction, list) in [
            (Direction::Decode, decoders),
            (Direction::Encode, encoders),
        ] {
            if direction == Direction::Encode && !matches!(codec, Codec::Jpeg | Codec::Png) {
                continue;
            }
            let works =
                direction == Direction::Encode || canary(&codec).is_none_or(&decodes);
            if list.iter().any(|m| m.contains(mime)) && works {
                let mut caps = CodecCaps::new(
                    Media::Image,
                    direction,
                    codec.clone(),
                    Implementation::NotHardware,
                );
                caps.chroma_formats = vec![];
                out.push(caps);
            }
        }
    }
    out
}

pub(crate) struct ImageDecodeStep {
    factory: IWICImagingFactory,
}

unsafe impl Send for ImageDecodeStep {}

impl ImageDecodeStep {
    pub(crate) fn open(config: &ImageDecoderConfig) -> Result<Self, Error> {
        match config.output {
            OutputPreference::Native => {
                return Err(unsupported("WIC images are CPU RGBA8, no native output"))
            }
            OutputPreference::Cpu(PixelFormat::Rgba8) | OutputPreference::Any => {}
            OutputPreference::Cpu(other) => {
                return Err(unsupported(format!(
                    "WIC images decode to Rgba8, not {other:?}"
                )))
            }
        }
        Ok(Self {
            factory: factory()?,
        })
    }
}

fn decode_still(factory: &IWICImagingFactory, input: &[u8]) -> Result<ImageData, Error> {
    unsafe {
        let stream = factory
            .CreateStream()
            .map_err(|e| os("CreateStream", e))?;
        stream
            .InitializeFromMemory(input)
            .map_err(|e| os("InitializeFromMemory", e))?;
        let decoder = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .map_err(|e| os("CreateDecoderFromStream", e))?;
        let frame = decoder.GetFrame(0).map_err(|e| os("GetFrame", e))?;
        let converter = factory
            .CreateFormatConverter()
            .map_err(|e| os("CreateFormatConverter", e))?;
        converter
            .Initialize(
                &frame,
                &GUID_WICPixelFormat32bppRGBA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .map_err(|e| os("format convert", e))?;
        let (mut w, mut h) = (0u32, 0u32);
        converter
            .GetSize(&mut w, &mut h)
            .map_err(|e| os("GetSize", e))?;
        let stride = w as usize * 4;
        let mut data = vec![0u8; stride * h as usize];
        converter
            .CopyPixels(std::ptr::null(), stride as u32, &mut data)
            .map_err(|e| os("CopyPixels", e))?;
        Ok(ImageData {
            width: w,
            height: h,
            color: Default::default(),
            data: FrameData::Cpu {
                format: PixelFormat::Rgba8,
                planes: vec![Plane { data, stride }],
            },
        })
    }
}

impl Step<Chunk, ImageData> for ImageDecodeStep {
    fn process(&mut self, input: Chunk, out: &mut Vec<Event<ImageData>>) -> Result<(), Error> {
        out.push(Event::Output(decode_still(&self.factory, &input.data)?));
        Ok(())
    }

    fn drain(&mut self, _out: &mut Vec<Event<ImageData>>) -> Result<(), Error> {
        Ok(())
    }

    fn reset(&mut self) -> Result<(), Error> {
        Ok(())
    }
}

pub(crate) struct ImageEncodeStep {
    factory: IWICImagingFactory,
    container: GUID,
    width: u32,
    height: u32,
    quality: u8,
}

unsafe impl Send for ImageEncodeStep {}

impl ImageEncodeStep {
    pub(crate) fn open(config: &ImageEncoderConfig) -> Result<Self, Error> {
        let container = match config.codec {
            Codec::Jpeg => GUID_ContainerFormatJpeg,
            Codec::Png => GUID_ContainerFormatPng,
            _ => return Err(unsupported("this image encoder is not offered")),
        };
        Ok(Self {
            factory: factory()?,
            container,
            width: config.width,
            height: config.height,
            quality: config.quality,
        })
    }
}

impl Step<ImageData, Chunk> for ImageEncodeStep {
    fn process(&mut self, input: ImageData, out: &mut Vec<Event<Chunk>>) -> Result<(), Error> {
        let FrameData::Cpu { format, planes } = &input.data else {
            return Err(unsupported("native image input"));
        };
        if *format != PixelFormat::Rgba8 || planes.len() != 1 {
            return Err(unsupported("WIC encode takes one plane of Rgba8"));
        }
        if input.width != self.width || input.height != self.height {
            return Err(Error::invalid_config(
                "image size differs from the encoder size",
            ));
        }
        let plane = &planes[0];
        if plane.stride < self.width as usize * 4
            || plane.data.len() < plane.stride * self.height as usize
        {
            return Err(Error::invalid_config("image plane is too small"));
        }
        unsafe {
            let stream: IStream = SHCreateMemStream(None)
                .ok_or_else(|| Error::platform(0, "SHCreateMemStream failed"))?;
            let encoder = self
                .factory
                .CreateEncoder(&self.container, std::ptr::null())
                .map_err(|e| os("CreateEncoder", e))?;
            encoder
                .Initialize(&stream, WICBitmapEncoderNoCache)
                .map_err(|e| os("encoder Initialize", e))?;
            let mut frame = None;
            let mut bag: Option<IPropertyBag2> = None;
            encoder
                .CreateNewFrame(&mut frame, &mut bag)
                .map_err(|e| os("CreateNewFrame", e))?;
            let frame = frame.ok_or_else(|| Error::platform(0, "no encoder frame"))?;
            if self.container == GUID_ContainerFormatJpeg && self.quality != 0 {
                if let Some(bag) = &bag {
                    set_quality(bag, f32::from(self.quality.min(100)) / 100.0);
                }
            }
            frame
                .Initialize(bag.as_ref())
                .map_err(|e| os("frame Initialize", e))?;
            frame
                .SetSize(self.width, self.height)
                .map_err(|e| os("SetSize", e))?;
            let mut format = GUID_WICPixelFormat32bppRGBA;
            frame
                .SetPixelFormat(&mut format)
                .map_err(|e| os("SetPixelFormat", e))?;
            let bitmap_format_matches = format == GUID_WICPixelFormat32bppRGBA;
            if bitmap_format_matches {
                frame
                    .WritePixels(self.height, plane.stride as u32, &plane.data)
                    .map_err(|e| os("WritePixels", e))?;
            } else {
                let bitmap = self
                    .factory
                    .CreateBitmapFromMemory(
                        self.width,
                        self.height,
                        &GUID_WICPixelFormat32bppRGBA,
                        plane.stride as u32,
                        &plane.data,
                    )
                    .map_err(|e| os("CreateBitmapFromMemory", e))?;
                let converter = self
                    .factory
                    .CreateFormatConverter()
                    .map_err(|e| os("CreateFormatConverter", e))?;
                converter
                    .Initialize(
                        &bitmap,
                        &format,
                        WICBitmapDitherTypeNone,
                        None,
                        0.0,
                        WICBitmapPaletteTypeCustom,
                    )
                    .map_err(|e| os("format convert", e))?;
                frame
                    .WriteSource(&converter, std::ptr::null())
                    .map_err(|e| os("WriteSource", e))?;
            }
            frame.Commit().map_err(|e| os("frame Commit", e))?;
            encoder.Commit().map_err(|e| os("encoder Commit", e))?;
            let mut stat = STATSTG::default();
            stream
                .Stat(&mut stat, STATFLAG_NONAME)
                .map_err(|e| os("Stat", e))?;
            stream
                .Seek(0, STREAM_SEEK_SET, None)
                .map_err(|e| os("Seek", e))?;
            let mut data = vec![0u8; stat.cbSize as usize];
            let mut read = 0u32;
            let hr = stream.Read(data.as_mut_ptr().cast(), data.len() as u32, Some(&mut read));
            if hr.is_err() {
                return Err(os(
                    "Read",
                    windows::core::Error::from(STG_E_INVALIDFUNCTION),
                ));
            }
            data.truncate(read as usize);
            out.push(Event::Output(Chunk::new(data, 0, true)));
            Ok(())
        }
    }

    fn drain(&mut self, _out: &mut Vec<Event<Chunk>>) -> Result<(), Error> {
        Ok(())
    }

    fn reset(&mut self) -> Result<(), Error> {
        Ok(())
    }
}

fn set_quality(bag: &IPropertyBag2, quality: f32) {
    let mut name: Vec<u16> = "ImageQuality".encode_utf16().chain(Some(0)).collect();
    let option = PROPBAG2 {
        pstrName: PWSTR(name.as_mut_ptr()),
        ..Default::default()
    };
    let value = crate::windows::com::variant_f32(quality);
    let _ = VT_R4;
    unsafe {
        let _ = bag.Write(1, &option, &value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listed_decoder_that_cannot_decode_its_canary_is_not_offered() {
        let listed: Vec<String> = IMAGE_CODECS
            .iter()
            .filter_map(|c| mime_of_codec(c).map(str::to_string))
            .collect();
        let caps = offered(&listed, &listed, |_| false);
        for codec in IMAGE_CODECS {
            let decode = caps
                .iter()
                .any(|c| c.codec == codec && c.direction == Direction::Decode);
            assert_eq!(decode, canary(&codec).is_none(), "{codec}");
        }
    }
}
