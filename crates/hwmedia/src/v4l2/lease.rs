use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::{Arc, Mutex};

use crate::{DmaBufPlane, FrameData, NativeFrame, NativeKind};

pub struct DmaExport {
    pub fd: OwnedFd,
    pub offset: u32,
    pub stride: u32,
}

pub struct Pool {
    free: Mutex<Vec<usize>>,
}

pub struct Lease {
    pool: Arc<Pool>,
    pub index: usize,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.pool.free.lock().expect("pool lock").push(self.index);
    }
}

impl Pool {
    pub fn new(count: usize) -> Arc<Self> {
        Arc::new(Self {
            free: Mutex::new((0..count).rev().collect()),
        })
    }

    pub fn take(self: &Arc<Self>) -> Option<Arc<Lease>> {
        let index = self.free.lock().expect("pool lock").pop()?;
        Some(self.lease(index))
    }

    pub fn lease(self: &Arc<Self>, index: usize) -> Arc<Lease> {
        Arc::new(Lease {
            pool: self.clone(),
            index,
        })
    }

    pub fn available(&self) -> usize {
        self.free.lock().expect("pool lock").len()
    }

    pub fn drain(&self) -> Vec<usize> {
        std::mem::take(&mut *self.free.lock().expect("pool lock"))
    }
}

struct DmaOwner {
    _lease: Arc<Lease>,
    _fds: Vec<OwnedFd>,
}

pub fn dma_frame(
    drm_fourcc: u32,
    drm_modifier: u64,
    exports: Vec<DmaExport>,
    lease: Arc<Lease>,
) -> FrameData {
    let dma_planes = exports
        .iter()
        .map(|e| DmaBufPlane {
            fd: e.fd.as_raw_fd(),
            offset: e.offset,
            stride: e.stride,
        })
        .collect();
    FrameData::Native(NativeFrame {
        kind: NativeKind::DmaBuf,
        handle: lease.index,
        drm_fourcc,
        drm_modifier,
        dma_planes,
        device: None,
        owner: Some(Arc::new(DmaOwner {
            _lease: lease,
            _fds: exports.into_iter().map(|e| e.fd).collect(),
        })),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lease_returns_its_buffer_when_the_last_holder_drops_it() {
        let pool = Pool::new(0);
        let lease = pool.lease(3);
        let held = lease.clone();
        drop(lease);
        assert!(pool.drain().is_empty());
        drop(held);
        assert_eq!(pool.drain(), [3]);
    }
}
