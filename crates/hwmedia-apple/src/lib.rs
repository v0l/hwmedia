use std::sync::Arc;

use hwmedia_core::Backend;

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
mod formats;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod frames;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod nal;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod probe;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod reorder;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod slots;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod sps;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod worker;

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub use encoder::{open_encoder_with_options, EncoderOptions};
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub use frames::io_surface_handle;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub use nal::split_annex_b;

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub fn backend() -> Arc<dyn Backend> {
    Arc::new(backend::AppleBackend::new())
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
pub fn backend() -> Arc<dyn Backend> {
    Arc::new(hwmedia_core::EmptyBackend::new("apple"))
}
