use std::any::Any;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};

use ash::vk;

use crate::Result;

use super::context::{os, unsupported, Context};

pub(crate) struct Profile {
    pub info: vk::VideoProfileInfoKHR<'static>,
    _chain: Box<dyn Any + Send + Sync>,
}

impl Profile {
    fn build(
        operation: vk::VideoCodecOperationFlagsKHR,
        chain: Box<dyn Any + Send + Sync>,
        next: *const c_void,
    ) -> Arc<Profile> {
        let mut info = vk::VideoProfileInfoKHR::default()
            .video_codec_operation(operation)
            .chroma_subsampling(vk::VideoChromaSubsamplingFlagsKHR::TYPE_420)
            .luma_bit_depth(vk::VideoComponentBitDepthFlagsKHR::TYPE_8)
            .chroma_bit_depth(vk::VideoComponentBitDepthFlagsKHR::TYPE_8);
        info.p_next = next;
        Arc::new(Profile {
            info,
            _chain: chain,
        })
    }

    pub fn av1() -> Arc<Profile> {
        let chain = Box::new(
            vk::VideoDecodeAV1ProfileInfoKHR::default()
                .std_profile(vk::native::StdVideoAV1Profile_STD_VIDEO_AV1_PROFILE_MAIN)
                .film_grain_support(false),
        );
        let next = &*chain as *const vk::VideoDecodeAV1ProfileInfoKHR<'static> as *const c_void;
        Self::build(vk::VideoCodecOperationFlagsKHR::DECODE_AV1, chain, next)
    }

    pub fn h265(profile_idc: u32) -> Arc<Profile> {
        let chain =
            Box::new(vk::VideoDecodeH265ProfileInfoKHR::default().std_profile_idc(profile_idc));
        let next = &*chain as *const vk::VideoDecodeH265ProfileInfoKHR<'static> as *const c_void;
        Self::build(vk::VideoCodecOperationFlagsKHR::DECODE_H265, chain, next)
    }

    pub fn h264(profile_idc: u32) -> Arc<Profile> {
        let chain = Box::new(
            vk::VideoDecodeH264ProfileInfoKHR::default()
                .std_profile_idc(profile_idc)
                .picture_layout(vk::VideoDecodeH264PictureLayoutFlagsKHR::PROGRESSIVE),
        );
        let next = &*chain as *const vk::VideoDecodeH264ProfileInfoKHR<'static> as *const c_void;
        Self::build(vk::VideoCodecOperationFlagsKHR::DECODE_H264, chain, next)
    }
}

pub(crate) const FORMAT: vk::Format = vk::Format::G8_B8R8_2PLANE_420_UNORM;

pub(crate) fn full_range() -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
    }
}

pub(crate) struct Raw {
    pub image: vk::Image,
    pub memory: vk::DeviceMemory,
    pub view: vk::ImageView,
}

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Dpb,
    Output,
}

pub(crate) fn create_image(
    ctx: &Context,
    profile: &Profile,
    extent: vk::Extent2D,
    kind: Kind,
) -> Result<Raw> {
    let device = &ctx.device;
    let profiles = [profile.info];
    let mut list = vk::VideoProfileListInfoKHR::default().profiles(&profiles);
    let usage = match kind {
        Kind::Dpb => {
            vk::ImageUsageFlags::VIDEO_DECODE_DST_KHR
                | vk::ImageUsageFlags::VIDEO_DECODE_DPB_KHR
                | vk::ImageUsageFlags::TRANSFER_SRC
        }
        Kind::Output => {
            vk::ImageUsageFlags::VIDEO_DECODE_DST_KHR
                | vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_SRC
                | vk::ImageUsageFlags::TRANSFER_DST
        }
    };
    let info = vk::ImageCreateInfo::default()
        .flags(vk::ImageCreateFlags::MUTABLE_FORMAT | vk::ImageCreateFlags::EXTENDED_USAGE)
        .image_type(vk::ImageType::TYPE_2D)
        .format(FORMAT)
        .extent(vk::Extent3D {
            width: extent.width,
            height: extent.height,
            depth: 1,
        })
        .mip_levels(1)
        .array_layers(1)
        .samples(vk::SampleCountFlags::TYPE_1)
        .tiling(vk::ImageTiling::OPTIMAL)
        .usage(usage)
        .sharing_mode(vk::SharingMode::EXCLUSIVE)
        .initial_layout(vk::ImageLayout::UNDEFINED)
        .push_next(&mut list);
    let image = unsafe { device.create_image(&info, None) }
        .map_err(|e| os(e, "vkCreateImage decode image"))?;
    let requirements = unsafe { device.get_image_memory_requirements(image) };
    let fail = |e: vk::Result, what: &str, memory: Option<vk::DeviceMemory>| {
        unsafe {
            if let Some(m) = memory {
                device.free_memory(m, None);
            }
            device.destroy_image(image, None);
        }
        os(e, what)
    };
    let memory_type = ctx
        .memory_type(
            requirements.memory_type_bits,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
        )
        .ok_or_else(|| unsupported("no device local memory type for a decode image"))?;
    let allocate = vk::MemoryAllocateInfo::default()
        .allocation_size(requirements.size)
        .memory_type_index(memory_type);
    let memory = unsafe { device.allocate_memory(&allocate, None) }
        .map_err(|e| fail(e, "vkAllocateMemory decode image", None))?;
    unsafe { device.bind_image_memory(image, memory, 0) }
        .map_err(|e| fail(e, "vkBindImageMemory decode image", Some(memory)))?;
    let mut view_usage = vk::ImageViewUsageCreateInfo::default().usage(match kind {
        Kind::Dpb => {
            vk::ImageUsageFlags::VIDEO_DECODE_DPB_KHR | vk::ImageUsageFlags::VIDEO_DECODE_DST_KHR
        }
        Kind::Output => vk::ImageUsageFlags::VIDEO_DECODE_DST_KHR,
    });
    let view_info = vk::ImageViewCreateInfo::default()
        .image(image)
        .view_type(vk::ImageViewType::TYPE_2D)
        .format(FORMAT)
        .subresource_range(full_range())
        .push_next(&mut view_usage);
    let view = unsafe { device.create_image_view(&view_info, None) }
        .map_err(|e| fail(e, "vkCreateImageView decode image", Some(memory)))?;
    Ok(Raw {
        image,
        memory,
        view,
    })
}

pub(crate) fn destroy_image(ctx: &Context, raw: &Raw) {
    unsafe {
        ctx.device.destroy_image_view(raw.view, None);
        ctx.device.destroy_image(raw.image, None);
        ctx.device.free_memory(raw.memory, None);
    }
}

pub(crate) struct Pool {
    pub ctx: Arc<Context>,
    profile: Arc<Profile>,
    pub extent: vk::Extent2D,
    free: Mutex<Vec<Raw>>,
}

pub(crate) struct Pooled {
    pool: Arc<Pool>,
    raw: Option<Raw>,
}

impl Pool {
    pub fn new(ctx: &Arc<Context>, profile: &Arc<Profile>, extent: vk::Extent2D) -> Arc<Pool> {
        Arc::new(Pool {
            ctx: ctx.clone(),
            profile: profile.clone(),
            extent,
            free: Mutex::new(Vec::new()),
        })
    }

    pub fn take(self: &Arc<Self>) -> Result<Arc<Pooled>> {
        let reused = self.free.lock().expect("pool").pop();
        let raw = match reused {
            Some(raw) => raw,
            None => create_image(&self.ctx, &self.profile, self.extent, Kind::Output)?,
        };
        Ok(Arc::new(Pooled {
            pool: self.clone(),
            raw: Some(raw),
        }))
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        for raw in self.free.get_mut().expect("pool").drain(..) {
            destroy_image(&self.ctx, &raw);
        }
    }
}

impl Pooled {
    pub fn image(&self) -> vk::Image {
        self.raw.as_ref().expect("image").image
    }

    pub fn view(&self) -> vk::ImageView {
        self.raw.as_ref().expect("image").view
    }

    pub fn extent(&self) -> vk::Extent2D {
        self.pool.extent
    }

    pub fn context(&self) -> &Arc<Context> {
        &self.pool.ctx
    }
}

impl Drop for Pooled {
    fn drop(&mut self) {
        if let Some(raw) = self.raw.take() {
            self.pool.free.lock().expect("pool").push(raw);
        }
    }
}
