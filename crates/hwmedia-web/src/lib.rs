use std::sync::Arc;

use hwmedia_core::Backend;
#[cfg(not(target_arch = "wasm32"))]
use hwmedia_core::EmptyBackend;

pub mod strings;

#[cfg(target_arch = "wasm32")]
mod audio;
#[cfg(target_arch = "wasm32")]
mod backend;
#[cfg(target_arch = "wasm32")]
mod convert;
#[cfg(target_arch = "wasm32")]
mod image;
#[cfg(target_arch = "wasm32")]
mod instance;
#[cfg(any(target_arch = "wasm32", test))]
mod queue;
#[cfg(target_arch = "wasm32")]
mod shared;
#[cfg(target_arch = "wasm32")]
mod video;

#[cfg(target_arch = "wasm32")]
pub use backend::{probe, shared_backend, ProbeLine, ProbeReport, WebBackend};
#[cfg(target_arch = "wasm32")]
pub use convert::{browser_video_frame, copy_frame_to_cpu, native_frame};

#[cfg(target_arch = "wasm32")]
pub fn backend() -> Arc<dyn Backend> {
    Arc::new(shared_backend())
}

#[cfg(not(target_arch = "wasm32"))]
pub fn backend() -> Arc<dyn Backend> {
    Arc::new(EmptyBackend::new("web"))
}
