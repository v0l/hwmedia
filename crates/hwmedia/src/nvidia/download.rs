use std::collections::VecDeque;
use std::sync::Arc;

use crate::{Error, PixelFormat};
use cudarc::driver::sys::{
    cuCtxPopCurrent_v2, cuCtxPushCurrent_v2, cuEventCreate, cuEventDestroy_v2, cuEventRecord,
    cuEventSynchronize, cuMemFreeHost, cuMemHostAlloc, cuMemcpy2DAsync_v2, cuStreamCreate,
    cuStreamDestroy_v2, cuStreamSynchronize, CUevent, CUmemorytype, CUresult, CUstream,
    CUDA_MEMCPY2D,
};
use cudarc::driver::CudaContext;

const RING_SLOTS: usize = 3;
const STREAM_BLOCKING: u32 = 0;
const EVENT_DISABLE_TIMING: u32 = 2;

pub(crate) struct Ring {
    busy: Vec<bool>,
    next: usize,
}

impl Ring {
    pub(crate) fn new(slots: usize) -> Self {
        Self {
            busy: vec![false; slots],
            next: 0,
        }
    }

    pub(crate) fn acquire(&mut self) -> Option<usize> {
        let len = self.busy.len();
        for step in 0..len {
            let slot = (self.next + step) % len;
            if let Some(busy) = self.busy.get_mut(slot) {
                if !*busy {
                    *busy = true;
                    self.next = (slot + 1) % len;
                    return Some(slot);
                }
            }
        }
        None
    }

    pub(crate) fn release(&mut self, slot: usize) {
        if let Some(busy) = self.busy.get_mut(slot) {
            *busy = false;
        }
    }
}

struct Slot {
    host: *mut u8,
    event: CUevent,
}

pub(crate) struct Request {
    pub device: u64,
    pub pitch: usize,
    pub chroma_offset: u64,
    pub row_bytes: usize,
    pub luma_rows: usize,
    pub chroma_rows: usize,
    pub chroma_planes: usize,
    pub pts_us: i64,
    pub width: u32,
    pub height: u32,
    pub pixel: PixelFormat,
}

pub(crate) struct Landed {
    pub device: u64,
    pub pts_us: i64,
    pub width: u32,
    pub height: u32,
    pub pixel: PixelFormat,
    pub row_bytes: usize,
    pub data: Result<Vec<u8>, Error>,
}

struct InFlight {
    slot: usize,
    request: Request,
    error: Option<Error>,
}

pub(crate) struct Download {
    context: Arc<CudaContext>,
    stream: CUstream,
    slots: Vec<Slot>,
    ring: Ring,
    queue: VecDeque<InFlight>,
    frame_bytes: usize,
}

unsafe impl Send for Download {}

struct Scope;

impl Scope {
    fn enter(context: &CudaContext) -> Self {
        unsafe { cuCtxPushCurrent_v2(context.cu_ctx()) };
        Self
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        let mut popped = std::ptr::null_mut();
        unsafe { cuCtxPopCurrent_v2(&mut popped) };
    }
}

fn driver(result: CUresult, what: &str) -> Result<(), Error> {
    if result == CUresult::CUDA_SUCCESS {
        Ok(())
    } else {
        Err(Error::platform(result as i64, what))
    }
}

impl Download {
    pub(crate) fn new(context: &Arc<CudaContext>, frame_bytes: usize) -> Result<Self, Error> {
        let _scope = Scope::enter(context);
        let mut download = Self {
            context: context.clone(),
            stream: std::ptr::null_mut(),
            slots: Vec::new(),
            ring: Ring::new(RING_SLOTS),
            queue: VecDeque::new(),
            frame_bytes,
        };
        driver(
            unsafe { cuStreamCreate(&mut download.stream, STREAM_BLOCKING) },
            "cuStreamCreate failed",
        )?;
        for _ in 0..RING_SLOTS {
            let mut host = std::ptr::null_mut();
            driver(
                unsafe { cuMemHostAlloc(&mut host, frame_bytes, 0) },
                "cuMemHostAlloc failed",
            )?;
            let mut event = std::ptr::null_mut();
            let created = driver(
                unsafe { cuEventCreate(&mut event, EVENT_DISABLE_TIMING) },
                "cuEventCreate failed",
            );
            download.slots.push(Slot {
                host: host.cast(),
                event,
            });
            created?;
        }
        Ok(download)
    }

    pub(crate) fn frame_bytes(&self) -> usize {
        self.frame_bytes
    }

    pub(crate) fn is_full(&self) -> bool {
        self.queue.len() >= self.slots.len()
    }

    pub(crate) fn pending(&self) -> usize {
        self.queue.len()
    }

    pub(crate) fn queue(&mut self, request: Request) -> Result<(), Error> {
        let slot = self
            .ring
            .acquire()
            .ok_or_else(|| Error::invalid_state("the download ring is full"))?;
        let host = self
            .slots
            .get(slot)
            .map_or(std::ptr::null_mut(), |s| s.host);
        let event = self
            .slots
            .get(slot)
            .map_or(std::ptr::null_mut(), |s| s.event);
        let _scope = Scope::enter(&self.context);
        let luma = self.copy(
            request.device,
            host,
            request.row_bytes,
            request.luma_rows,
            request.pitch,
        );
        let mut chroma = Ok(());
        for plane in 0..request.chroma_planes {
            let host_offset = request.row_bytes * (request.luma_rows + plane * request.chroma_rows);
            let copied = self.copy(
                request.device + request.chroma_offset * (plane as u64 + 1),
                host.wrapping_add(host_offset),
                request.row_bytes,
                request.chroma_rows,
                request.pitch,
            );
            chroma = chroma.and(copied);
        }
        let recorded = driver(
            unsafe { cuEventRecord(event, self.stream) },
            "cuEventRecord failed",
        );
        let error = luma.err().or(chroma.err()).or(recorded.err());
        self.queue.push_back(InFlight {
            slot,
            request,
            error,
        });
        Ok(())
    }

    fn copy(
        &self,
        device: u64,
        host: *mut u8,
        row_bytes: usize,
        rows: usize,
        pitch: usize,
    ) -> Result<(), Error> {
        let copy = CUDA_MEMCPY2D {
            srcXInBytes: 0,
            srcY: 0,
            srcMemoryType: CUmemorytype::CU_MEMORYTYPE_DEVICE,
            srcHost: std::ptr::null(),
            srcDevice: device,
            srcArray: std::ptr::null_mut(),
            srcPitch: pitch,
            dstXInBytes: 0,
            dstY: 0,
            dstMemoryType: CUmemorytype::CU_MEMORYTYPE_HOST,
            dstHost: host.cast(),
            dstDevice: 0,
            dstArray: std::ptr::null_mut(),
            dstPitch: row_bytes,
            WidthInBytes: row_bytes,
            Height: rows,
        };
        driver(
            unsafe { cuMemcpy2DAsync_v2(&copy, self.stream) },
            "cuMemcpy2DAsync from the decoded surface failed",
        )
    }

    pub(crate) fn finish_oldest(&mut self) -> Option<Landed> {
        let InFlight {
            slot,
            request,
            error,
        } = self.queue.pop_front()?;
        let total =
            request.row_bytes * (request.luma_rows + request.chroma_rows * request.chroma_planes);
        let data = settle(error, || self.read(slot, total));
        self.ring.release(slot);
        Some(Landed {
            device: request.device,
            pts_us: request.pts_us,
            width: request.width,
            height: request.height,
            pixel: request.pixel,
            row_bytes: request.row_bytes,
            data,
        })
    }

    fn read(&self, slot: usize, total: usize) -> Result<Vec<u8>, Error> {
        let slot = self
            .slots
            .get(slot)
            .ok_or_else(|| Error::invalid_state("download slot out of range"))?;
        {
            let _scope = Scope::enter(&self.context);
            driver(
                unsafe { cuEventSynchronize(slot.event) },
                "the asynchronous copy from the decoded surface failed",
            )?;
        }
        if total > self.frame_bytes {
            return Err(Error::invalid_state("a frame is larger than the ring"));
        }
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(unsafe { std::slice::from_raw_parts(slot.host, total) });
        Ok(out)
    }
}

fn settle(
    error: Option<Error>,
    read: impl FnOnce() -> Result<Vec<u8>, Error>,
) -> Result<Vec<u8>, Error> {
    match error {
        Some(e) => Err(e),
        None => read(),
    }
}

impl Drop for Download {
    fn drop(&mut self) {
        let _scope = Scope::enter(&self.context);
        if !self.stream.is_null() {
            unsafe { cuStreamSynchronize(self.stream) };
        }
        for slot in &self.slots {
            if !slot.event.is_null() {
                unsafe { cuEventDestroy_v2(slot.event) };
            }
            if !slot.host.is_null() {
                unsafe { cuMemFreeHost(slot.host.cast()) };
            }
        }
        if !self.stream.is_null() {
            unsafe { cuStreamDestroy_v2(self.stream) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{settle, Ring};
    use crate::Error;

    #[test]
    fn a_failing_async_copy_surfaces_in_its_own_process() {
        if std::env::var_os("HWMEDIA_GPU_TESTS").is_none() {
            return;
        }
        let exe = std::env::current_exe().expect("test binary");
        let status = std::process::Command::new(exe)
            .args([
                "--exact",
                "nvidia::download::tests::failing_copy_child",
                "--ignored",
            ])
            .status()
            .expect("child test process");
        assert!(status.success());
    }

    #[test]
    #[ignore]
    fn failing_copy_child() {
        let context = cudarc::driver::CudaContext::new(0).expect("cuda context");
        let bytes = 64 * 48 * 3 / 2;
        let mut download = super::Download::new(&context, bytes).expect("ring");
        let _scope = super::Scope::enter(&context);
        let mut device = 0u64;
        let allocated = unsafe { cudarc::driver::sys::cuMemAlloc_v2(&mut device, bytes) };
        assert_eq!(allocated, cudarc::driver::sys::CUresult::CUDA_SUCCESS);
        let request = super::Request {
            device,
            pitch: 16,
            chroma_offset: 64 * 48,
            row_bytes: 64,
            luma_rows: 48,
            chroma_rows: 24,
            chroma_planes: 1,
            pts_us: 7,
            width: 64,
            height: 48,
            pixel: crate::PixelFormat::Nv12,
        };
        download.queue(request).expect("queued");
        let landed = download.finish_oldest().expect("one in flight");
        assert!(landed.data.is_err());
        assert_eq!(landed.pts_us, 7);
        assert!(download.finish_oldest().is_none());
        unsafe { cudarc::driver::sys::cuMemFree_v2(device) };
    }

    #[test]
    fn a_queued_copy_error_surfaces_and_skips_the_read() {
        let mut read = false;
        let landed = settle(Some(Error::platform(1, "copy failed")), || {
            read = true;
            Ok(vec![1])
        });
        assert!(landed.is_err());
        assert!(!read);
        let landed = settle(None, || Ok(vec![1, 2]));
        assert_eq!(landed.ok(), Some(vec![1, 2]));
    }

    #[test]
    fn ring_never_hands_out_a_busy_slot() {
        let mut ring = Ring::new(3);
        let a = ring.acquire();
        let b = ring.acquire();
        let c = ring.acquire();
        assert_eq!((a, b, c), (Some(0), Some(1), Some(2)));
        assert_eq!(ring.acquire(), None);
        ring.release(1);
        assert_eq!(ring.acquire(), Some(1));
        assert_eq!(ring.acquire(), None);
    }

    #[test]
    fn ring_cycles_in_order_when_released_each_time() {
        let mut ring = Ring::new(3);
        let mut seen = Vec::new();
        for _ in 0..6 {
            let slot = ring.acquire();
            seen.push(slot);
            if let Some(slot) = slot {
                ring.release(slot);
            }
        }
        assert_eq!(
            seen,
            vec![Some(0), Some(1), Some(2), Some(0), Some(1), Some(2)]
        );
    }
}
