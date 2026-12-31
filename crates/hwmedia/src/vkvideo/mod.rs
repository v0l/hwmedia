mod av1;
mod context;
mod engine;
mod h264;
mod hevc;
mod images;

use std::sync::Arc;

use ash::vk;
use wgpu::hal::api::Vulkan;

use crate::wgpu_import::{plane_view, ImportedPlane};
use crate::ChromaFormat;
use crate::{
    Backend, Capabilities, Codec, CodecCaps, Direction, Implementation, Media, NativeFrame,
    NativeKind, PixelFormat, ProfileCaps, Result, VideoDecoder, VideoDecoderConfig, VideoFrame,
};

use context::Context;

pub use context::request_device;

const LEVEL_UNREPORTED: u32 = u32::MAX;

pub struct VulkanVideoBackend {
    ctx: Arc<Context>,
    capabilities: Capabilities,
}

impl VulkanVideoBackend {
    pub fn new(device: &wgpu::Device) -> Result<Self> {
        let ctx = Context::from_device(device)?;
        let capabilities = probe(&ctx);
        Ok(Self { ctx, capabilities })
    }
}

fn probe(ctx: &Arc<Context>) -> Capabilities {
    let mut caps = Capabilities::empty("vulkan-video");
    if let Ok((_, limits)) = h264::limits_for(ctx, 100) {
        let mut entry = CodecCaps::new(
            Media::Video,
            Direction::Decode,
            Codec::H264,
            Implementation::Hardware,
        );
        entry.provider = "vulkan-video".into();
        entry.min_width = limits.min_extent.width;
        entry.min_height = limits.min_extent.height;
        entry.max_width = limits.max_extent.width;
        entry.max_height = limits.max_extent.height;
        entry.profiles = [66, 77, 100]
            .into_iter()
            .map(|profile| ProfileCaps {
                profile,
                max_level: LEVEL_UNREPORTED,
            })
            .collect();
        entry.bit_depths = vec![8];
        entry.chroma_formats = vec![ChromaFormat::Yuv420];
        entry.low_latency = true;
        entry.device = Some(ctx.identity.clone());
        caps.entries.push(entry);
    }
    if let Ok((_, limits)) = hevc::limits_for(ctx, 1) {
        let mut entry = CodecCaps::new(
            Media::Video,
            Direction::Decode,
            Codec::Hevc,
            Implementation::Hardware,
        );
        entry.provider = "vulkan-video".into();
        entry.min_width = limits.min_extent.width;
        entry.min_height = limits.min_extent.height;
        entry.max_width = limits.max_extent.width;
        entry.max_height = limits.max_extent.height;
        entry.profiles = vec![ProfileCaps {
            profile: 1,
            max_level: LEVEL_UNREPORTED,
        }];
        entry.bit_depths = vec![8];
        entry.chroma_formats = vec![ChromaFormat::Yuv420];
        entry.low_latency = true;
        entry.device = Some(ctx.identity.clone());
        caps.entries.push(entry);
    }
    if let Ok((_, limits)) = av1::limits_for(ctx) {
        let mut entry = CodecCaps::new(
            Media::Video,
            Direction::Decode,
            Codec::Av1,
            Implementation::Hardware,
        );
        entry.provider = "vulkan-video".into();
        entry.min_width = limits.min_extent.width;
        entry.min_height = limits.min_extent.height;
        entry.max_width = limits.max_extent.width;
        entry.max_height = limits.max_extent.height;
        entry.profiles = vec![ProfileCaps {
            profile: 0,
            max_level: LEVEL_UNREPORTED,
        }];
        entry.bit_depths = vec![8];
        entry.chroma_formats = vec![ChromaFormat::Yuv420];
        entry.low_latency = true;
        entry.device = Some(ctx.identity.clone());
        caps.entries.push(entry);
    }
    caps
}

impl Backend for VulkanVideoBackend {
    fn name(&self) -> &str {
        "vulkan-video"
    }

    fn capabilities(&self) -> Capabilities {
        self.capabilities.clone()
    }

    fn open_video_decoder(&self, config: VideoDecoderConfig) -> Result<Box<VideoDecoder>> {
        self.capabilities
            .check(Media::Video, Direction::Decode, &config)?;
        match config.codec {
            Codec::H264 => Ok(Box::new(h264::H264Decoder::open(&self.ctx, config)?)),
            Codec::Hevc => Ok(Box::new(hevc::HevcDecoder::open(&self.ctx, config)?)),
            Codec::Av1 => Ok(Box::new(av1::Av1Decoder::open(&self.ctx, config)?)),
            ref other => Err(h264::unsupported_codec(other)),
        }
    }
}

pub(crate) fn import(
    device: &wgpu::Device,
    frame: &VideoFrame,
    native: &NativeFrame,
) -> Result<(PixelFormat, Vec<ImportedPlane>)> {
    debug_assert_eq!(native.kind, NativeKind::VulkanVideo);
    let owner = native
        .owner
        .clone()
        .ok_or_else(|| context::unsupported("the Vulkan video frame has no image behind it"))?;
    let pooled = owner
        .clone()
        .downcast::<images::Pooled>()
        .map_err(|_| context::unsupported("the frame owner is not a Vulkan video image"))?;
    if !pooled.context().same_device(device) {
        return Err(context::unsupported(
            "the frame was decoded on another Vulkan device than this wgpu device",
        ));
    }
    let hal = unsafe { device.as_hal::<Vulkan>() }
        .ok_or_else(|| context::unsupported("the wgpu device is not a Vulkan device"))?;
    let extent = pooled.extent();
    let size = wgpu::Extent3d {
        width: extent.width,
        height: extent.height,
        depth_or_array_layers: 1,
    };
    let hal_desc = wgpu::hal::TextureDescriptor {
        label: Some("hwmedia vulkan video frame"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::NV12,
        usage: wgpu::TextureUses::RESOURCE | wgpu::TextureUses::COPY_SRC,
        memory_flags: wgpu::hal::MemoryFlags::empty(),
        view_formats: Vec::new(),
    };
    let image: vk::Image = pooled.image();
    let keep = owner;
    let cleanup: wgpu::hal::DropCallback = Box::new(move || drop(keep));
    let hal_texture = unsafe {
        hal.texture_from_raw(
            image,
            &hal_desc,
            Some(cleanup),
            wgpu::hal::vulkan::TextureMemory::External,
        )
    };
    let texture = unsafe {
        device.create_texture_from_hal::<Vulkan>(
            hal_texture,
            &wgpu::TextureDescriptor {
                label: Some("hwmedia vulkan video frame"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::NV12,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            },
            wgpu::TextureUses::RESOURCE,
        )
    };
    let planes = [
        (
            wgpu::TextureAspect::Plane0,
            wgpu::TextureFormat::R8Unorm,
            frame.width.max(1),
            frame.height.max(1),
        ),
        (
            wgpu::TextureAspect::Plane1,
            wgpu::TextureFormat::Rg8Unorm,
            frame.width.div_ceil(2),
            frame.height.div_ceil(2),
        ),
    ];
    Ok((
        PixelFormat::Nv12,
        planes
            .into_iter()
            .map(|(aspect, format, width, height)| ImportedPlane {
                view: plane_view(&texture, aspect, format),
                texture: texture.clone(),
                aspect,
                format,
                width,
                height,
            })
            .collect(),
    ))
}
