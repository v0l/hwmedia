use std::sync::Arc;

use hwmedia_core::Backend;

#[cfg(windows)]
mod backend;
#[cfg(windows)]
mod codec_api;
#[cfg(windows)]
mod com;
#[cfg(windows)]
mod d3d;
#[cfg(windows)]
mod drive;
#[cfg(windows)]
mod handle;
#[cfg(windows)]
mod mft;
#[cfg(windows)]
mod mfprobe;
#[cfg(windows)]
mod mftrun;
#[cfg(any(windows, test))]
mod nal;
#[cfg(windows)]
mod probe;
#[cfg(windows)]
mod queue;
#[cfg(windows)]
mod reorder;
#[cfg(windows)]
mod samples;
#[cfg(windows)]
mod slots;
#[cfg(windows)]
mod sps;
#[cfg(windows)]
mod video_decoder;
#[cfg(windows)]
mod video_encoder;
#[cfg(windows)]
mod wic;

#[cfg(windows)]
pub fn backend() -> Arc<dyn Backend> {
    Arc::new(backend::WindowsBackend::new())
}

#[cfg(windows)]
pub fn probe_notes() -> Vec<String> {
    backend::notes()
}

#[cfg(not(windows))]
pub fn backend() -> Arc<dyn Backend> {
    Arc::new(hwmedia_core::EmptyBackend::new("windows"))
}

#[cfg(not(windows))]
pub fn probe_notes() -> Vec<String> {
    Vec::new()
}
