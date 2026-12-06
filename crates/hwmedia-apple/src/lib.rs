use std::sync::Arc;

use hwmedia_core::Backend;

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod cf;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod decoder;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod formats;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod frames;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod probe;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod backend;

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub use frames::io_surface_handle;

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub fn backend() -> Arc<dyn Backend> {
    Arc::new(backend::AppleBackend::new())
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
pub fn backend() -> Arc<dyn Backend> {
    Arc::new(hwmedia_core::EmptyBackend::new("apple"))
}
