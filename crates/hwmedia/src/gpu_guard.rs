use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use crate::{normalize_pci_bus_id, Error, Layer, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    NvidiaVaapi,
    Nvenc,
    #[cfg_attr(not(feature = "wgpu"), allow(dead_code))]
    Vulkan,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::NvidiaVaapi => "an NVIDIA VA-API decode context",
            Kind::Nvenc => "an NVENC session",
            Kind::Vulkan => "a Vulkan device",
        }
    }

    fn excludes(self, other: Kind) -> bool {
        self != other && (self == Kind::NvidiaVaapi || other == Kind::NvidiaVaapi)
    }
}

struct Entry {
    id: u64,
    kind: Kind,
    bus: Option<String>,
}

#[derive(Default)]
pub(crate) struct Registry {
    entries: Mutex<(u64, Vec<Entry>)>,
}

pub(crate) struct Claim {
    registry: Arc<Registry>,
    id: u64,
}

fn same_gpu(a: &Option<String>, b: &Option<String>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => normalize_pci_bus_id(a) == normalize_pci_bus_id(b),
        _ => true,
    }
}

impl Registry {
    pub(crate) fn claim(self: &Arc<Self>, kind: Kind, bus: Option<String>) -> Result<Claim> {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(other) = guard
            .1
            .iter()
            .find(|e| kind.excludes(e.kind) && same_gpu(&e.bus, &bus))
        {
            let place = bus
                .as_deref()
                .or(other.bus.as_deref())
                .unwrap_or("the same GPU");
            return Err(Error::unsupported(
                Layer::Backend,
                format!(
                    "{} cannot be opened while {} is alive on {place} in this process: the NVIDIA VA-API driver wedges in vaSyncSurface when it shares a process with another GPU context. Close the other one first, or run it in a separate process",
                    kind.name(),
                    other.kind.name()
                ),
            ));
        }
        guard.0 += 1;
        let id = guard.0;
        guard.1.push(Entry { id, kind, bus });
        Ok(Claim {
            registry: self.clone(),
            id,
        })
    }

    #[cfg_attr(not(feature = "wgpu"), allow(dead_code))]
    pub(crate) fn check(&self, kind: Kind, bus: &Option<String>) -> Result<()> {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        match guard
            .1
            .iter()
            .find(|e| kind.excludes(e.kind) && same_gpu(&e.bus, bus))
        {
            Some(other) => Err(Error::unsupported(
                Layer::Backend,
                format!(
                    "a Vulkan device cannot be opened while {} is alive on this GPU in this process",
                    other.kind.name()
                ),
            )),
            None => Ok(()),
        }
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        let mut guard = self
            .registry
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.1.retain(|e| e.id != self.id);
    }
}

pub(crate) fn global() -> &'static Arc<Registry> {
    static REGISTRY: OnceLock<Arc<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Arc::new(Registry::default()))
}

pub(crate) fn driver_start_lock() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn nvidia_vaapi_lock() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    const GPU1: &str = "0000:21:00.0";
    const GPU0: &str = "0000:01:00.0";

    fn bus(text: &str) -> Option<String> {
        Some(text.to_string())
    }

    #[test]
    fn nvenc_beside_nvidia_vaapi_on_one_gpu_is_unsupported() {
        let registry = Arc::new(Registry::default());
        let _va = registry.claim(Kind::NvidiaVaapi, bus(GPU1)).unwrap();
        let err = registry.claim(Kind::Nvenc, bus(GPU1)).err().unwrap();
        assert_eq!(err.kind, crate::ErrorKind::Unsupported);
        assert!(err.message.contains("NVIDIA VA-API decode context"));
        assert!(err.message.contains(GPU1));
    }

    #[test]
    fn two_vaapi_contexts_on_one_gpu_are_allowed() {
        let registry = Arc::new(Registry::default());
        let _a = registry.claim(Kind::NvidiaVaapi, bus(GPU1)).unwrap();
        let _b = registry.claim(Kind::NvidiaVaapi, bus(GPU1)).unwrap();
    }

    #[test]
    fn other_gpus_do_not_conflict() {
        let registry = Arc::new(Registry::default());
        let _va = registry.claim(Kind::NvidiaVaapi, bus(GPU1)).unwrap();
        let _enc = registry.claim(Kind::Nvenc, bus(GPU0)).unwrap();
    }

    #[test]
    fn unknown_bus_is_treated_as_the_same_gpu() {
        let registry = Arc::new(Registry::default());
        let _enc = registry.claim(Kind::Nvenc, None).unwrap();
        assert!(registry.claim(Kind::NvidiaVaapi, bus(GPU1)).is_err());
    }

    #[test]
    fn dropping_the_claim_frees_the_gpu() {
        let registry = Arc::new(Registry::default());
        let va = registry.claim(Kind::NvidiaVaapi, bus(GPU1)).unwrap();
        drop(va);
        registry.claim(Kind::Nvenc, bus(GPU1)).unwrap();
    }

    #[test]
    fn vulkan_check_sees_a_live_vaapi_claim() {
        let registry = Arc::new(Registry::default());
        let _va = registry.claim(Kind::NvidiaVaapi, bus(GPU1)).unwrap();
        assert!(registry.check(Kind::Vulkan, &bus(GPU1)).is_err());
        assert!(registry.check(Kind::Vulkan, &bus(GPU0)).is_ok());
    }
}
