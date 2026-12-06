use hwmedia_core::{
    Chunk, Error, FrameData, OutputFormat, OutputPreference, SideData, VideoDecoderConfig,
    VideoEncoderConfig, VideoEncoderInput, VideoFrame,
};
use js_sys::{Array, Object, Reflect, Uint8Array};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{
    EncodedVideoChunk, EncodedVideoChunkInit, EncodedVideoChunkType, HardwareAcceleration,
    LatencyMode, PlaneLayout, VideoDecoderInit, VideoEncoderBitrateMode, VideoEncoderEncodeOptions,
    VideoEncoderInit, VideoFrameBufferInit,
};

use crate::convert::{color_from_web, copy_frame_to_cpu, native_frame, pixel_format_to_web};
use crate::instance::{Build, Engine, WebInstance};
use crate::shared::{self, js_error, Handle};
use crate::strings;

pub fn acceleration(allow_not_hardware: bool) -> HardwareAcceleration {
    if allow_not_hardware {
        HardwareAcceleration::NoPreference
    } else {
        HardwareAcceleration::PreferHardware
    }
}

fn on_decoded(
    handle: &Handle<VideoFrame>,
    frame: web_sys::VideoFrame,
    preference: OutputPreference,
    epoch: u64,
) {
    if handle.borrow().epoch != epoch {
        frame.close();
        return;
    }
    let color = color_from_web(&frame.color_space());
    let width = frame.display_width();
    let height = frame.display_height();
    let pts_us = frame.timestamp() as i64;
    let duration_us = frame.duration().map(|d| d as i64);
    let format = OutputFormat::Video {
        width,
        height,
        color,
    };
    let make = move |data: FrameData| VideoFrame {
        width,
        height,
        pts_us,
        duration_us,
        color,
        hdr: None,
        data,
    };
    match preference {
        OutputPreference::Cpu(wanted) => {
            let (ticket, ticket_epoch) = shared::reserve(handle, Some(format));
            let handle = handle.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let copied = copy_frame_to_cpu(&frame, Some(wanted)).await;
                frame.close();
                let result = copied.map(|(format, planes)| make(FrameData::Cpu { format, planes }));
                shared::fill(&handle, ticket, ticket_epoch, result);
            });
        }
        _ => shared::deliver(
            handle,
            make(FrameData::Native(native_frame(frame))),
            Some(format),
        ),
    }
}

pub struct VideoDecoderEngine {
    decoder: web_sys::VideoDecoder,
    _output: Closure<dyn FnMut(web_sys::VideoFrame)>,
    _error: Closure<dyn FnMut(JsValue)>,
}

impl Engine<Chunk> for VideoDecoderEngine {
    fn feed(&mut self, chunk: &Chunk) -> Result<(), JsValue> {
        let data = Uint8Array::from(chunk.data.as_slice());
        let kind = if chunk.key {
            EncodedVideoChunkType::Key
        } else {
            EncodedVideoChunkType::Delta
        };
        let init = EncodedVideoChunkInit::new_with_u8_array(&data, 0, kind);
        init.set_timestamp_f64(chunk.pts_us as f64);
        if let Some(duration) = chunk.duration_us {
            init.set_duration_f64(duration as f64);
        }
        let encoded = EncodedVideoChunk::new(&init)?;
        self.decoder.decode(&encoded)
    }

    fn queue_size(&self) -> u32 {
        self.decoder.decode_queue_size()
    }

    fn flush(&self) -> js_sys::Promise {
        self.decoder.flush().unchecked_into()
    }

    fn close(&self) {
        let _ = self.decoder.close();
    }
}

fn build_decoder(
    config: &VideoDecoderConfig,
    handle: &Handle<VideoFrame>,
    epoch: u64,
) -> hwmedia_core::Result<VideoDecoderEngine> {
    let codec = strings::video_decoder_string(config)?;
    let preference = config.output;
    let output_handle = handle.clone();
    let output = Closure::<dyn FnMut(web_sys::VideoFrame)>::new(move |frame| {
        on_decoded(&output_handle, frame, preference, epoch)
    });
    let error_handle = handle.clone();
    let error = Closure::<dyn FnMut(JsValue)>::new(move |e: JsValue| {
        shared::fail(&error_handle, js_error(&e))
    });
    let init = VideoDecoderInit::new(
        error.as_ref().unchecked_ref(),
        output.as_ref().unchecked_ref(),
    );
    let decoder = web_sys::VideoDecoder::new(&init).map_err(|e| js_error(&e))?;
    let web_config = web_sys::VideoDecoderConfig::new(&codec);
    web_config.set_coded_width(config.width);
    web_config.set_coded_height(config.height);
    web_config.set_hardware_acceleration(acceleration(config.allow_not_hardware));
    web_config.set_optimize_for_latency(config.low_latency);
    if let Some(description) =
        strings::video_description(&config.codec, config.packaging, &config.side_data)
    {
        web_config.set_description_u8_array(&Uint8Array::from(description.as_slice()));
    }
    decoder.configure(&web_config).map_err(|e| js_error(&e))?;
    Ok(VideoDecoderEngine {
        decoder,
        _output: output,
        _error: error,
    })
}

pub type WebVideoDecoder = WebInstance<Chunk, VideoFrame, VideoDecoderEngine>;

pub fn open_decoder(config: VideoDecoderConfig) -> hwmedia_core::Result<WebVideoDecoder> {
    let build: Build<VideoFrame, VideoDecoderEngine> =
        Box::new(move |handle, epoch| build_decoder(&config, handle, epoch));
    WebInstance::open(build, Some(|chunk: &Chunk| chunk.key))
}

pub fn web_frame_from(frame: &VideoFrame) -> hwmedia_core::Result<(web_sys::VideoFrame, bool)> {
    match &frame.data {
        FrameData::Native(native) => crate::convert::browser_video_frame(native)
            .map(|f| (f, true))
            .ok_or_else(|| Error::invalid_config("native frame is not a browser VideoFrame")),
        FrameData::Cpu { format, planes } => {
            let mut bytes = Vec::new();
            let layout = Array::new();
            for plane in planes {
                let offset = bytes.len() as u32;
                layout.push(&PlaneLayout::new(offset, plane.stride as u32));
                bytes.extend_from_slice(&plane.data);
            }
            let layouts: Vec<PlaneLayout> = layout
                .iter()
                .map(|v| v.unchecked_into::<PlaneLayout>())
                .collect();
            let init = VideoFrameBufferInit::new_with_f64(
                frame.height,
                frame.width,
                pixel_format_to_web(*format)?,
                frame.pts_us as f64,
            );
            init.set_layout(&layouts);
            if let Some(duration) = frame.duration_us {
                init.set_duration_f64(duration as f64);
            }
            let array = Uint8Array::from(bytes.as_slice());
            web_sys::VideoFrame::new_with_u8_array_and_video_frame_buffer_init(&array, &init)
                .map(|f| (f, false))
                .map_err(|e| js_error(&e))
        }
    }
}

fn chunk_from_encoded(encoded: &EncodedVideoChunk, meta: &JsValue) -> Chunk {
    let mut data = vec![0u8; encoded.byte_length() as usize];
    let _ = encoded.copy_to_with_u8_slice(&mut data);
    let mut side_data = Vec::new();
    if let Ok(config) = Reflect::get(meta, &"decoderConfig".into()) {
        if config.is_object() {
            if let Ok(description) = Reflect::get(&config, &"description".into()) {
                if !description.is_undefined() {
                    let bytes = if let Some(buffer) = description.dyn_ref::<js_sys::ArrayBuffer>() {
                        Uint8Array::new(buffer).to_vec()
                    } else {
                        Uint8Array::new(&description).to_vec()
                    };
                    side_data.push(SideData::Raw(bytes));
                }
            }
        }
    }
    Chunk {
        data,
        pts_us: encoded.timestamp() as i64,
        duration_us: encoded.duration().map(|d| d as i64),
        key: encoded.type_() == EncodedVideoChunkType::Key,
        side_data,
    }
}

pub struct VideoEncoderEngine {
    encoder: web_sys::VideoEncoder,
    _output: Closure<dyn FnMut(EncodedVideoChunk, JsValue)>,
    _error: Closure<dyn FnMut(JsValue)>,
}

impl Engine<VideoEncoderInput> for VideoEncoderEngine {
    fn feed(&mut self, input: &VideoEncoderInput) -> Result<(), JsValue> {
        let (frame, _) = web_frame_from(&input.frame).map_err(|e| JsValue::from_str(&e.message))?;
        let options = VideoEncoderEncodeOptions::new();
        options.set_key_frame(input.key_frame);
        let result = self.encoder.encode_with_options(&frame, &options);
        frame.close();
        result
    }

    fn queue_size(&self) -> u32 {
        self.encoder.encode_queue_size()
    }

    fn flush(&self) -> js_sys::Promise {
        self.encoder.flush().unchecked_into()
    }

    fn close(&self) {
        let _ = self.encoder.close();
    }
}

fn build_encoder(
    config: &VideoEncoderConfig,
    handle: &Handle<Chunk>,
    epoch: u64,
) -> hwmedia_core::Result<VideoEncoderEngine> {
    let codec = strings::video_encoder_string(config)?;
    let output_handle = handle.clone();
    let output = Closure::<dyn FnMut(EncodedVideoChunk, JsValue)>::new(
        move |encoded: EncodedVideoChunk, meta: JsValue| {
            if output_handle.borrow().epoch != epoch {
                return;
            }
            shared::deliver(&output_handle, chunk_from_encoded(&encoded, &meta), None);
        },
    );
    let error_handle = handle.clone();
    let error = Closure::<dyn FnMut(JsValue)>::new(move |e: JsValue| {
        shared::fail(&error_handle, js_error(&e))
    });
    let init = VideoEncoderInit::new(
        error.as_ref().unchecked_ref(),
        output.as_ref().unchecked_ref(),
    );
    let encoder = web_sys::VideoEncoder::new(&init).map_err(|e| js_error(&e))?;
    let web_config = web_encoder_config(config, &codec);
    encoder.configure(&web_config).map_err(|e| js_error(&e))?;
    Ok(VideoEncoderEngine {
        encoder,
        _output: output,
        _error: error,
    })
}

pub fn web_encoder_config(config: &VideoEncoderConfig, codec: &str) -> web_sys::VideoEncoderConfig {
    let web_config = web_sys::VideoEncoderConfig::new(codec, config.height, config.width);
    web_config.set_bitrate(config.bitrate_bps);
    web_config
        .set_framerate(f64::from(config.frame_rate_num) / f64::from(config.frame_rate_den.max(1)));
    web_config.set_hardware_acceleration(acceleration(config.allow_not_hardware));
    web_config.set_latency_mode(if config.low_latency {
        LatencyMode::Realtime
    } else {
        LatencyMode::Quality
    });
    web_config.set_bitrate_mode(match config.rate_control {
        hwmedia_core::RateControl::Cbr => VideoEncoderBitrateMode::Constant,
        hwmedia_core::RateControl::ConstantQuality => VideoEncoderBitrateMode::Quantizer,
        hwmedia_core::RateControl::Vbr => VideoEncoderBitrateMode::Variable,
    });
    let format = match config.packaging {
        hwmedia_core::Packaging::AnnexB => "annexb",
        hwmedia_core::Packaging::LengthPrefixed => "avc",
    };
    let nested = Object::new();
    let _ = Reflect::set(&nested, &"format".into(), &format.into());
    let key = match config.codec {
        hwmedia_core::Codec::Hevc => "hevc",
        _ => "avc",
    };
    if matches!(
        config.codec,
        hwmedia_core::Codec::H264 | hwmedia_core::Codec::Hevc
    ) {
        let _ = Reflect::set(&web_config, &key.into(), &nested);
    }
    web_config
}

pub type WebVideoEncoder = WebInstance<VideoEncoderInput, Chunk, VideoEncoderEngine>;

pub fn open_encoder(config: VideoEncoderConfig) -> hwmedia_core::Result<WebVideoEncoder> {
    let build: Build<Chunk, VideoEncoderEngine> =
        Box::new(move |handle, epoch| build_encoder(&config, handle, epoch));
    WebInstance::open(build, None)
}
