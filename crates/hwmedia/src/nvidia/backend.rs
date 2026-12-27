use std::sync::{Arc, OnceLock};

use crate::{
    Backend, Capabilities, Codec, DeviceIdentity, DeviceTarget, Direction, Error, Layer, Media,
    VideoDecoder, VideoDecoderConfig, VideoEncoder, VideoEncoderConfig, VideoFrame,
};

use super::limits::{self, AnyApi};
use super::probe::{Libraries, Nvidia};
use cudarc::driver::CudaContext;

pub const DEFAULT_ORDINAL: usize = 0;
#[cfg(feature = "wgpu")]
const DEFAULT_BRIDGE_FRAMES: usize = 8;

static SLOTS: OnceLock<Arc<crate::slots::Slots>> = OnceLock::new();

fn ordinal_named(
    target: &DeviceTarget,
    count: usize,
    mut identify: impl FnMut(usize) -> Result<DeviceIdentity, String>,
) -> Result<usize, Error> {
    let mut failures = String::new();
    for ordinal in 0..count {
        match identify(ordinal) {
            Ok(identity) if target.names(&identity) => return Ok(ordinal),
            Ok(_) => {}
            Err(why) => {
                log::warn!("CUDA ordinal {ordinal} could not be opened: {why}");
                failures.push_str(&format!("; CUDA ordinal {ordinal}: {why}"));
            }
        }
    }
    Err(Error::unsupported(
        Layer::Backend,
        format!("no NVIDIA device matches {target}{failures}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_cuda_cannot_open_is_named_with_cudas_error_in_the_refusal() {
        let target = DeviceTarget::from_pci_bus_id("0000:21:00.0");
        let other = DeviceIdentity {
            uuid: None,
            pci_bus_id: Some("0000:01:00.0".into()),
            luid: None,
            registry_id: None,
        };
        let refused = ordinal_named(&target, 2, |ordinal| match ordinal {
            0 => Ok(other.clone()),
            _ => Err("CUDA_ERROR_OUT_OF_MEMORY".to_string()),
        })
        .map_err(|e| e.to_string());
        assert!(
            matches!(&refused, Err(why) if why.contains("0000:21:00.0")
                && why.contains("CUDA ordinal 1: CUDA_ERROR_OUT_OF_MEMORY")),
            "{refused:?}"
        );
    }
}

pub struct NvidiaBackend {
    pub(crate) nvidia: Nvidia,
    slots: Arc<crate::slots::Slots>,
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
            slots: SLOTS
                .get_or_init(|| Arc::new(crate::slots::Slots::default()))
                .clone(),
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
            slots: SLOTS
                .get_or_init(|| Arc::new(crate::slots::Slots::default()))
                .clone(),
        })
    }

    pub fn probe_device(target: &DeviceTarget) -> Result<Self, Error> {
        let count = CudaContext::device_count()
            .map_err(|e| Error::no_hardware(format!("no CUDA devices: {e:?}")))?;
        let ordinal = ordinal_named(target, count as usize, |ordinal| {
            CudaContext::new(ordinal)
                .map(|context| super::identity::identity_of(&context))
                .map_err(|e| format!("{e:?}"))
        })?;
        Self::probe_ordinal(ordinal)
    }

    pub fn identity(&self) -> DeviceIdentity {
        super::identity::identity_of(&self.nvidia.context)
    }

    pub fn limits(&self, direction: Direction, codec: &Codec) -> u32 {
        self.limit(direction, codec)
    }

    fn limit(&self, direction: Direction, codec: &Codec) -> u32 {
        let limits = limits::global();
        let key = (direction, codec.clone());
        if let Some(limit) = limits.get(&key) {
            return limit;
        }
        let api = match direction {
            Direction::Decode => self.nvidia.decode.map(AnyApi::Cuvid),
            Direction::Encode => self.nvidia.encode.map(AnyApi::Encode),
        };
        let limit = limits::measure(direction, codec, api.as_ref(), &self.nvidia.context);
        limits.insert(key, limit);
        limit
    }

    fn take_slot(&self, direction: Direction, codec: &Codec) -> Result<crate::slots::Slot, Error> {
        self.slots
            .take(direction, codec, self.limit(direction, codec))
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
        let slot = self.take_slot(Direction::Decode, &config.codec)?;
        let decoder = *super::decoder::open(api, self.nvidia.context.clone(), config)?;
        Ok(Box::new(crate::slots::Slotted::new(decoder, slot)))
    }

    fn open_video_encoder(&self, config: VideoEncoderConfig) -> Result<Box<VideoEncoder>, Error> {
        self.nvidia
            .capabilities
            .check(Media::Video, Direction::Encode, &config)?;
        let api = self
            .nvidia
            .encode
            .ok_or_else(|| Error::no_hardware("NVENC is not available"))?;
        let slot = self.take_slot(Direction::Encode, &config.codec)?;
        let encoder = *super::encoder::open(api, self.nvidia.context.clone(), config)?;
        Ok(Box::new(crate::slots::Slotted::new(encoder, slot)))
    }
}
