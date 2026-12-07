#![cfg(target_os = "android")]

mod audio;
mod backend;
mod convert;
mod engine;
mod ffi;
mod formats;
mod images;
mod instance;
mod nal;
mod native;
mod pipeline;
mod probe;
mod queue;
mod slots;
mod video;

use std::sync::Arc;

use hwmedia_core::Backend;

pub use backend::AndroidBackend;

pub mod probe;

pub fn backend() -> Arc<dyn Backend> {
    Arc::new(AndroidBackend::new())
}
