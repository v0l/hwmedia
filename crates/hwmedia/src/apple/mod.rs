use std::sync::Arc;

use crate::Backend;

pub use crate::convert;
pub mod image_probe;
pub mod pipeline;
pub mod sizes;

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod audio;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod backend;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod cf;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod decoder;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod encoder;
#[cfg(any(target_os = "macos", target_os = "ios"))]
#[cfg_attr(target_os = "ios", allow(dead_code))]
mod ffi;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod formats;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod frames;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub mod imageio;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod nal;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod probe;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod reorder;
#[cfg(any(target_os = "macos", target_os = "ios"))]
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod sps;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod vtjpeg;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod worker;

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub use encoder::{open_encoder_with_options, EncoderOptions};
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub use frames::{io_surface_handle, native_frame_from_cpu};
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub use nal::split_annex_b;

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub fn backend() -> Arc<dyn Backend> {
    Arc::new(backend::AppleBackend::new())
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
pub fn backend() -> Arc<dyn Backend> {
    Arc::new(crate::EmptyBackend::new("apple"))
}
