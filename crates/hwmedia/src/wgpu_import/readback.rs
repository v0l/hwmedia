use std::sync::mpsc;

use hwmedia_core::{Error, ErrorKind, Layer, Plane};

use super::{ImportedFrame, ImportedPlane, Result};

fn os(message: impl Into<String>) -> Error {
    Error::new(Layer::Os, ErrorKind::Platform(0), message)
}

pub fn read_plane(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    plane: &ImportedPlane,
) -> Result<Plane> {
    let texel = plane
        .format
        .block_copy_size(None)
        .ok_or_else(|| os("plane format has no texel size"))?;
    let row = plane.width * texel;
    let padded = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("hwmedia readback"),
        size: u64::from(padded) * u64::from(plane.height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    let staged = (plane.aspect != wgpu::TextureAspect::All).then(|| {
        let staged = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hwmedia plane stage"),
            size: wgpu::Extent3d {
                width: plane.width,
                height: plane.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: plane.format,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &plane.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: plane.aspect,
            },
            staged.as_image_copy(),
            wgpu::Extent3d {
                width: plane.width,
                height: plane.height,
                depth_or_array_layers: 1,
            },
        );
        staged
    });
    let (source, aspect) = match &staged {
        Some(staged) => (staged, wgpu::TextureAspect::All),
        None => (&plane.texture, plane.aspect),
    };
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: source,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(plane.height),
            },
        },
        wgpu::Extent3d {
            width: plane.width,
            height: plane.height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    let (send, receive) = mpsc::channel();
    buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        let _ = send.send(r);
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| os(format!("readback poll: {e}")))?;
    receive
        .recv()
        .map_err(|e| os(format!("readback channel: {e}")))?
        .map_err(|e| os(format!("readback map: {e}")))?;
    let mapped = buffer
        .slice(..)
        .get_mapped_range()
        .map_err(|e| os(format!("readback range: {e}")))?;
    let mut data = Vec::with_capacity((row * plane.height) as usize);
    for y in 0..plane.height as usize {
        let start = y * padded as usize;
        data.extend_from_slice(&mapped[start..start + row as usize]);
    }
    drop(mapped);
    buffer.unmap();
    Ok(Plane {
        data,
        stride: row as usize,
    })
}

pub fn read_frame(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    frame: &ImportedFrame,
) -> Result<Vec<Plane>> {
    frame
        .planes
        .iter()
        .map(|plane| read_plane(device, queue, plane))
        .collect()
}
