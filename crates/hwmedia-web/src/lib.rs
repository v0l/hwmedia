use std::sync::Arc;

use hwmedia_core::{Backend, EmptyBackend};

pub mod strings;

pub fn backend() -> Arc<dyn Backend> {
    Arc::new(EmptyBackend::new("web"))
}
