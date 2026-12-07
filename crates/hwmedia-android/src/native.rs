use std::sync::Arc;
use std::time::{Duration, Instant};

use hwmedia_core::{Error, FrameData, NativeFrame, NativeKind};
use ndk_sys::{
    AHardwareBuffer, AHardwareBuffer_acquire, AHardwareBuffer_release, AImage, AImageReader,
    AImageReader_acquireNextImage, AImageReader_delete, AImageReader_getWindow,
    AImageReader_newWithUsage, AImage_delete, AImage_getHardwareBuffer, ANativeWindow,
};

const READER_IMAGES: i32 = 6;
const FORMAT_PRIVATE: i32 = 35;
const USAGE_GPU_SAMPLED: u64 = 1 << 8;
const NO_BUFFER: i32 = -30001;
const WAIT: Duration = Duration::from_secs(2);

pub(crate) struct Reader {
    ptr: *mut AImageReader,
    window: *mut ANativeWindow,
}

unsafe impl Send for Reader {}

impl Reader {
    pub(crate) fn new(width: u32, height: u32) -> hwmedia_core::Result<Self> {
        let mut ptr: *mut AImageReader = std::ptr::null_mut();
        let code = unsafe {
            AImageReader_newWithUsage(
                width as i32,
                height as i32,
                FORMAT_PRIVATE,
                USAGE_GPU_SAMPLED,
                READER_IMAGES,
                &mut ptr,
            )
        };
        if code.0 != 0 || ptr.is_null() {
            return Err(Error::platform(
                i64::from(code.0),
                "AImageReader_newWithUsage failed",
            ));
        }
        let mut window: *mut ANativeWindow = std::ptr::null_mut();
        let code = unsafe { AImageReader_getWindow(ptr, &mut window) };
        if code.0 != 0 || window.is_null() {
            unsafe { AImageReader_delete(ptr) };
            return Err(Error::platform(
                i64::from(code.0),
                "AImageReader_getWindow failed",
            ));
        }
        Ok(Self { ptr, window })
    }

    pub(crate) fn window(&self) -> *mut ANativeWindow {
        self.window
    }

    pub(crate) fn next_frame(&mut self) -> hwmedia_core::Result<FrameData> {
        let deadline = Instant::now() + WAIT;
        loop {
            let mut image: *mut AImage = std::ptr::null_mut();
            let code = unsafe { AImageReader_acquireNextImage(self.ptr, &mut image) }.0;
            if code == 0 && !image.is_null() {
                return hardware_buffer_frame(image);
            }
            if code != NO_BUFFER && code != 0 {
                return Err(Error::platform(
                    i64::from(code),
                    "AImageReader_acquireNextImage failed",
                ));
            }
            if Instant::now() >= deadline {
                return Err(Error::platform(
                    0,
                    "the decoded frame never reached the image reader",
                ));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    pub(crate) fn drop_pending(&mut self) {
        loop {
            let mut image: *mut AImage = std::ptr::null_mut();
            let code = unsafe { AImageReader_acquireNextImage(self.ptr, &mut image) }.0;
            if code != 0 || image.is_null() {
                break;
            }
            unsafe { AImage_delete(image) };
        }
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        unsafe { AImageReader_delete(self.ptr) };
    }
}

struct Owned(*mut AHardwareBuffer);

unsafe impl Send for Owned {}
unsafe impl Sync for Owned {}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { AHardwareBuffer_release(self.0) };
    }
}

fn hardware_buffer_frame(image: *mut AImage) -> hwmedia_core::Result<FrameData> {
    let mut buffer: *mut AHardwareBuffer = std::ptr::null_mut();
    let code = unsafe { AImage_getHardwareBuffer(image, &mut buffer) }.0;
    if code != 0 || buffer.is_null() {
        unsafe { AImage_delete(image) };
        return Err(Error::platform(
            i64::from(code),
            "AImage_getHardwareBuffer failed",
        ));
    }
    unsafe { AHardwareBuffer_acquire(buffer) };
    unsafe { AImage_delete(image) };
    Ok(FrameData::Native(NativeFrame {
        kind: NativeKind::AHardwareBuffer,
        handle: buffer as usize,
        drm_fourcc: 0,
        drm_modifier: 0,
        device: None,
        dma_planes: Vec::new(),
        owner: Some(Arc::new(Owned(buffer))),
    }))
}
