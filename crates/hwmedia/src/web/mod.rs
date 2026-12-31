use std::sync::Arc;

use crate::Backend;
#[cfg(not(target_arch = "wasm32"))]
use crate::EmptyBackend;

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
pub(crate) fn is_firefox() -> bool {
    let property = |object: &wasm_bindgen::JsValue, name: &str| {
        js_sys::Reflect::get(object, &name.into()).unwrap_or(wasm_bindgen::JsValue::UNDEFINED)
    };
    let navigator = property(&js_sys::global(), "navigator");
    property(&navigator, "userAgent")
        .as_string()
        .is_some_and(|agent| agent.contains("Firefox/"))
}

#[cfg(target_arch = "wasm32")]
pub fn backend() -> Arc<dyn Backend> {
    Arc::new(shared_backend())
}

#[cfg(not(target_arch = "wasm32"))]
pub fn backend() -> Arc<dyn Backend> {
    Arc::new(EmptyBackend::new("web"))
}
