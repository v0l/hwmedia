use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use hwmedia_core::{Error, ErrorKind, Layer, Plane};

use super::{ImportedFrame, ImportedPlane, Result};

fn os(message: impl Into<String>) -> Error {
    Error::new(Layer::Os, ErrorKind::Platform(0), message)
}

struct Slot<T> {
    value: Option<T>,
    waker: Option<Waker>,
}

struct Receiver<T>(Arc<Mutex<Slot<T>>>);

impl<T> Future for Receiver<T> {
    type Output = T;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        let mut slot = self.0.lock().expect("slot");
        match slot.value.take() {
            Some(value) => Poll::Ready(value),
            None => {
                slot.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

fn channel<T: 'static>() -> (impl FnOnce(T) + Send + 'static, Receiver<T>)
where
    T: Send,
{
    let slot = Arc::new(Mutex::new(Slot {
        value: None,
        waker: None,
    }));
    let sender = slot.clone();
    let send = move |value: T| {
        let mut slot = sender.lock().expect("slot");
        slot.value = Some(value);
        if let Some(waker) = slot.waker.take() {
            waker.wake();
        }
    };
    (send, Receiver(slot))
}

struct Pending {
    buffer: wgpu::Buffer,
    row: u32,
    padded: u32,
    height: u32,
}

fn encode(device: &wgpu::Device, queue: &wgpu::Queue, plane: &ImportedPlane) -> Result<Pending> {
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
    let extent = wgpu::Extent3d {
        width: plane.width,
        height: plane.height,
        depth_or_array_layers: 1,
    };
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    let staged = (plane.aspect != wgpu::TextureAspect::All).then(|| {
        let staged = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hwmedia plane stage"),
            size: extent,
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
            extent,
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
        extent,
    );
    queue.submit([encoder.finish()]);
    Ok(Pending {
        buffer,
        row,
        padded,
        height: plane.height,
    })
}

fn unpack(pending: Pending) -> Result<Plane> {
    let mapped = pending
        .buffer
        .slice(..)
        .get_mapped_range()
        .map_err(|e| os(format!("readback range: {e}")))?;
    let mut data = Vec::with_capacity((pending.row * pending.height) as usize);
    for y in 0..pending.height as usize {
        let start = y * pending.padded as usize;
        data.extend_from_slice(&mapped[start..start + pending.row as usize]);
    }
    drop(mapped);
    pending.buffer.unmap();
    Ok(Plane {
        data,
        stride: pending.row as usize,
    })
}

pub async fn read_plane_async(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    plane: &ImportedPlane,
) -> Result<Plane> {
    let pending = encode(device, queue, plane)?;
    let (send, receive) = channel();
    pending
        .buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |r| send(r));
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    receive
        .await
        .map_err(|e| os(format!("readback map: {e}")))?;
    unpack(pending)
}

pub async fn read_frame_async(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    frame: &ImportedFrame,
) -> Result<Vec<Plane>> {
    let mut out = Vec::new();
    for plane in &frame.planes {
        out.push(read_plane_async(device, queue, plane).await?);
    }
    Ok(out)
}

#[cfg(not(target_arch = "wasm32"))]
pub fn read_plane(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    plane: &ImportedPlane,
) -> Result<Plane> {
    let pending = encode(device, queue, plane)?;
    let (send, receive) = std::sync::mpsc::channel();
    pending
        .buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |r| {
            let _ = send.send(r);
        });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| os(format!("readback poll: {e}")))?;
    receive
        .recv()
        .map_err(|e| os(format!("readback channel: {e}")))?
        .map_err(|e| os(format!("readback map: {e}")))?;
    unpack(pending)
}

#[cfg(not(target_arch = "wasm32"))]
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
