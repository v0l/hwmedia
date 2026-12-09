mod backend;
mod decoder;
mod download;
mod encode_api;
mod encoder;
mod export;
mod identity;
mod probe;
mod queue;

pub use backend::NvidiaBackend;

pub(crate) use identity::visible_buses;

pub fn backend() -> std::sync::Arc<dyn crate::Backend> {
    match NvidiaBackend::probe() {
        Ok(backend) => std::sync::Arc::new(backend),
        Err(reason) => std::sync::Arc::new(Absent(reason)),
    }
}

struct Absent(crate::Error);

impl crate::Backend for Absent {
    fn name(&self) -> &str {
        "nvidia"
    }

    fn capabilities(&self) -> crate::Capabilities {
        crate::Capabilities::empty("nvidia")
    }

    fn open_video_decoder(
        &self,
        _config: crate::VideoDecoderConfig,
    ) -> crate::Result<Box<crate::VideoDecoder>> {
        Err(self.0.clone())
    }

    fn open_video_encoder(
        &self,
        _config: crate::VideoEncoderConfig,
    ) -> crate::Result<Box<crate::VideoEncoder>> {
        Err(self.0.clone())
    }
}
