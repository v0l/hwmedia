#[cfg(target_os = "android")]
mod audio;
#[cfg(target_os = "android")]
mod backend;
#[cfg(target_os = "android")]
mod convert;
pub mod dump;
#[cfg(target_os = "android")]
mod engine;
#[cfg(target_os = "android")]
mod ffi;
#[cfg(target_os = "android")]
mod formats;
#[cfg(target_os = "android")]
mod images;
#[cfg(target_os = "android")]
mod instance;
#[cfg(target_os = "android")]
mod nal;
pub mod names;
#[cfg(target_os = "android")]
mod native;
#[cfg(target_os = "android")]
mod pipeline;
#[cfg(target_os = "android")]
mod probe;
#[cfg(target_os = "android")]
mod queue;
#[cfg(target_os = "android")]
mod slots;
pub mod tunnel;
#[cfg(target_os = "android")]
mod tunneled;
#[cfg(target_os = "android")]
mod video;

#[cfg(target_os = "android")]
use std::sync::Arc;

#[cfg(target_os = "android")]
use hwmedia_core::Backend;

#[cfg(target_os = "android")]
pub use backend::AndroidBackend;

#[cfg(target_os = "android")]
pub fn backend() -> Arc<dyn Backend> {
    Arc::new(AndroidBackend::new())
}
