use crate::{AudioData, AudioDecoderConfig, AudioEncoderConfig, Chunk, OutputFormat, SideData};
use js_sys::{Reflect, Uint8Array};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{
    AudioDecoderInit, AudioEncoderInit, EncodedAudioChunk, EncodedAudioChunkInit,
    EncodedAudioChunkType,
};

use crate::web::convert::{audio_from_web, audio_to_web};
use crate::web::instance::{Build, Engine, WebInstance};
use crate::web::shared::{self, js_error, Handle};
use crate::web::strings;

fn on_audio(handle: &Handle<AudioData>, data: web_sys::AudioData, epoch: u64) {
    let converted = audio_from_web(&data);
    data.close();
    if handle.borrow().epoch != epoch {
        return;
    }
    match converted {
        Ok(audio) => {
            let format = OutputFormat::Audio {
                sample_rate: audio.sample_rate,
                channels: audio.channels,
            };
            shared::deliver(handle, audio, Some(format));
        }
        Err(e) => shared::fail(handle, e),
    }
}

pub struct AudioDecoderEngine {
    decoder: web_sys::AudioDecoder,
    _output: Closure<dyn FnMut(web_sys::AudioData)>,
    _error: Closure<dyn FnMut(JsValue)>,
}

impl Engine<Chunk> for AudioDecoderEngine {
    fn feed(&mut self, chunk: &Chunk) -> Result<(), JsValue> {
        let data = Uint8Array::from(chunk.data.as_slice());
        let init = EncodedAudioChunkInit::new_with_u8_array(&data, 0, EncodedAudioChunkType::Key);
        init.set_timestamp_f64(chunk.pts_us as f64);
        if let Some(duration) = chunk.duration_us {
            init.set_duration_f64(duration as f64);
        }
        self.decoder.decode(&EncodedAudioChunk::new(&init)?)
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
    config: &AudioDecoderConfig,
    handle: &Handle<AudioData>,
    epoch: u64,
) -> crate::Result<AudioDecoderEngine> {
    let codec = strings::audio_decoder_string(config)?;
    let output_handle = handle.clone();
    let output = Closure::<dyn FnMut(web_sys::AudioData)>::new(move |data| {
        on_audio(&output_handle, data, epoch)
    });
    let error_handle = handle.clone();
    let error = Closure::<dyn FnMut(JsValue)>::new(move |e: JsValue| {
        shared::fail(&error_handle, js_error(&e))
    });
    let init = AudioDecoderInit::new(
        error.as_ref().unchecked_ref(),
        output.as_ref().unchecked_ref(),
    );
    let decoder = web_sys::AudioDecoder::new(&init).map_err(|e| js_error(&e))?;
    let web_config =
        web_sys::AudioDecoderConfig::new(&codec, u32::from(config.channels), config.sample_rate);
    if let Some(description) = strings::audio_description(&config.side_data) {
        web_config.set_description_u8_array(&Uint8Array::from(description.as_slice()));
    }
    decoder.configure(&web_config).map_err(|e| js_error(&e))?;
    Ok(AudioDecoderEngine {
        decoder,
        _output: output,
        _error: error,
    })
}

pub type WebAudioDecoder = WebInstance<Chunk, AudioData, AudioDecoderEngine>;

pub fn open_decoder(config: AudioDecoderConfig) -> crate::Result<WebAudioDecoder> {
    let build: Build<AudioData, AudioDecoderEngine> =
        Box::new(move |handle, epoch| build_decoder(&config, handle, epoch));
    WebInstance::open(build, None)
}

pub struct AudioEncoderEngine {
    encoder: web_sys::AudioEncoder,
    _output: Closure<dyn FnMut(EncodedAudioChunk, JsValue)>,
    _error: Closure<dyn FnMut(JsValue)>,
}

impl Engine<AudioData> for AudioEncoderEngine {
    fn feed(&mut self, data: &AudioData) -> Result<(), JsValue> {
        let web = audio_to_web(data).map_err(|e| JsValue::from_str(&e.message))?;
        let result = self.encoder.encode(&web);
        web.close();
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

fn chunk_from_encoded(encoded: &EncodedAudioChunk, meta: &JsValue) -> Chunk {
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
                    side_data.push(SideData::AudioSpecificConfig(bytes));
                }
            }
        }
    }
    Chunk {
        data,
        pts_us: encoded.timestamp() as i64,
        duration_us: encoded.duration().map(|d| d as i64),
        key: true,
        side_data,
        temporal_layer: None,
    }
}

fn build_encoder(
    config: &AudioEncoderConfig,
    handle: &Handle<Chunk>,
    epoch: u64,
) -> crate::Result<AudioEncoderEngine> {
    let codec = strings::audio_encoder_string(config)?;
    let output_handle = handle.clone();
    let output = Closure::<dyn FnMut(EncodedAudioChunk, JsValue)>::new(
        move |encoded: EncodedAudioChunk, meta: JsValue| {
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
    let init = AudioEncoderInit::new(
        error.as_ref().unchecked_ref(),
        output.as_ref().unchecked_ref(),
    );
    let encoder = web_sys::AudioEncoder::new(&init).map_err(|e| js_error(&e))?;
    let web_config =
        web_sys::AudioEncoderConfig::new(&codec, u32::from(config.channels), config.sample_rate);
    web_config.set_bitrate(config.bitrate_bps);
    encoder.configure(&web_config).map_err(|e| js_error(&e))?;
    Ok(AudioEncoderEngine {
        encoder,
        _output: output,
        _error: error,
    })
}

pub type WebAudioEncoder = WebInstance<AudioData, Chunk, AudioEncoderEngine>;

pub fn open_encoder(config: AudioEncoderConfig) -> crate::Result<WebAudioEncoder> {
    let build: Build<Chunk, AudioEncoderEngine> =
        Box::new(move |handle, epoch| build_encoder(&config, handle, epoch));
    WebInstance::open(build, None)
}
