mod backend;
mod caps;
mod codec;
mod config;
pub mod convert;
mod device;
mod encoder_probe;
mod error;
mod frame;
#[cfg(target_os = "linux")]
#[cfg_attr(not(any(feature = "nvidia", feature = "vaapi")), allow(dead_code))]
mod gpu_guard;
mod instance;
#[cfg(any(target_vendor = "apple", all(target_os = "linux", feature = "vaapi")))]
mod jfif;
#[cfg_attr(not(all(target_os = "linux", feature = "vaapi")), allow(dead_code))]
mod parse;
pub mod picture_size;
mod present;
#[cfg(any(
    test,
    target_os = "android",
    target_os = "windows",
    target_os = "macos",
    target_os = "ios"
))]
#[cfg_attr(test, allow(dead_code))]
mod slots;

pub use backend::*;
pub use caps::*;
pub use codec::*;
pub use config::*;
pub use device::*;
pub use encoder_probe::*;
pub use error::*;
pub use frame::*;
pub use instance::*;
pub use present::*;

pub mod fake;
pub mod sand;

#[cfg(feature = "wgpu")]
pub mod wgpu_import;

#[cfg(all(feature = "wgpu", target_os = "linux"))]
pub mod vkvideo;

#[cfg(feature = "wgpu")]
pub use wgpu_import::{import_to_wgpu, import_to_wgpu_with_queue};

#[cfg(feature = "conformance")]
pub mod conformance;

pub mod android;
pub mod apple;
pub mod sink;
pub mod web;
pub mod windows;

#[cfg(all(target_os = "linux", target_pointer_width = "64", feature = "nvidia"))]
pub mod nvidia;
#[cfg(all(target_os = "linux", feature = "v4l2"))]
pub mod v4l2;
#[cfg(all(target_os = "linux", feature = "vaapi"))]
pub mod vaapi;
#[cfg(all(target_os = "linux", feature = "webos"))]
pub mod webos;

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
pub use linux::{LinuxBackend, NVIDIA_MEDIA, V4L2_MEDIA, VAAPI_MEDIA, WEBOS_MEDIA};
#[cfg(all(target_os = "linux", target_pointer_width = "64", feature = "nvidia"))]
pub use nvidia::NvidiaBackend;
#[cfg(all(target_os = "linux", feature = "vaapi"))]
pub use vaapi::{build_entries, ProbedConfig, VaapiBackend};

use std::sync::Arc;

pub fn backend() -> Arc<dyn Backend> {
    default_backend()
}

pub fn default_backend() -> Arc<dyn Backend> {
    #[cfg(target_arch = "wasm32")]
    return web::backend();
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    return apple::backend();
    #[cfg(target_os = "android")]
    return android::backend();
    #[cfg(target_os = "windows")]
    return windows::backend();
    #[cfg(all(target_os = "linux", not(target_arch = "wasm32")))]
    return linux::backend();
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
