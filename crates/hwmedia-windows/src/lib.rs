use std::sync::Arc;

use hwmedia_core::{Backend, EmptyBackend};

pub fn backend() -> Arc<dyn Backend> {
    Arc::new(EmptyBackend::new("windows"))
}
