use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::{Arc, Mutex};

use ash::vk;
use cudarc::driver::sys::{
    cuMemAddressFree, cuMemAddressReserve, cuMemCreate, cuMemExportToShareableHandle,
    cuMemFreeHost, cuMemGetAllocationGranularity, cuMemHostAlloc, cuMemMap, cuMemRelease,
    cuMemSetAccess, cuMemUnmap, cuMemcpy2DAsync_v2, cuStreamCreate, cuStreamDestroy_v2,
    cuStreamSynchronize, CUdeviceptr, CUmemAccessDesc, CUmemAccess_flags,
    CUmemAllocationGranularity_flags, CUmemAllocationHandleType, CUmemAllocationProp,
    CUmemAllocationType, CUmemLocationType, CUmemorytype, CUresult, CUstream, CUDA_MEMCPY2D,
};
use cudarc::driver::CudaContext;
use wgpu::hal::api::Vulkan;

use super::bridge::{BridgeRoute, BridgeStats, Lease, Path, Router};
use super::decoder::ContextScope;
use crate::wgpu_import::{planes_of, ImportedFrame, ImportedPlane};
use crate::{
    ColorSpace, CudaDeviceFrame, Error, ErrorKind, HdrMetadata, Layer, PixelFormat, VideoFrame,
};

fn driver(result: CUresult, what: &str) -> Result<(), Error> {
    if result == CUresult::CUDA_SUCCESS {
        Ok(())
    } else {
        Err(Error::new(
            Layer::Os,
            ErrorKind::Platform(result as i64),
            format!("{what}: {result:?}"),
        ))
    }
}

fn vulkan(code: vk::Result, what: &str) -> Error {
    Error::new(
        Layer::Os,
        ErrorKind::Platform(i64::from(code.as_raw())),
        format!("{what}: {code}"),
    )
}

struct Cuda {
    context: Arc<CudaContext>,
    stream: Mutex<CUstream>,
}

unsafe impl Send for Cuda {}
unsafe impl Sync for Cuda {}

impl Cuda {
    fn new(context: Arc<CudaContext>) -> Result<Self, Error> {
        let _scope = ContextScope::enter(&context);
        let mut stream = std::ptr::null_mut();
        driver(
            unsafe { cuStreamCreate(&mut stream, 0) },
            "cuStreamCreate failed",
        )?;
        Ok(Self {
            context,
            stream: Mutex::new(stream),
        })
    }

    fn copy_planes(&self, frame: &CudaDeviceFrame, targets: [Target; 2]) -> Result<(), Error> {
        let stream = self.stream.lock().unwrap();
        let _scope = ContextScope::enter(&self.context);
        for (index, target) in targets.iter().enumerate() {
            let plane = &frame.planes[index];
            if plane.width_bytes > target.pitch {
                return Err(Error::unsupported(
                    Layer::Os,
                    "the destination row is narrower than the frame row",
                ));
            }
            let copy = CUDA_MEMCPY2D {
                srcXInBytes: 0,
                srcY: 0,
                srcMemoryType: CUmemorytype::CU_MEMORYTYPE_DEVICE,
                srcHost: std::ptr::null(),
                srcDevice: frame.device_ptr + plane.offset as u64,
                srcArray: std::ptr::null_mut(),
                srcPitch: frame.pitch,
                dstXInBytes: 0,
                dstY: 0,
                dstMemoryType: target.memory_type,
                dstHost: target.host,
                dstDevice: target.device,
                dstArray: std::ptr::null_mut(),
                dstPitch: target.pitch,
                WidthInBytes: plane.width_bytes,
                Height: plane.rows,
            };
            driver(
                unsafe { cuMemcpy2DAsync_v2(&copy, *stream) },
                "cuMemcpy2D from the decoded surface failed",
            )?;
        }
        driver(
            unsafe { cuStreamSynchronize(*stream) },
            "cuStreamSynchronize failed",
        )
    }
}

impl Drop for Cuda {
    fn drop(&mut self) {
        let _scope = ContextScope::enter(&self.context);
        let stream = *self.stream.lock().unwrap();
        unsafe { cuStreamDestroy_v2(stream) };
    }
}

struct Target {
    memory_type: CUmemorytype,
    device: CUdeviceptr,
    host: *mut std::ffi::c_void,
    pitch: usize,
}

struct DeviceMemory {
    context: Arc<CudaContext>,
    handle: u64,
    va: CUdeviceptr,
    size: usize,
    mapped: bool,
    reserved: bool,
}

unsafe impl Send for DeviceMemory {}
unsafe impl Sync for DeviceMemory {}

impl Drop for DeviceMemory {
    fn drop(&mut self) {
        let _scope = ContextScope::enter(&self.context);
        if self.mapped {
            unsafe { cuMemUnmap(self.va, self.size) };
        }
        if self.reserved {
            unsafe { cuMemAddressFree(self.va, self.size) };
        }
        if self.handle != 0 {
            unsafe { cuMemRelease(self.handle) };
        }
    }
}

struct PinnedHost {
    context: Arc<CudaContext>,
    ptr: *mut std::ffi::c_void,
}

unsafe impl Send for PinnedHost {}
unsafe impl Sync for PinnedHost {}

impl Drop for PinnedHost {
    fn drop(&mut self) {
        let _scope = ContextScope::enter(&self.context);
        unsafe { cuMemFreeHost(self.ptr) };
    }
}

enum Storage {
    Opaque {
        luma: DeviceMemory,
        luma_pitch: usize,
        chroma: DeviceMemory,
        chroma_pitch: usize,
    },
    Pinned {
        host: PinnedHost,
        bytes: usize,
    },
}

pub(crate) struct Slot {
    luma: wgpu::Texture,
    chroma: wgpu::Texture,
    storage: Storage,
}

struct OpaqueImage {
    texture: wgpu::Texture,
    memory: DeviceMemory,
    pitch: usize,
}

struct OpaquePath {
    cuda: Arc<Cuda>,
    device: wgpu::Device,
}

fn plane_extent(width: u32, height: u32) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    }
}

impl OpaquePath {
    fn image(
        &self,
        format: wgpu::TextureFormat,
        vk_format: vk::Format,
        width: u32,
        height: u32,
    ) -> Result<OpaqueImage, Error> {
        let hal = unsafe { self.device.as_hal::<Vulkan>() }
            .ok_or_else(|| Error::unsupported(Layer::Backend, "the wgpu device is not Vulkan"))?;
        let raw = hal.raw_device().clone();
        let instance = hal.shared_instance().raw_instance();
        let mut external = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::OPAQUE_FD);
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(vk_format)
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::LINEAR)
            .usage(vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_SRC)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::PREINITIALIZED)
            .push_next(&mut external);
        let image = unsafe { raw.create_image(&info, None) }
            .map_err(|e| vulkan(e, "vkCreateImage linear external"))?;
        let destroy_image = |image| unsafe { raw.destroy_image(image, None) };
        let requirements = unsafe { raw.get_image_memory_requirements(image) };
        let layout = unsafe {
            raw.get_image_subresource_layout(
                image,
                vk::ImageSubresource {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    mip_level: 0,
                    array_layer: 0,
                },
            )
        };

        let (memory, fd) = match self.export(requirements.size as usize) {
            Ok(pair) => pair,
            Err(e) => {
                destroy_image(image);
                return Err(e);
            }
        };
        let size = memory.size;
        let properties =
            unsafe { instance.get_physical_device_memory_properties(hal.raw_physical_device()) };
        let local = vk::MemoryPropertyFlags::DEVICE_LOCAL;
        let types: Vec<u32> = (0..properties.memory_type_count)
            .filter(|i| requirements.memory_type_bits & (1 << i) != 0)
            .collect();
        let ordered = types
            .iter()
            .copied()
            .filter(|i| {
                properties.memory_types[*i as usize]
                    .property_flags
                    .contains(local)
            })
            .chain(types.iter().copied());
        let mut allocated = None;
        let mut errors = Vec::new();
        for index in ordered {
            let duplicate = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
            if duplicate < 0 {
                errors.push(format!("type {index}: the descriptor cannot be duplicated"));
                continue;
            }
            let mut import = vk::ImportMemoryFdInfoKHR::default()
                .handle_type(vk::ExternalMemoryHandleTypeFlags::OPAQUE_FD)
                .fd(duplicate);
            let allocate = vk::MemoryAllocateInfo::default()
                .allocation_size(size as u64)
                .memory_type_index(index)
                .push_next(&mut import);
            match unsafe { raw.allocate_memory(&allocate, None) } {
                Ok(m) => {
                    allocated = Some(m);
                    break;
                }
                Err(e) => {
                    unsafe { libc::close(duplicate) };
                    errors.push(format!("type {index}: {e}"));
                }
            }
        }
        let Some(vk_memory) = allocated else {
            destroy_image(image);
            return Err(Error::unsupported(
                Layer::Os,
                format!("no Vulkan memory type imports the CUDA fd: {errors:?}"),
            ));
        };
        if let Err(e) = unsafe { raw.bind_image_memory(image, vk_memory, 0) } {
            destroy_image(image);
            unsafe { raw.free_memory(vk_memory, None) };
            return Err(vulkan(e, "vkBindImageMemory"));
        }
        if let Err(e) = prepare(&hal, image) {
            destroy_image(image);
            unsafe { raw.free_memory(vk_memory, None) };
            return Err(e);
        }
        let extent = plane_extent(width, height);
        let hal_desc = wgpu::hal::TextureDescriptor {
            label: Some("hwmedia opaque plane"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUses::RESOURCE | wgpu::TextureUses::COPY_SRC,
            memory_flags: wgpu::hal::MemoryFlags::empty(),
            view_formats: Vec::new(),
        };
        let cleanup_device = raw.clone();
        let cleanup: wgpu::hal::DropCallback = Box::new(move || unsafe {
            cleanup_device.destroy_image(image, None);
            cleanup_device.free_memory(vk_memory, None);
        });
        let hal_texture = unsafe {
            hal.texture_from_raw(
                image,
                &hal_desc,
                Some(cleanup),
                wgpu::hal::vulkan::TextureMemory::External,
            )
        };
        let texture = unsafe {
            self.device.create_texture_from_hal::<Vulkan>(
                hal_texture,
                &wgpu::TextureDescriptor {
                    label: Some("hwmedia opaque plane"),
                    size: extent,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                },
                wgpu::TextureUses::RESOURCE,
            )
        };
        Ok(OpaqueImage {
            texture,
            memory,
            pitch: layout.row_pitch as usize,
        })
    }

    fn export(&self, wanted: usize) -> Result<(DeviceMemory, OwnedFd), Error> {
        let context = &self.cuda.context;
        let _scope = ContextScope::enter(context);
        let mut prop: CUmemAllocationProp = unsafe { std::mem::zeroed() };
        prop.type_ = CUmemAllocationType::CU_MEM_ALLOCATION_TYPE_PINNED;
        prop.requestedHandleTypes =
            CUmemAllocationHandleType::CU_MEM_HANDLE_TYPE_POSIX_FILE_DESCRIPTOR;
        prop.location.type_ = CUmemLocationType::CU_MEM_LOCATION_TYPE_DEVICE;
        prop.location.id = context.cu_device();
        let mut granularity = 0usize;
        driver(
            unsafe {
                cuMemGetAllocationGranularity(
                    &mut granularity,
                    &prop,
                    CUmemAllocationGranularity_flags::CU_MEM_ALLOC_GRANULARITY_MINIMUM,
                )
            },
            "cuMemGetAllocationGranularity",
        )?;
        let size = wanted.next_multiple_of(granularity.max(1));
        let mut memory = DeviceMemory {
            context: context.clone(),
            handle: 0,
            va: 0,
            size,
            mapped: false,
            reserved: false,
        };
        driver(
            unsafe { cuMemCreate(&mut memory.handle, size, &prop, 0) },
            "cuMemCreate",
        )?;
        driver(
            unsafe { cuMemAddressReserve(&mut memory.va, size, 0, 0, 0) },
            "cuMemAddressReserve",
        )?;
        memory.reserved = true;
        driver(
            unsafe { cuMemMap(memory.va, size, 0, memory.handle, 0) },
            "cuMemMap",
        )?;
        memory.mapped = true;
        let access = CUmemAccessDesc {
            location: prop.location,
            flags: CUmemAccess_flags::CU_MEM_ACCESS_FLAGS_PROT_READWRITE,
        };
        driver(
            unsafe { cuMemSetAccess(memory.va, size, &access, 1) },
            "cuMemSetAccess",
        )?;
        let mut shareable: i32 = -1;
        driver(
            unsafe {
                cuMemExportToShareableHandle(
                    (&mut shareable as *mut i32).cast(),
                    memory.handle,
                    CUmemAllocationHandleType::CU_MEM_HANDLE_TYPE_POSIX_FILE_DESCRIPTOR,
                    0,
                )
            },
            "cuMemExportToShareableHandle",
        )?;
        Ok((memory, unsafe { OwnedFd::from_raw_fd(shareable) }))
    }
}

fn prepare(hal: &wgpu::hal::vulkan::Device, image: vk::Image) -> Result<(), Error> {
    let raw = hal.raw_device();
    let barrier = vk::ImageMemoryBarrier::default()
        .src_access_mask(vk::AccessFlags::empty())
        .dst_access_mask(vk::AccessFlags::SHADER_READ | vk::AccessFlags::TRANSFER_READ)
        .old_layout(vk::ImageLayout::PREINITIALIZED)
        .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .image(image)
        .subresource_range(vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: 1,
        });
    let pool = unsafe {
        raw.create_command_pool(
            &vk::CommandPoolCreateInfo::default().queue_family_index(hal.queue_family_index()),
            None,
        )
    }
    .map_err(|e| vulkan(e, "vkCreateCommandPool"))?;
    let result = (|| unsafe {
        let buffer = raw
            .allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .command_buffer_count(1),
            )
            .map_err(|e| vulkan(e, "vkAllocateCommandBuffers"))?[0];
        raw.begin_command_buffer(buffer, &vk::CommandBufferBeginInfo::default())
            .map_err(|e| vulkan(e, "vkBeginCommandBuffer"))?;
        raw.cmd_pipeline_barrier(
            buffer,
            vk::PipelineStageFlags::TOP_OF_PIPE,
            vk::PipelineStageFlags::ALL_COMMANDS,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[barrier],
        );
        raw.end_command_buffer(buffer)
            .map_err(|e| vulkan(e, "vkEndCommandBuffer"))?;
        let fence = raw
            .create_fence(&vk::FenceCreateInfo::default(), None)
            .map_err(|e| vulkan(e, "vkCreateFence"))?;
        let buffers = [buffer];
        let waited = raw
            .queue_submit(
                hal.raw_queue(),
                &[vk::SubmitInfo::default().command_buffers(&buffers)],
                fence,
            )
            .and_then(|_| raw.wait_for_fences(&[fence], true, u64::MAX));
        raw.destroy_fence(fence, None);
        waited.map_err(|e| vulkan(e, "layout transition"))
    })();
    unsafe { raw.destroy_command_pool(pool, None) };
    result
}

fn plane_table(
    device: &wgpu::Device,
    format: PixelFormat,
) -> Result<&'static crate::wgpu_import::Planes, Error> {
    let planes = planes_of(format).ok_or_else(|| {
        Error::unsupported(
            Layer::Backend,
            format!("{format:?} CUDA frames are not bridged"),
        )
    })?;
    if !device.features().contains(planes.feature) {
        return Err(Error::unsupported(
            Layer::Backend,
            format!(
                "the wgpu device was opened without {:?}, which {format:?} planes need",
                planes.feature
            ),
        ));
    }
    Ok(planes)
}

fn row_bytes(format: wgpu::TextureFormat, width: u32) -> Result<usize, Error> {
    let texel = format.block_copy_size(None).ok_or_else(|| {
        Error::unsupported(Layer::Backend, format!("{format:?} has no texel size"))
    })?;
    Ok(width as usize * texel as usize)
}

impl Path<Slot> for OpaquePath {
    fn create(&self, format: PixelFormat, width: u32, height: u32) -> Result<Slot, Error> {
        if !self
            .device
            .features()
            .contains(wgpu::Features::VULKAN_EXTERNAL_MEMORY_FD)
        {
            return Err(Error::unsupported(
                Layer::Backend,
                "the wgpu device was opened without VULKAN_EXTERNAL_MEMORY_FD",
            ));
        }
        let planes = plane_table(&self.device, format)?;
        let [luma, chroma] = [&planes.luma, &planes.chroma].map(|plane| {
            self.image(
                plane.wgpu,
                plane.vk,
                width.div_ceil(plane.shrink),
                height.div_ceil(plane.shrink),
            )
        });
        let (luma, chroma) = (luma?, chroma?);
        Ok(Slot {
            luma: luma.texture,
            chroma: chroma.texture,
            storage: Storage::Opaque {
                luma: luma.memory,
                luma_pitch: luma.pitch,
                chroma: chroma.memory,
                chroma_pitch: chroma.pitch,
            },
        })
    }

    fn fill(&self, slot: &mut Slot, frame: &CudaDeviceFrame) -> Result<(), Error> {
        let Storage::Opaque {
            luma,
            luma_pitch,
            chroma,
            chroma_pitch,
        } = &slot.storage
        else {
            return Err(Error::invalid_state("not an opaque fd slot"));
        };
        let target = |memory: &DeviceMemory, pitch: usize| Target {
            memory_type: CUmemorytype::CU_MEMORYTYPE_DEVICE,
            device: memory.va,
            host: std::ptr::null_mut(),
            pitch,
        };
        self.cuda.copy_planes(
            frame,
            [target(luma, *luma_pitch), target(chroma, *chroma_pitch)],
        )
    }
}

struct PinnedPath {
    cuda: Arc<Cuda>,
    device: wgpu::Device,
    queue: wgpu::Queue,
}

fn host_texture(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    w: u32,
    h: u32,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("hwmedia pinned plane"),
        size: plane_extent(w, h),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

impl Path<Slot> for PinnedPath {
    fn create(&self, format: PixelFormat, width: u32, height: u32) -> Result<Slot, Error> {
        let planes = plane_table(&self.device, format)?;
        let [luma, chroma] = [&planes.luma, &planes.chroma].map(|plane| {
            (
                plane.wgpu,
                width.div_ceil(plane.shrink),
                height.div_ceil(plane.shrink),
            )
        });
        let bytes = row_bytes(luma.0, luma.1)? * luma.2 as usize
            + row_bytes(chroma.0, chroma.1)? * chroma.2 as usize;
        let context = self.cuda.context.clone();
        let _scope = ContextScope::enter(&context);
        let mut ptr = std::ptr::null_mut();
        driver(
            unsafe { cuMemHostAlloc(&mut ptr, bytes, 0) },
            "cuMemHostAlloc failed",
        )?;
        Ok(Slot {
            luma: host_texture(&self.device, luma.0, luma.1, luma.2),
            chroma: host_texture(&self.device, chroma.0, chroma.1, chroma.2),
            storage: Storage::Pinned {
                host: PinnedHost { context, ptr },
                bytes,
            },
        })
    }

    fn fill(&self, slot: &mut Slot, frame: &CudaDeviceFrame) -> Result<(), Error> {
        let Storage::Pinned { host, bytes } = &slot.storage else {
            return Err(Error::invalid_state("not a pinned CPU slot"));
        };
        let luma_pitch = row_bytes(slot.luma.format(), slot.luma.width())?;
        let chroma_pitch = row_bytes(slot.chroma.format(), slot.chroma.width())?;
        let luma_bytes = luma_pitch * slot.luma.height() as usize;
        let target = |offset: usize, pitch: usize| Target {
            memory_type: CUmemorytype::CU_MEMORYTYPE_HOST,
            device: 0,
            host: unsafe { host.ptr.cast::<u8>().add(offset) }.cast(),
            pitch,
        };
        self.cuda.copy_planes(
            frame,
            [target(0, luma_pitch), target(luma_bytes, chroma_pitch)],
        )?;
        let all = unsafe { std::slice::from_raw_parts(host.ptr.cast::<u8>(), *bytes) };
        let (luma, chroma) = all.split_at(luma_bytes);
        for (data, texture, pitch) in [
            (luma, &slot.luma, luma_pitch),
            (chroma, &slot.chroma, chroma_pitch),
        ] {
            self.queue.write_texture(
                texture.as_image_copy(),
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(pitch as u32),
                    rows_per_image: None,
                },
                plane_extent(texture.width(), texture.height()),
            );
        }
        self.queue.submit([]);
        Ok(())
    }
}

struct Refused;

impl Path<Slot> for Refused {
    fn create(&self, _: PixelFormat, _: u32, _: u32) -> Result<Slot, Error> {
        Err(Error::unsupported(
            Layer::Backend,
            "the opaque fd route is switched off",
        ))
    }

    fn fill(&self, _: &mut Slot, _: &CudaDeviceFrame) -> Result<(), Error> {
        Err(Error::unsupported(
            Layer::Backend,
            "the opaque fd route is switched off",
        ))
    }
}

pub struct BridgedFrame {
    pub imported: ImportedFrame,
    pub route: BridgeRoute,
    pub pts_us: i64,
    pub duration_us: Option<i64>,
    pub color: ColorSpace,
    pub hdr: Option<HdrMetadata>,
    _lease: Lease<Slot>,
}

pub struct CudaWgpuBridge {
    router: Router<Slot>,
}

impl CudaWgpuBridge {
    pub(crate) fn new(
        context: Arc<CudaContext>,
        device: wgpu::Device,
        queue: wgpu::Queue,
        frames_per_size: usize,
        opaque_fd: bool,
    ) -> Result<Self, Error> {
        let cuda = Arc::new(Cuda::new(context)?);
        let opaque: Box<dyn Path<Slot>> = if opaque_fd {
            Box::new(OpaquePath {
                cuda: cuda.clone(),
                device: device.clone(),
            })
        } else {
            Box::new(Refused)
        };
        let pinned = PinnedPath {
            cuda,
            device,
            queue,
        };
        Ok(Self {
            router: Router::new(opaque, Box::new(pinned), frames_per_size),
        })
    }

    pub fn convert(&self, frame: VideoFrame) -> Result<BridgedFrame, Error> {
        let routed = self.router.convert(frame)?;
        let slot = routed.lease.slot();
        let plane = |texture: &wgpu::Texture, format| ImportedPlane {
            view: texture.create_view(&wgpu::TextureViewDescriptor::default()),
            texture: texture.clone(),
            aspect: wgpu::TextureAspect::All,
            format,
            width: texture.width(),
            height: texture.height(),
        };
        let imported = ImportedFrame {
            format: routed.format,
            width: routed.width,
            height: routed.height,
            planes: vec![
                plane(&slot.luma, slot.luma.format()),
                plane(&slot.chroma, slot.chroma.format()),
            ],
        };
        Ok(BridgedFrame {
            imported,
            route: routed.route,
            pts_us: routed.pts_us,
            duration_us: routed.duration_us,
            color: routed.color,
            hdr: routed.hdr,
            _lease: routed.lease,
        })
    }

    pub fn stats(&self) -> BridgeStats {
        self.router.stats()
    }
}
