use hwmedia_core::{Backend, Capabilities};

pub(crate) struct AppleBackend {
    caps: Capabilities,
}

impl AppleBackend {
    pub(crate) fn new() -> Self {
        Self {
            caps: crate::probe::probe(),
        }
    }
}

impl Backend for AppleBackend {
    fn name(&self) -> &str {
        "apple"
    }

    fn capabilities(&self) -> Capabilities {
        self.caps.clone()
    }
}
