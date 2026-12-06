use hwmedia_core::{
    Chunk, Error, Event, FlushId, FrameData, ImageData, ImageDecoderConfig, Instance,
    OutputPreference, SubmitError,
};
use js_sys::Uint8Array;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

use crate::convert::{color_from_web, copy_frame_to_cpu, native_frame};
use crate::shared::{self, js_error, js_message, Handle, Local};
use crate::strings;

pub struct WebImageDecoder {
    inner: Local<Inner>,
}

struct Inner {
    handle: Handle<ImageData>,
    mime: &'static str,
    preference: OutputPreference,
}

pub fn open_decoder(config: ImageDecoderConfig) -> hwmedia_core::Result<WebImageDecoder> {
    let mime = strings::mime_type(&config.codec).ok_or_else(|| {
        Error::unsupported(
            hwmedia_core::Layer::Backend,
            format!("{} is not an image codec", config.codec),
        )
    })?;
    Ok(WebImageDecoder {
        inner: Local(Inner {
            handle: shared::new_handle(),
            mime,
            preference: config.output,
        }),
    })
}

async fn decode_one(
    data: Vec<u8>,
    mime: &'static str,
    preference: OutputPreference,
) -> hwmedia_core::Result<ImageData> {
    let array = Uint8Array::from(data.as_slice());
    let init = web_sys::ImageDecoderInit::new_with_u8_array(&array, mime);
    let decoder = web_sys::ImageDecoder::new(&init).map_err(|e| js_error(&e))?;
    let outcome = JsFuture::from(decoder.decode()).await;
    let result = match outcome {
        Ok(result) => result,
        Err(e) => {
            decoder.close();
            return Err(Error::platform(0, js_message(&e)));
        }
    };
    let result: web_sys::ImageDecodeResult = result.unchecked_into();
    let frame = web_sys::ImageDecodeResult::get_image(&result);
    decoder.close();
    let width = frame.display_width();
    let height = frame.display_height();
    let color = color_from_web(&frame.color_space());
    let data = match preference {
        OutputPreference::Cpu(wanted) => {
            let copied = copy_frame_to_cpu(&frame, Some(wanted)).await;
            frame.close();
            let (format, planes) = copied?;
            FrameData::Cpu { format, planes }
        }
        _ => FrameData::Native(native_frame(frame)),
    };
    Ok(ImageData {
        width,
        height,
        color,
        data,
    })
}

impl Instance for WebImageDecoder {
    type Input = Chunk;
    type Output = ImageData;

    fn submit(&mut self, input: Chunk) -> Result<(), SubmitError<Chunk>> {
        let inner = &self.inner.0;
        let input = shared::gate(&inner.handle, 0, input)?;
        let (ticket, epoch) = shared::reserve(&inner.handle, None);
        let handle = inner.handle.clone();
        let mime = inner.mime;
        let preference = inner.preference;
        let data = input.data;
        wasm_bindgen_futures::spawn_local(async move {
            let result = decode_one(data, mime, preference).await;
            shared::fill(&handle, ticket, epoch, result);
        });
        Ok(())
    }

    fn poll(&mut self) -> Option<Event<ImageData>> {
        shared::poll(&self.inner.handle)
    }

    fn flush(&mut self) -> hwmedia_core::Result<FlushId> {
        let handle = &self.inner.handle;
        shared::ensure_open(handle)?;
        let mut shared = handle.borrow_mut();
        if let Some(error) = &shared.error {
            return Err(error.clone());
        }
        let id = FlushId(shared.next_flush);
        shared.next_flush += 1;
        shared.queue.push(Event::Flushed(id));
        shared.queue.push(Event::NeedMoreInput);
        Ok(id)
    }

    fn reset(&mut self) -> hwmedia_core::Result<()> {
        shared::clear_for_reset(&self.inner.handle)
    }

    fn close(&mut self) {
        shared::mark_closed(&self.inner.handle);
    }
}

impl Drop for WebImageDecoder {
    fn drop(&mut self) {
        shared::mark_closed(&self.inner.handle);
    }
}
