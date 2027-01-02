use std::sync::Arc;

use crate::{
    AudioData, ColorSpace, Error, Layer, Matrix, NativeFrame, NativeKind, PixelFormat, Plane,
    Primaries, Range, Result, SampleFormat, Samples, Transfer,
};
use js_sys::{Array, Uint8Array};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    AudioSampleFormat, VideoColorPrimaries, VideoColorSpace, VideoFrame, VideoFrameCopyToOptions,
    VideoMatrixCoefficients, VideoPixelFormat, VideoTransferCharacteristics,
};

use crate::web::shared::{js_error, js_message, Local};

pub struct BrowserFrame(pub VideoFrame);

impl Drop for BrowserFrame {
    fn drop(&mut self) {
        self.0.close();
    }
}

pub fn native_frame(frame: VideoFrame) -> NativeFrame {
    NativeFrame {
        kind: NativeKind::BrowserVideoFrame,
        handle: 0,
        drm_fourcc: 0,
        drm_modifier: 0,
        device: None,
        dma_planes: Vec::new(),
        owner: Some(Arc::new(Local(BrowserFrame(frame)))),
    }
}

pub fn browser_video_frame(native: &NativeFrame) -> Option<VideoFrame> {
    if native.kind != NativeKind::BrowserVideoFrame {
        return None;
    }
    let owner = native.owner.as_ref()?;
    let held = owner.downcast_ref::<Local<BrowserFrame>>()?;
    held.0 .0.clone().ok()
}

pub fn color_from_web(space: &VideoColorSpace) -> ColorSpace {
    ColorSpace {
        primaries: match space.primaries() {
            Some(VideoColorPrimaries::Bt709) => Primaries::Bt709,
            Some(VideoColorPrimaries::Bt2020) => Primaries::Bt2020,
            Some(VideoColorPrimaries::Smpte432) => Primaries::DisplayP3,
            _ => Primaries::Unspecified,
        },
        transfer: match space.transfer() {
            Some(VideoTransferCharacteristics::Bt709)
            | Some(VideoTransferCharacteristics::Smpte170m) => Transfer::Bt709,
            Some(VideoTransferCharacteristics::Iec6196621) => Transfer::Srgb,
            Some(VideoTransferCharacteristics::Pq) => Transfer::Pq,
            Some(VideoTransferCharacteristics::Hlg) => Transfer::Hlg,
            _ => Transfer::Unspecified,
        },
        matrix: match space.matrix() {
            Some(VideoMatrixCoefficients::Bt709) => Matrix::Bt709,
            Some(VideoMatrixCoefficients::Bt470bg) | Some(VideoMatrixCoefficients::Smpte170m) => {
                Matrix::Bt601
            }
            Some(VideoMatrixCoefficients::Bt2020Ncl) => Matrix::Bt2020,
            Some(VideoMatrixCoefficients::Rgb) => Matrix::Identity,
            _ => Matrix::Unspecified,
        },
        range: match space.full_range() {
            Some(true) => Range::Full,
            Some(false) => Range::Limited,
            None => Range::Unspecified,
        },
    }
}

pub fn pixel_format_to_web(format: PixelFormat) -> Result<VideoPixelFormat> {
    match format {
        PixelFormat::Rgba8 => Ok(VideoPixelFormat::Rgba),
        PixelFormat::Nv12 => Ok(VideoPixelFormat::Nv12),
        PixelFormat::I420 => Ok(VideoPixelFormat::I420),
        PixelFormat::P010 | PixelFormat::P210 | PixelFormat::P012 | PixelFormat::P216 => {
            Err(Error::unsupported(
                Layer::Backend,
                "WebCodecs has no 10 or 12 bit biplanar frame format",
            ))
        }
        PixelFormat::I444 | PixelFormat::I444P16 | PixelFormat::I444P12 => {
            Err(Error::unsupported(
                Layer::Backend,
                "this crate does not pass 4:4:4 frames to WebCodecs",
            ))
        }
        PixelFormat::Nv16 => Err(Error::unsupported(
            Layer::Backend,
            "WebCodecs has no 4:2:2 biplanar frame format",
        )),
    }
}

pub fn pixel_format_from_web(format: VideoPixelFormat) -> Option<PixelFormat> {
    match format {
        VideoPixelFormat::Rgba | VideoPixelFormat::Rgbx => Some(PixelFormat::Rgba8),
        VideoPixelFormat::Nv12 => Some(PixelFormat::Nv12),
        VideoPixelFormat::I420 => Some(PixelFormat::I420),
        _ => None,
    }
}

fn field_u32(value: &JsValue, name: &str) -> u32 {
    js_sys::Reflect::get(value, &name.into())
        .ok()
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0) as u32
}

pub async fn copy_frame_to_cpu(
    frame: &VideoFrame,
    wanted: Option<PixelFormat>,
) -> Result<(PixelFormat, Vec<Plane>)> {
    let options = VideoFrameCopyToOptions::new();
    let own = frame.format().and_then(pixel_format_from_web);
    let format = match wanted {
        Some(PixelFormat::Rgba8) => {
            if own != Some(PixelFormat::Rgba8) {
                options.set_format(VideoPixelFormat::Rgba);
            }
            PixelFormat::Rgba8
        }
        Some(format) if own == Some(format) => format,
        Some(format) => {
            return Err(Error::unsupported(
                Layer::Backend,
                format!(
                    "the browser only converts frames to RGBA, not {format:?}; this frame is {:?}",
                    frame.format()
                ),
            ))
        }
        None => own.unwrap_or_else(|| {
            options.set_format(VideoPixelFormat::Rgba);
            PixelFormat::Rgba8
        }),
    };
    let size = frame
        .allocation_size_with_options(&options)
        .map_err(|e| js_error(&e))?;
    let buffer = Uint8Array::new_with_length(size);
    let layouts = JsFuture::from(frame.copy_to_with_u8_array_and_options(&buffer, &options))
        .await
        .map_err(|e| Error::platform(0, js_message(&e)))?;
    let bytes = buffer.to_vec();
    let layouts: Array = layouts.unchecked_into();
    let mut planes = Vec::new();
    let count = layouts.length();
    for i in 0..count {
        let layout = layouts.get(i);
        let offset = field_u32(&layout, "offset") as usize;
        let stride = field_u32(&layout, "stride") as usize;
        let end = if i + 1 < count {
            field_u32(&layouts.get(i + 1), "offset") as usize
        } else {
            bytes.len()
        };
        planes.push(Plane {
            data: bytes[offset..end].to_vec(),
            stride,
        });
    }
    Ok((format, planes))
}

pub fn audio_format_from_web(format: AudioSampleFormat) -> Option<SampleFormat> {
    match format {
        AudioSampleFormat::F32 => Some(SampleFormat::F32Interleaved),
        AudioSampleFormat::F32Planar => Some(SampleFormat::F32Planar),
        AudioSampleFormat::S16 => Some(SampleFormat::I16Interleaved),
        AudioSampleFormat::S16Planar => Some(SampleFormat::I16Planar),
        _ => None,
    }
}

pub fn audio_format_to_web(format: SampleFormat) -> AudioSampleFormat {
    match format {
        SampleFormat::F32Interleaved => AudioSampleFormat::F32,
        SampleFormat::F32Planar => AudioSampleFormat::F32Planar,
        SampleFormat::I16Interleaved => AudioSampleFormat::S16,
        SampleFormat::I16Planar => AudioSampleFormat::S16Planar,
    }
}

pub fn audio_from_web(data: &web_sys::AudioData) -> Result<AudioData> {
    let channels = data.number_of_channels() as u16;
    let frames = data.number_of_frames();
    let source = data.format().unwrap_or(AudioSampleFormat::F32Planar);
    let (format, integer) = match audio_format_from_web(source) {
        Some(SampleFormat::I16Interleaved) => (SampleFormat::I16Interleaved, true),
        Some(SampleFormat::I16Planar) => (SampleFormat::I16Interleaved, true),
        _ => (SampleFormat::F32Interleaved, false),
    };
    let planar = matches!(
        source,
        AudioSampleFormat::F32Planar
            | AudioSampleFormat::S16Planar
            | AudioSampleFormat::U8Planar
            | AudioSampleFormat::S32Planar
    );
    let sample_size = if integer { 2 } else { 4 };
    let copy_format = if integer {
        if planar {
            AudioSampleFormat::S16Planar
        } else {
            AudioSampleFormat::S16
        }
    } else if planar {
        AudioSampleFormat::F32Planar
    } else {
        AudioSampleFormat::F32
    };
    let plane_count = if planar { channels as u32 } else { 1 };
    let per_plane = frames as usize * if planar { 1 } else { channels as usize };
    let mut planes: Vec<Vec<u8>> = Vec::new();
    for index in 0..plane_count {
        let options = web_sys::AudioDataCopyToOptions::new(index);
        options.set_format(copy_format);
        let buffer = Uint8Array::new_with_length((per_plane * sample_size) as u32);
        data.copy_to_with_u8_array(&buffer, &options)
            .map_err(|e| js_error(&e))?;
        planes.push(buffer.to_vec());
    }
    let samples = if integer {
        let mut out = vec![0i16; frames as usize * channels as usize];
        let decode = |bytes: &[u8], i: usize| i16::from_le_bytes([bytes[i * 2], bytes[i * 2 + 1]]);
        if planar {
            for (c, plane) in planes.iter().enumerate() {
                for f in 0..frames as usize {
                    out[f * channels as usize + c] = decode(plane, f);
                }
            }
        } else {
            for (i, slot) in out.iter_mut().enumerate() {
                *slot = decode(&planes[0], i);
            }
        }
        Samples::I16(out)
    } else {
        let mut out = vec![0f32; frames as usize * channels as usize];
        let decode = |bytes: &[u8], i: usize| {
            f32::from_le_bytes([
                bytes[i * 4],
                bytes[i * 4 + 1],
                bytes[i * 4 + 2],
                bytes[i * 4 + 3],
            ])
        };
        if planar {
            for (c, plane) in planes.iter().enumerate() {
                for f in 0..frames as usize {
                    out[f * channels as usize + c] = decode(plane, f);
                }
            }
        } else {
            for (i, slot) in out.iter_mut().enumerate() {
                *slot = decode(&planes[0], i);
            }
        }
        Samples::F32(out)
    };
    Ok(AudioData {
        sample_rate: data.sample_rate() as u32,
        channels,
        format,
        pts_us: data.timestamp() as i64,
        samples,
    })
}

pub fn audio_to_web(data: &AudioData) -> Result<web_sys::AudioData> {
    let (bytes, format): (Vec<u8>, AudioSampleFormat) = match (&data.samples, data.format) {
        (Samples::F32(v), SampleFormat::F32Interleaved | SampleFormat::F32Planar) => (
            v.iter().flat_map(|s| s.to_le_bytes()).collect(),
            audio_format_to_web(data.format),
        ),
        (Samples::I16(v), SampleFormat::I16Interleaved | SampleFormat::I16Planar) => (
            v.iter().flat_map(|s| s.to_le_bytes()).collect(),
            audio_format_to_web(data.format),
        ),
        _ => {
            return Err(Error::invalid_config(
                "sample storage does not match the sample format",
            ))
        }
    };
    let array = Uint8Array::from(bytes.as_slice());
    let init = web_sys::AudioDataInit::new(
        &array,
        format,
        u32::from(data.channels),
        data.frames() as u32,
        data.sample_rate as f32,
        0,
    );
    init.set_timestamp_f64(data.pts_us as f64);
    web_sys::AudioData::new(&init).map_err(|e| js_error(&e))
}
