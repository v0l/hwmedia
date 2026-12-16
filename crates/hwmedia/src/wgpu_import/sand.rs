use crate::sand::SandLayout;
use crate::{FrameData, NativeFrame, NativeKind, PixelFormat, VideoFrame};

use super::{plane_view, unsupported, ImportedFrame, ImportedPlane, Result};

const WORKGROUP_X: u32 = 128;
const WORKGROUP_Y: u32 = 1;
const PARAM_WORDS: usize = 16;
const OUT_BYTES: u32 = 0;
const OUT_UNORM16: u32 = 1;
const OUT_FLOAT16: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WideSamples {
    Unorm16,
    Float16,
}

impl WideSamples {
    pub fn for_device(device: &wgpu::Device) -> Self {
        if device
            .features()
            .contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM)
        {
            Self::Unorm16
        } else {
            Self::Float16
        }
    }

    fn formats(self) -> [wgpu::TextureFormat; 2] {
        match self {
            Self::Unorm16 => [
                wgpu::TextureFormat::R16Unorm,
                wgpu::TextureFormat::Rg16Unorm,
            ],
            Self::Float16 => [
                wgpu::TextureFormat::R16Float,
                wgpu::TextureFormat::Rg16Float,
            ],
        }
    }

    fn kind(self) -> u32 {
        match self {
            Self::Unorm16 => OUT_UNORM16,
            Self::Float16 => OUT_FLOAT16,
        }
    }
}

pub struct PlaneSource<'a> {
    pub buffer: &'a wgpu::Buffer,
    pub offset: u64,
}

pub struct SandDetile {
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
}

struct PlaneJob {
    params: [u32; PARAM_WORDS],
    width: u32,
    height: u32,
    row_bytes: u32,
    format: wgpu::TextureFormat,
}

fn word_offset(offset: u64, word: u64, what: &str) -> Result<u32> {
    if !offset.is_multiple_of(word) {
        return Err(unsupported(format!(
            "the {what} plane starts at byte {offset}, which is not on a {word} byte word"
        )));
    }
    u32::try_from(offset / word)
        .map_err(|_| unsupported(format!("the {what} plane offset {offset} is out of range")))
}

fn plane_job(
    layout: SandLayout,
    chroma: bool,
    width: u32,
    height: u32,
    src_offset: u64,
    wide: WideSamples,
) -> Result<PlaneJob> {
    let (texels, rows) = if chroma {
        (width.div_ceil(2), height.div_ceil(2))
    } else {
        (width, height)
    };
    let samples = if chroma { texels * 2 } else { texels };
    let (format, sample_bytes, kind) = match (layout.wide(), chroma) {
        (false, false) => (wgpu::TextureFormat::R8Unorm, 1, OUT_BYTES),
        (false, true) => (wgpu::TextureFormat::Rg8Unorm, 1, OUT_BYTES),
        (true, false) => (wide.formats()[0], 2, wide.kind()),
        (true, true) => (wide.formats()[1], 2, wide.kind()),
    };
    let row_bytes = samples * sample_bytes;
    let padded = row_bytes.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let word = layout.word_bytes() as u32;
    let lines = layout.lines(chroma) as u32;
    let line_words = layout.column_bytes() as u32 / word;
    let params = [
        samples,
        rows,
        row_bytes.div_ceil(word),
        padded / word,
        layout.column_samples() as u32,
        lines * line_words,
        line_words,
        layout.samples_per_word() as u32,
        layout.sample_bits(),
        u16::BITS - layout.sample_bits().min(u16::BITS),
        kind,
        word_offset(
            src_offset,
            u64::from(word),
            if chroma { "chroma" } else { "luma" },
        )?,
        0,
        (1.0 / layout.column_samples() as f32).to_bits(),
        (1.0 / layout.samples_per_word() as f32).to_bits(),
        0,
    ];
    if rows as usize > layout.lines(chroma) {
        return Err(unsupported(format!(
            "the picture has {rows} {} rows but the SAND128 columns are {} lines high",
            if chroma { "chroma" } else { "luma" },
            layout.lines(chroma)
        )));
    }
    Ok(PlaneJob {
        params,
        width: texels,
        height: rows,
        row_bytes: padded,
        format,
    })
}

impl SandDetile {
    pub fn new(device: &wgpu::Device) -> Result<Self> {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("hwmedia sand detile"),
            source: wgpu::ShaderSource::Wgsl(include_str!("sand.wgsl").into()),
        });
        let storage = |binding, read_only| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("hwmedia sand detile"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                storage(1, true),
                storage(2, false),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("hwmedia sand detile"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("hwmedia sand detile"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("detile"),
            compilation_options: Default::default(),
            cache: None,
        });
        Ok(Self { pipeline, layout })
    }

    pub fn measure(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: SandLayout,
        width: u32,
        height: u32,
        wide: WideSamples,
    ) -> Result<std::time::Duration> {
        let buffer = |chroma: bool| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("hwmedia sand measure"),
                size: layout.plane_bytes(width as usize, chroma) as u64,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
        };
        let (luma, chroma) = (buffer(false), buffer(true));
        let once = || -> Result<std::time::Duration> {
            let started = std::time::Instant::now();
            self.run(
                device,
                queue,
                [
                    PlaneSource {
                        buffer: &luma,
                        offset: 0,
                    },
                    PlaneSource {
                        buffer: &chroma,
                        offset: 0,
                    },
                ],
                layout,
                width,
                height,
                wide,
            )?;
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .map_err(|e| {
                    unsupported(format!("the GPU did not finish the de-tile probe: {e}"))
                })?;
            Ok(started.elapsed())
        };
        once()?;
        let mut samples = [once()?, once()?, once()?];
        samples.sort();
        Ok(samples[1])
    }

    #[allow(clippy::too_many_arguments)]
    pub fn run(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        sources: [PlaneSource<'_>; 2],
        layout: SandLayout,
        width: u32,
        height: u32,
        wide: WideSamples,
    ) -> Result<ImportedFrame> {
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("hwmedia sand detile"),
        });
        let mut planes = Vec::with_capacity(sources.len());
        for (index, source) in sources.iter().enumerate() {
            let job = plane_job(layout, index == 1, width, height, source.offset, wide)?;
            planes.push(self.encode(device, &mut encoder, source.buffer, &job));
        }
        queue.submit([encoder.finish()]);
        Ok(ImportedFrame {
            format: if layout.wide() {
                PixelFormat::P010
            } else {
                PixelFormat::Nv12
            },
            width,
            height,
            planes,
        })
    }

    fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        source: &wgpu::Buffer,
        job: &PlaneJob,
    ) -> ImportedPlane {
        use wgpu::util::DeviceExt;
        let bytes: Vec<u8> = job.params.iter().flat_map(|w| w.to_le_bytes()).collect();
        let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("hwmedia sand params"),
            contents: &bytes,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let staged = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hwmedia sand linear"),
            size: u64::from(job.row_bytes) * u64::from(job.height),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("hwmedia sand detile"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: source.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: staged.as_entire_binding(),
                },
            ],
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("hwmedia sand detile"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(
                job.params[2].div_ceil(WORKGROUP_X),
                job.height.div_ceil(WORKGROUP_Y),
                1,
            );
        }
        let size = wgpu::Extent3d {
            width: job.width,
            height: job.height,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hwmedia sand plane"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: job.format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        encoder.copy_buffer_to_texture(
            wgpu::TexelCopyBufferInfo {
                buffer: &staged,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(job.row_bytes),
                    rows_per_image: Some(job.height),
                },
            },
            texture.as_image_copy(),
            size,
        );
        ImportedPlane {
            view: plane_view(&texture, wgpu::TextureAspect::All, job.format),
            texture,
            aspect: wgpu::TextureAspect::All,
            format: job.format,
            width: job.width,
            height: job.height,
        }
    }

    pub fn import(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &VideoFrame,
        wide: WideSamples,
    ) -> Result<ImportedFrame> {
        let FrameData::Native(native) = &frame.data else {
            return Err(unsupported("only DMABuf frames are de-tiled on the GPU"));
        };
        let layout = sand_layout(native)?;
        let buffers = import_planes(device, native)?;
        let offset = |i: usize| native.dma_planes.get(i).map_or(0, |p| u64::from(p.offset));
        self.run(
            device,
            queue,
            [
                PlaneSource {
                    buffer: &buffers[0],
                    offset: offset(0),
                },
                PlaneSource {
                    buffer: &buffers[1],
                    offset: offset(1),
                },
            ],
            layout,
            frame.width,
            frame.height,
            wide,
        )
    }
}

pub fn sand_layout(native: &NativeFrame) -> Result<SandLayout> {
    if native.kind != NativeKind::DmaBuf {
        return Err(unsupported(format!(
            "{:?} frames are not SAND128 DMABufs",
            native.kind
        )));
    }
    SandLayout::from_drm(native.drm_fourcc, native.drm_modifier).ok_or_else(|| {
        unsupported(format!(
            "DMABuf fourcc {:#x} with modifier {:#x} is not a SAND128 layout",
            native.drm_fourcc, native.drm_modifier
        ))
    })
}

pub fn is_sand(native: &NativeFrame) -> bool {
    sand_layout(native).is_ok()
}

#[cfg(target_os = "linux")]
fn import_planes(device: &wgpu::Device, native: &NativeFrame) -> Result<Vec<wgpu::Buffer>> {
    if native.dma_planes.len() != 2 {
        return Err(unsupported(format!(
            "a SAND128 frame needs a luma and a chroma plane, this one has {}",
            native.dma_planes.len()
        )));
    }
    native
        .dma_planes
        .iter()
        .map(|plane| super::vulkan::import_buffer(device, plane, native.owner.clone()))
        .collect()
}

#[cfg(not(target_os = "linux"))]
fn import_planes(_device: &wgpu::Device, _native: &NativeFrame) -> Result<Vec<wgpu::Buffer>> {
    Err(unsupported("DMABuf frames are only imported on Linux"))
}
