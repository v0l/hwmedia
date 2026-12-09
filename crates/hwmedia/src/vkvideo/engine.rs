use std::ffi::c_void;
use std::sync::Arc;

use ash::vk;

use crate::Result;

use super::context::{os, unsupported, Context};
use super::images::{create_image, destroy_image, full_range, Kind, Pooled, Profile, Raw, FORMAT};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    pub size_alignment: u64,
    pub min_extent: vk::Extent2D,
    pub max_extent: vk::Extent2D,
    pub max_dpb_slots: u32,
    pub max_active_references: u32,
    pub std_header: vk::ExtensionProperties,
}

pub(crate) fn query_limits(
    ctx: &Context,
    profile: &Profile,
    caps: &mut vk::VideoCapabilitiesKHR<'_>,
) -> Result<Limits> {
    let result = unsafe {
        (ctx.queue_instance
            .fp()
            .get_physical_device_video_capabilities_khr)(ctx.physical, &profile.info, caps)
    };
    if result != vk::Result::SUCCESS {
        return Err(unsupported(format!(
            "vkGetPhysicalDeviceVideoCapabilitiesKHR answered {result:?}"
        )));
    }
    Ok(Limits {
        size_alignment: caps
            .min_bitstream_buffer_size_alignment
            .max(caps.min_bitstream_buffer_offset_alignment)
            .max(1),
        min_extent: caps.min_coded_extent,
        max_extent: caps.max_coded_extent,
        max_dpb_slots: caps.max_dpb_slots,
        max_active_references: caps.max_active_reference_pictures,
        std_header: caps.std_header_version,
    })
}

struct Bitstream {
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    ptr: *mut u8,
    size: u64,
}

struct Slot {
    raw: Raw,
    ready: bool,
}

pub(crate) struct Engine {
    pub ctx: Arc<Context>,
    profile: Arc<Profile>,
    pub limits: Limits,
    pub extent: vk::Extent2D,
    session: vk::VideoSessionKHR,
    session_memory: Vec<vk::DeviceMemory>,
    params: vk::VideoSessionParametersKHR,
    slots: Vec<Slot>,
    decode_pool: vk::CommandPool,
    decode_buffer: vk::CommandBuffer,
    graphics_pool: vk::CommandPool,
    graphics_buffer: vk::CommandBuffer,
    fence: vk::Fence,
    bitstream: Option<Bitstream>,
    reset_pending: bool,
}

unsafe impl Send for Engine {}

pub(crate) struct Reference {
    pub slot: usize,
    pub next: *const c_void,
}

pub(crate) struct Decode<'a> {
    pub bitstream: &'a [u8],
    pub output: &'a Pooled,
    pub setup: Option<Reference>,
    pub references: &'a [Reference],
    pub picture_next: *const c_void,
}

impl Engine {
    pub fn new(
        ctx: &Arc<Context>,
        profile: &Arc<Profile>,
        limits: Limits,
        extent: vk::Extent2D,
        slot_count: u32,
        max_active_references: u32,
    ) -> Result<Engine> {
        let info = vk::VideoSessionCreateInfoKHR::default()
            .queue_family_index(ctx.decode_family)
            .video_profile(&profile.info)
            .picture_format(FORMAT)
            .max_coded_extent(extent)
            .reference_picture_format(FORMAT)
            .max_dpb_slots(slot_count)
            .max_active_reference_pictures(max_active_references)
            .std_header_version(&limits.std_header);
        let mut session = vk::VideoSessionKHR::null();
        let result = unsafe {
            (ctx.queue_fns.fp().create_video_session_khr)(
                ctx.device.handle(),
                &info,
                std::ptr::null(),
                &mut session,
            )
        };
        if result != vk::Result::SUCCESS {
            return Err(os(result, "vkCreateVideoSessionKHR"));
        }
        let mut engine = Engine {
            ctx: ctx.clone(),
            profile: profile.clone(),
            limits,
            extent,
            session,
            session_memory: Vec::new(),
            params: vk::VideoSessionParametersKHR::null(),
            slots: Vec::new(),
            decode_pool: vk::CommandPool::null(),
            decode_buffer: vk::CommandBuffer::null(),
            graphics_pool: vk::CommandPool::null(),
            graphics_buffer: vk::CommandBuffer::null(),
            fence: vk::Fence::null(),
            bitstream: None,
            reset_pending: true,
        };
        engine.bind_memory()?;
        for _ in 0..slot_count {
            let raw = create_image(ctx, profile, extent, Kind::Dpb)?;
            engine.slots.push(Slot { raw, ready: false });
        }
        engine.create_commands()?;
        Ok(engine)
    }

    fn bind_memory(&mut self) -> Result<()> {
        let ctx = self.ctx.clone();
        let fns = ctx.queue_fns.fp();
        let mut count = 0u32;
        let result = unsafe {
            (fns.get_video_session_memory_requirements_khr)(
                ctx.device.handle(),
                self.session,
                &mut count,
                std::ptr::null_mut(),
            )
        };
        if result != vk::Result::SUCCESS {
            return Err(os(result, "vkGetVideoSessionMemoryRequirementsKHR count"));
        }
        let mut requirements =
            vec![vk::VideoSessionMemoryRequirementsKHR::default(); count as usize];
        let result = unsafe {
            (fns.get_video_session_memory_requirements_khr)(
                ctx.device.handle(),
                self.session,
                &mut count,
                requirements.as_mut_ptr(),
            )
        };
        if result != vk::Result::SUCCESS {
            return Err(os(result, "vkGetVideoSessionMemoryRequirementsKHR"));
        }
        let mut binds = Vec::new();
        for r in &requirements {
            let bits = r.memory_requirements.memory_type_bits;
            let memory_type = ctx
                .memory_type(bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)
                .or_else(|| ctx.memory_type(bits, vk::MemoryPropertyFlags::empty()))
                .ok_or_else(|| unsupported("no memory type for the video session"))?;
            let allocate = vk::MemoryAllocateInfo::default()
                .allocation_size(r.memory_requirements.size)
                .memory_type_index(memory_type);
            let memory = unsafe { ctx.device.allocate_memory(&allocate, None) }
                .map_err(|e| os(e, "vkAllocateMemory video session"))?;
            self.session_memory.push(memory);
            binds.push(
                vk::BindVideoSessionMemoryInfoKHR::default()
                    .memory_bind_index(r.memory_bind_index)
                    .memory(memory)
                    .memory_offset(0)
                    .memory_size(r.memory_requirements.size),
            );
        }
        let result = unsafe {
            (fns.bind_video_session_memory_khr)(
                ctx.device.handle(),
                self.session,
                binds.len() as u32,
                binds.as_ptr(),
            )
        };
        if result != vk::Result::SUCCESS {
            return Err(os(result, "vkBindVideoSessionMemoryKHR"));
        }
        Ok(())
    }

    fn create_commands(&mut self) -> Result<()> {
        let device = &self.ctx.device;
        let make = |family: u32| -> Result<(vk::CommandPool, vk::CommandBuffer)> {
            let pool = unsafe {
                device.create_command_pool(
                    &vk::CommandPoolCreateInfo::default()
                        .queue_family_index(family)
                        .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                    None,
                )
            }
            .map_err(|e| os(e, "vkCreateCommandPool"))?;
            let buffer = unsafe {
                device.allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )
            }
            .map_err(|e| os(e, "vkAllocateCommandBuffers"))?[0];
            Ok((pool, buffer))
        };
        let (pool, buffer) = make(self.ctx.decode_family)?;
        self.decode_pool = pool;
        self.decode_buffer = buffer;
        let (pool, buffer) = make(self.ctx.graphics_family)?;
        self.graphics_pool = pool;
        self.graphics_buffer = buffer;
        self.fence = unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None) }
            .map_err(|e| os(e, "vkCreateFence"))?;
        Ok(())
    }

    pub fn replace_params(&mut self, next: *const c_void) -> Result<()> {
        let ctx = self.ctx.clone();
        let mut info =
            vk::VideoSessionParametersCreateInfoKHR::default().video_session(self.session);
        info.p_next = next;
        let mut created = vk::VideoSessionParametersKHR::null();
        let result = unsafe {
            (ctx.queue_fns.fp().create_video_session_parameters_khr)(
                ctx.device.handle(),
                &info,
                std::ptr::null(),
                &mut created,
            )
        };
        if result != vk::Result::SUCCESS {
            return Err(os(result, "vkCreateVideoSessionParametersKHR"));
        }
        if self.params != vk::VideoSessionParametersKHR::null() {
            unsafe {
                (ctx.queue_fns.fp().destroy_video_session_parameters_khr)(
                    ctx.device.handle(),
                    self.params,
                    std::ptr::null(),
                )
            };
        }
        self.params = created;
        Ok(())
    }

    fn ensure_bitstream(&mut self, needed: u64) -> Result<()> {
        if self.bitstream.as_ref().is_some_and(|b| b.size >= needed) {
            return Ok(());
        }
        self.release_bitstream();
        let device = &self.ctx.device;
        let size = needed.next_power_of_two().max(1 << 16);
        let profiles = [self.profile.info];
        let mut list = vk::VideoProfileListInfoKHR::default().profiles(&profiles);
        let info = vk::BufferCreateInfo::default()
            .size(size)
            .usage(vk::BufferUsageFlags::VIDEO_DECODE_SRC_KHR)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .push_next(&mut list);
        let buffer = unsafe { device.create_buffer(&info, None) }
            .map_err(|e| os(e, "vkCreateBuffer bitstream"))?;
        let requirements = unsafe { device.get_buffer_memory_requirements(buffer) };
        let wanted = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        let memory_type = self
            .ctx
            .memory_type(requirements.memory_type_bits, wanted)
            .ok_or_else(|| unsupported("no host visible memory for the bitstream buffer"))?;
        let allocate = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(memory_type);
        let memory = unsafe { device.allocate_memory(&allocate, None) }
            .map_err(|e| os(e, "vkAllocateMemory bitstream"))?;
        unsafe { device.bind_buffer_memory(buffer, memory, 0) }
            .map_err(|e| os(e, "vkBindBufferMemory bitstream"))?;
        let ptr =
            unsafe { device.map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty()) }
                .map_err(|e| os(e, "vkMapMemory bitstream"))?;
        self.bitstream = Some(Bitstream {
            buffer,
            memory,
            ptr: ptr.cast(),
            size,
        });
        Ok(())
    }

    fn release_bitstream(&mut self) {
        if let Some(b) = self.bitstream.take() {
            unsafe {
                self.ctx.device.unmap_memory(b.memory);
                self.ctx.device.destroy_buffer(b.buffer, None);
                self.ctx.device.free_memory(b.memory, None);
            }
        }
    }

    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    pub fn reset(&mut self) {
        self.reset_pending = true;
        for slot in &mut self.slots {
            slot.ready = false;
        }
    }

    fn picture(&self, view: vk::ImageView) -> vk::VideoPictureResourceInfoKHR<'static> {
        vk::VideoPictureResourceInfoKHR::default()
            .coded_offset(vk::Offset2D { x: 0, y: 0 })
            .coded_extent(self.extent)
            .base_array_layer(0)
            .image_view_binding(view)
    }

    fn begin(&self, cb: vk::CommandBuffer) -> Result<()> {
        let device = &self.ctx.device;
        unsafe {
            device
                .reset_command_buffer(cb, vk::CommandBufferResetFlags::empty())
                .map_err(|e| os(e, "vkResetCommandBuffer"))?;
            device
                .begin_command_buffer(
                    cb,
                    &vk::CommandBufferBeginInfo::default()
                        .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )
                .map_err(|e| os(e, "vkBeginCommandBuffer"))
        }
    }

    fn submit(&self, queue: vk::Queue, cb: vk::CommandBuffer, what: &str) -> Result<()> {
        let device = &self.ctx.device;
        unsafe {
            device
                .end_command_buffer(cb)
                .map_err(|e| os(e, "vkEndCommandBuffer"))?;
            let buffers = [cb];
            let submit = vk::SubmitInfo::default().command_buffers(&buffers);
            device
                .queue_submit(queue, &[submit], self.fence)
                .map_err(|e| os(e, what))?;
            let waited = device.wait_for_fences(&[self.fence], true, 10_000_000_000);
            device
                .reset_fences(&[self.fence])
                .map_err(|e| os(e, "vkResetFences"))?;
            waited.map_err(|e| os(e, what))
        }
    }

    pub fn decode(&mut self, request: &Decode<'_>) -> Result<()> {
        let length = request.bitstream.len();
        let aligned = (length as u64).next_multiple_of(self.limits.size_alignment);
        self.ensure_bitstream(aligned)?;
        let bitstream = self.bitstream.as_ref().expect("bitstream");
        unsafe {
            std::ptr::write_bytes(bitstream.ptr, 0, bitstream.size as usize);
            std::ptr::copy_nonoverlapping(request.bitstream.as_ptr(), bitstream.ptr, length);
            std::ptr::write_bytes(bitstream.ptr.add(length), 0, aligned as usize - length);
        }
        let buffer_handle = bitstream.buffer;
        let ctx = self.ctx.clone();
        let device = &ctx.device;
        let cb = self.decode_buffer;
        self.begin(cb)?;

        let output_image = request.output.image();
        let direct = request.setup.is_none();
        let decode_layout = if direct {
            vk::ImageLayout::VIDEO_DECODE_DST_KHR
        } else {
            vk::ImageLayout::TRANSFER_DST_OPTIMAL
        };
        let mut before = vec![barrier(
            output_image,
            vk::ImageLayout::UNDEFINED,
            decode_layout,
            vk::QUEUE_FAMILY_IGNORED,
            vk::QUEUE_FAMILY_IGNORED,
            vk::AccessFlags::empty(),
            vk::AccessFlags::MEMORY_WRITE,
        )];
        if let Some(setup) = &request.setup {
            let slot = &mut self.slots[setup.slot];
            if !slot.ready {
                slot.ready = true;
                before.push(barrier(
                    slot.raw.image,
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::VIDEO_DECODE_DPB_KHR,
                    vk::QUEUE_FAMILY_IGNORED,
                    vk::QUEUE_FAMILY_IGNORED,
                    vk::AccessFlags::empty(),
                    vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE,
                ));
            }
        }
        unsafe {
            device.cmd_pipeline_barrier(
                cb,
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &before,
            );
        }

        let reference_pictures: Vec<_> = request
            .references
            .iter()
            .map(|r| self.picture(self.slots[r.slot].raw.view))
            .collect();
        let setup_picture = request
            .setup
            .as_ref()
            .map(|s| self.picture(self.slots[s.slot].raw.view));
        let output_picture = self.picture(request.output.view());
        let reference_slots = || {
            let mut out: Vec<vk::VideoReferenceSlotInfoKHR<'_>> = Vec::new();
            for (r, picture) in request.references.iter().zip(&reference_pictures) {
                let mut slot = vk::VideoReferenceSlotInfoKHR::default()
                    .slot_index(r.slot as i32)
                    .picture_resource(picture);
                slot.p_next = r.next;
                out.push(slot);
            }
            out
        };
        let mut begin_slots = reference_slots();
        if let (Some(setup), Some(picture)) = (&request.setup, &setup_picture) {
            let mut slot = vk::VideoReferenceSlotInfoKHR::default()
                .slot_index(-1)
                .picture_resource(picture);
            slot.p_next = setup.next;
            begin_slots.push(slot);
        }
        let begin = vk::VideoBeginCodingInfoKHR::default()
            .video_session(self.session)
            .video_session_parameters(self.params)
            .reference_slots(&begin_slots);
        let queue_fns = ctx.queue_fns.fp();
        unsafe { (queue_fns.cmd_begin_video_coding_khr)(cb, &begin) };
        if self.reset_pending {
            self.reset_pending = false;
            let control = vk::VideoCodingControlInfoKHR::default()
                .flags(vk::VideoCodingControlFlagsKHR::RESET);
            unsafe { (queue_fns.cmd_control_video_coding_khr)(cb, &control) };
        }
        let decode_slots = reference_slots();
        let setup_slot = match (&request.setup, &setup_picture) {
            (Some(setup), Some(picture)) => {
                let mut slot = vk::VideoReferenceSlotInfoKHR::default()
                    .slot_index(setup.slot as i32)
                    .picture_resource(picture);
                slot.p_next = setup.next;
                Some(slot)
            }
            _ => None,
        };
        let destination = setup_picture.unwrap_or(output_picture);
        let mut decode = vk::VideoDecodeInfoKHR::default()
            .src_buffer(buffer_handle)
            .src_buffer_offset(0)
            .src_buffer_range(aligned)
            .dst_picture_resource(destination)
            .reference_slots(&decode_slots);
        decode.p_next = request.picture_next;
        if let Some(slot) = setup_slot.as_ref() {
            decode.p_setup_reference_slot = slot;
        }
        unsafe { (ctx.decode_fns.fp().cmd_decode_video_khr)(cb, &decode) };
        let end = vk::VideoEndCodingInfoKHR::default();
        unsafe { (queue_fns.cmd_end_video_coding_khr)(cb, &end) };

        if let Some(setup) = &request.setup {
            let slot_image = self.slots[setup.slot].raw.image;
            let to_source = barrier(
                slot_image,
                vk::ImageLayout::VIDEO_DECODE_DPB_KHR,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                vk::QUEUE_FAMILY_IGNORED,
                vk::QUEUE_FAMILY_IGNORED,
                vk::AccessFlags::MEMORY_WRITE,
                vk::AccessFlags::TRANSFER_READ,
            );
            let to_destination = barrier(
                output_image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::QUEUE_FAMILY_IGNORED,
                vk::QUEUE_FAMILY_IGNORED,
                vk::AccessFlags::empty(),
                vk::AccessFlags::TRANSFER_WRITE,
            );
            let regions: Vec<vk::ImageCopy> = [
                (vk::ImageAspectFlags::PLANE_0, 1u32),
                (vk::ImageAspectFlags::PLANE_1, 2u32),
            ]
            .iter()
            .map(|(aspect, shrink)| {
                let layers = vk::ImageSubresourceLayers {
                    aspect_mask: *aspect,
                    mip_level: 0,
                    base_array_layer: 0,
                    layer_count: 1,
                };
                vk::ImageCopy {
                    src_subresource: layers,
                    src_offset: vk::Offset3D::default(),
                    dst_subresource: layers,
                    dst_offset: vk::Offset3D::default(),
                    extent: vk::Extent3D {
                        width: self.extent.width / shrink,
                        height: self.extent.height / shrink,
                        depth: 1,
                    },
                }
            })
            .collect();
            let back = barrier(
                slot_image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                vk::ImageLayout::VIDEO_DECODE_DPB_KHR,
                vk::QUEUE_FAMILY_IGNORED,
                vk::QUEUE_FAMILY_IGNORED,
                vk::AccessFlags::TRANSFER_READ,
                vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE,
            );
            unsafe {
                device.cmd_pipeline_barrier(
                    cb,
                    vk::PipelineStageFlags::ALL_COMMANDS,
                    vk::PipelineStageFlags::ALL_COMMANDS,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[to_source, to_destination],
                );
                device.cmd_copy_image(
                    cb,
                    slot_image,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    output_image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &regions,
                );
                device.cmd_pipeline_barrier(
                    cb,
                    vk::PipelineStageFlags::ALL_COMMANDS,
                    vk::PipelineStageFlags::ALL_COMMANDS,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[back],
                );
            }
        }
        let release = barrier(
            output_image,
            decode_layout,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            ctx.decode_family,
            ctx.graphics_family,
            vk::AccessFlags::MEMORY_WRITE | vk::AccessFlags::TRANSFER_WRITE,
            vk::AccessFlags::empty(),
        );
        unsafe {
            device.cmd_pipeline_barrier(
                cb,
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[release],
            );
        }
        let queue = *ctx.decode_queue.lock().expect("queue");
        self.submit(queue, cb, "decode submit")?;

        let acquire = barrier(
            output_image,
            decode_layout,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            ctx.decode_family,
            ctx.graphics_family,
            vk::AccessFlags::empty(),
            vk::AccessFlags::SHADER_READ | vk::AccessFlags::TRANSFER_READ,
        );
        let gb = self.graphics_buffer;
        self.begin(gb)?;
        unsafe {
            device.cmd_pipeline_barrier(
                gb,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[acquire],
            );
        }
        self.submit(ctx.graphics_queue, gb, "acquire on graphics queue")
    }
}

fn barrier(
    image: vk::Image,
    old: vk::ImageLayout,
    new: vk::ImageLayout,
    src_family: u32,
    dst_family: u32,
    src_access: vk::AccessFlags,
    dst_access: vk::AccessFlags,
) -> vk::ImageMemoryBarrier<'static> {
    vk::ImageMemoryBarrier::default()
        .src_access_mask(src_access)
        .dst_access_mask(dst_access)
        .old_layout(old)
        .new_layout(new)
        .src_queue_family_index(src_family)
        .dst_queue_family_index(dst_family)
        .image(image)
        .subresource_range(full_range())
}

impl Drop for Engine {
    fn drop(&mut self) {
        let ctx = self.ctx.clone();
        let device = &ctx.device;
        unsafe {
            let _ = device.device_wait_idle();
            self.release_bitstream();
            if self.fence != vk::Fence::null() {
                device.destroy_fence(self.fence, None);
            }
            for pool in [self.decode_pool, self.graphics_pool] {
                if pool != vk::CommandPool::null() {
                    device.destroy_command_pool(pool, None);
                }
            }
            if self.params != vk::VideoSessionParametersKHR::null() {
                (ctx.queue_fns.fp().destroy_video_session_parameters_khr)(
                    device.handle(),
                    self.params,
                    std::ptr::null(),
                );
            }
            for slot in self.slots.drain(..) {
                destroy_image(&ctx, &slot.raw);
            }
            if self.session != vk::VideoSessionKHR::null() {
                (ctx.queue_fns.fp().destroy_video_session_khr)(
                    device.handle(),
                    self.session,
                    std::ptr::null(),
                );
            }
            for memory in self.session_memory.drain(..) {
                device.free_memory(memory, None);
            }
        }
    }
}
