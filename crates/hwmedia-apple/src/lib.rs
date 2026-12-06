pub mod convert;
pub mod pipeline;
pub mod probe;

#[cfg(any(target_os = "macos", target_os = "ios"))]
#[cfg_attr(target_os = "ios", allow(dead_code))]
mod ffi;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub mod imageio;

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub use imageio::{backend, AppleBackend};

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
pub fn backend() -> std::sync::Arc<dyn hwmedia_core::Backend> {
    std::sync::Arc::new(hwmedia_core::EmptyBackend::new("apple"))
}
