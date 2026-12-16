use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use super::{DmabufProbe, dmabuf_probe};

const DMA_HEAP_IOCTL_ALLOC: libc::c_ulong = 0xC018_4800;

#[repr(C)]
struct HeapAllocation {
    len: u64,
    fd: u32,
    fd_flags: u32,
    heap_flags: u64,
}

pub fn heap_names() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir("/dev/dma_heap")
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

pub fn heap_alloc(heap: &str, len: u64) -> std::io::Result<OwnedFd> {
    let node = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(format!("/dev/dma_heap/{heap}"))?;
    let mut request = HeapAllocation {
        len,
        fd: 0,
        fd_flags: (libc::O_CLOEXEC | libc::O_RDWR) as u32,
        heap_flags: 0,
    };
    // SAFETY: `request` matches the kernel's struct dma_heap_allocation_data and outlives the call.
    let rc = unsafe { libc::ioctl(node.as_raw_fd(), DMA_HEAP_IOCTL_ALLOC, &mut request) };
    if rc < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the kernel returned a new descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(request.fd as i32) })
}

pub fn page_size() -> u64 {
    // SAFETY: sysconf has no preconditions.
    let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    size.max(1) as u64
}

pub fn probe_heap(device: &wgpu::Device, heap: &str) -> DmabufProbe {
    match heap_alloc(heap, page_size()) {
        Ok(fd) => {
            let mut probe = dmabuf_probe(device, fd.as_raw_fd());
            probe.detail = format!("heap {heap}: {}", probe.detail);
            if let Some(refusal) = probe.refusal.take() {
                probe.refusal = Some(format!("heap {heap}: {refusal}"));
            }
            probe
        }
        Err(e) => DmabufProbe {
            ok: false,
            refusal: Some(format!("dma_heap {heap} allocation: {e}")),
            detail: String::new(),
        },
    }
}
