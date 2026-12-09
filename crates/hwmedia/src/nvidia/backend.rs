use crate::{
    Backend, Capabilities, DeviceIdentity, DeviceTarget, Direction, Error, Layer, Media,
    VideoDecoder, VideoDecoderConfig, VideoEncoder, VideoEncoderConfig, VideoFrame,
};

use cudarc::driver::CudaContext;

use super::probe::{Libraries, Nvidia};

pub const DEFAULT_ORDINAL: usize = 0;
#[cfg(feature = "wgpu")]
const DEFAULT_BRIDGE_FRAMES: usize = 8;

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

    #[cfg(feature = "wgpu")]
    pub fn wgpu_bridge(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Result<super::CudaWgpuBridge, Error> {
        self.wgpu_bridge_with_pool(device, queue, DEFAULT_BRIDGE_FRAMES)
    }

    #[cfg(feature = "wgpu")]
    pub fn wgpu_bridge_with_pool(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frames_per_size: usize,
    ) -> Result<super::CudaWgpuBridge, Error> {
        if let Some(target) = crate::wgpu_import::device_identity(device) {
            crate::wgpu_import::ensure_same_device(&self.identity(), &target)?;
        }
        super::CudaWgpuBridge::new(
            self.nvidia.context.clone(),
            device.clone(),
            queue.clone(),
            frames_per_size,
            true,
        )
    }

    #[cfg(feature = "wgpu")]
    #[doc(hidden)]
    pub fn wgpu_bridge_pinned_only(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Result<super::CudaWgpuBridge, Error> {
        super::CudaWgpuBridge::new(
            self.nvidia.context.clone(),
            device.clone(),
            queue.clone(),
            DEFAULT_BRIDGE_FRAMES,
            false,
        )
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
