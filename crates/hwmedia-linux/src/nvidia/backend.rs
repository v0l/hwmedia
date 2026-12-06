use hwmedia_core::{Backend, Capabilities, Error};

use super::probe::Nvidia;

pub const DEFAULT_ORDINAL: usize = 0;

pub struct NvidiaBackend {
    pub(crate) nvidia: Nvidia,
}

impl NvidiaBackend {
    pub fn probe() -> Result<Self, Error> {
        Self::probe_ordinal(ordinal_from_env())
    }

    pub fn probe_ordinal(ordinal: usize) -> Result<Self, Error> {
        Ok(Self {
            nvidia: Nvidia::probe(ordinal)?,
        })
    }
}

fn ordinal_from_env() -> usize {
    std::env::var("HWMEDIA_NVIDIA_ORDINAL")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_ORDINAL)
}

impl Backend for NvidiaBackend {
    fn name(&self) -> &str {
        "nvidia"
    }

    fn capabilities(&self) -> Capabilities {
        self.nvidia.capabilities.clone()
    }
}
