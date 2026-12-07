use cudarc::driver::CudaContext;
use hwmedia_core::{
    Backend, Capabilities, DeviceIdentity, DeviceTarget, Direction, Error, Layer, Media,
    VideoDecoder, VideoDecoderConfig, VideoEncoder, VideoEncoderConfig, VideoFrame,
};

use super::probe::{Libraries, Nvidia};

pub const DEFAULT_ORDINAL: usize = 0;

pub struct NvidiaBackend {
    pub(crate) nvidia: Nvidia,
}

impl NvidiaBackend {
    pub fn probe() -> Result<Self, Error> {
        Self::probe_ordinal(ordinal_from_env())
    }

    #[doc(hidden)]
    pub fn probe_with_libraries(
        ordinal: usize,
        cuda: &[&str],
        cuvid: &[&str],
        encode: &[&str],
    ) -> Result<Self, Error> {
        Ok(Self {
            nvidia: Nvidia::probe_with(
                ordinal,
                &Libraries {
                    cuda,
                    cuvid,
                    encode,
                },
            )?,
        })
    }

    pub fn export_dma_buf(&self, frame: &VideoFrame) -> Result<VideoFrame, Error> {
        super::export::export_dma_buf(&self.nvidia.context, frame)
    }

    pub fn probe_ordinal(ordinal: usize) -> Result<Self, Error> {
        Ok(Self {
            nvidia: Nvidia::probe(ordinal)?,
        })
    }

    pub fn probe_device(target: &DeviceTarget) -> Result<Self, Error> {
        let count = CudaContext::device_count()
            .map_err(|e| Error::no_hardware(format!("no CUDA devices: {e:?}")))?;
        for ordinal in 0..count as usize {
            let Ok(context) = CudaContext::new(ordinal) else {
                continue;
            };
            if target.names(&super::identity::identity_of(&context)) {
                return Self::probe_ordinal(ordinal);
            }
        }
        Err(Error::unsupported(
            Layer::Backend,
            format!("no NVIDIA device matches {target}"),
        ))
    }

    pub fn identity(&self) -> DeviceIdentity {
        super::identity::identity_of(&self.nvidia.context)
    }
}

fn ordinal_from_env() -> usize {
    std::env::var("HWMEDIA_NVIDIA_ORDINAL")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_ORDINAL)
}

impl Backend for NvidiaBackend {
    fn name(&self) -> &str {
        "nvidia"
    }

    fn capabilities(&self) -> Capabilities {
        self.nvidia.capabilities.clone()
    }

    fn open_video_decoder(&self, config: VideoDecoderConfig) -> Result<Box<VideoDecoder>, Error> {
        self.nvidia
            .capabilities
            .check(Media::Video, Direction::Decode, &config)?;
        let api = self
            .nvidia
            .decode
            .ok_or_else(|| Error::no_hardware("NVDEC is not available"))?;
        let decoder = super::decoder::open(api, self.nvidia.context.clone(), config)?;
        Ok(decoder)
    }

    fn open_video_encoder(&self, config: VideoEncoderConfig) -> Result<Box<VideoEncoder>, Error> {
        self.nvidia
            .capabilities
            .check(Media::Video, Direction::Encode, &config)?;
        let api = self
            .nvidia
            .encode
            .ok_or_else(|| Error::no_hardware("NVENC is not available"))?;
        let encoder = super::encoder::open(api, self.nvidia.context.clone(), config)?;
        Ok(encoder)
    }
}
