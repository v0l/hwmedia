pub use hwmedia_core::*;

pub mod fake;

#[cfg(feature = "wgpu")]
pub mod wgpu_import;

#[cfg(feature = "wgpu")]
pub use wgpu_import::{import_to_wgpu, import_to_wgpu_with_queue};

#[cfg(feature = "conformance")]
pub mod conformance;

use std::sync::Arc;

pub fn default_backend() -> Arc<dyn Backend> {
    #[cfg(target_arch = "wasm32")]
    return hwmedia_web::backend();
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    return hwmedia_apple::backend();
    #[cfg(target_os = "android")]
    return hwmedia_android::backend();
    #[cfg(target_os = "windows")]
    return hwmedia_windows::backend();
    #[cfg(all(target_os = "linux", not(target_arch = "wasm32")))]
    return hwmedia_linux::backend();
    #[cfg(not(any(
        target_arch = "wasm32",
        target_os = "macos",
        target_os = "ios",
        target_os = "android",
        target_os = "windows",
        target_os = "linux"
    )))]
    return Arc::new(EmptyBackend::new("none"));
}
