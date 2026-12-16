use std::ffi::{c_int, c_void, CString};
use std::ptr;

use crate::{Error, Layer, Result};

use crate::v4l2::sys::*;

extern "C" {
    fn __errno_location() -> *mut c_int;
}

pub const EAGAIN: i32 = 11;
pub const EPIPE: i32 = 32;
pub const EINTR: i32 = 4;

pub fn errno() -> i32 {
    unsafe { *__errno_location() }
}

fn trace_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("HWMEDIA_V4L2_TRACE").is_some())
}

pub struct Device {
    fd: c_int,
    path: String,
}

impl Device {
    pub fn open(path: &str) -> Result<Self> {
        let c = CString::new(path)
            .map_err(|_| Error::invalid_config("the device path holds a zero byte"))?;
        let fd = unsafe { open(c.as_ptr(), O_RDWR | O_NONBLOCK) };
        if fd < 0 {
            return Err(Error::no_hardware(format!(
                "{path} cannot be opened (errno {})",
                errno()
            )));
        }
        Ok(Self {
            fd,
            path: path.to_string(),
        })
    }

    pub fn call<T>(&self, request: std::ffi::c_ulong, arg: &mut T) -> std::result::Result<(), i32> {
        let trace = trace_enabled();
        if trace {
            eprintln!("ioctl {request:#x} begin");
        }
        loop {
            let rc = unsafe { ioctl(self.fd, request, (arg as *mut T).cast::<c_void>()) };
            if rc == 0 {
                if trace {
                    eprintln!("ioctl {request:#x} ok");
                }
                return Ok(());
            }
            let e = errno();
            if e != EINTR {
                if trace && e != EAGAIN {
                    eprintln!("ioctl {request:#x} errno {e}");
                }
                return Err(e);
            }
        }
    }

    pub fn check<T>(&self, what: &str, request: std::ffi::c_ulong, arg: &mut T) -> Result<()> {
        self.call(request, arg).map_err(|e| {
            Error::platform(
                i64::from(e),
                format!("{what} failed on {} (errno {e})", self.path),
            )
        })
    }

    pub fn query_caps(&self) -> Result<Capability> {
        let mut cap: Capability = zeroed();
        self.check("VIDIOC_QUERYCAP", VIDIOC_QUERYCAP, &mut cap)?;
        Ok(cap)
    }

    pub fn is_stateful_decoder(&self) -> bool {
        let Ok(cap) = self.query_caps() else {
            return false;
        };
        let caps = if cap.capabilities & CAP_DEVICE_CAPS != 0 {
            cap.device_caps
        } else {
            cap.capabilities
        };
        caps & CAP_M2M_MPLANE != 0 && caps & CAP_STREAMING != 0
    }

    pub fn output_formats(&self) -> Vec<u32> {
        self.formats(BUF_TYPE_OUTPUT_MPLANE)
    }

    pub fn capture_formats(&self) -> Vec<u32> {
        self.formats(BUF_TYPE_CAPTURE_MPLANE)
    }

    fn formats(&self, kind: u32) -> Vec<u32> {
        let mut out = Vec::new();
        for index in 0..64u32 {
            let mut d: FmtDesc = zeroed();
            d.index = index;
            d.kind = kind;
            if self.call(VIDIOC_ENUM_FMT, &mut d).is_err() {
                break;
            }
            out.push(d.pixelformat);
        }
        out
    }

    pub fn max_size(&self, pixel_format: u32) -> (u32, u32) {
        let mut s: FrmSizeEnum = zeroed();
        s.index = 0;
        s.pixel_format = pixel_format;
        if self.call(VIDIOC_ENUM_FRAMESIZES, &mut s).is_err() {
            return (0, 0);
        }
        max_size_of(&s)
    }

    pub fn fail(&self, what: &str, e: i32) -> Error {
        Error::platform(
            i64::from(e),
            format!("{what} failed on {} (errno {e})", self.path),
        )
    }

    pub fn unsupported(&self, what: &str) -> Error {
        Error::unsupported(Layer::Backend, format!("{} {what}", self.path))
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        unsafe { close(self.fd) };
    }
}

pub fn max_size_of(s: &FrmSizeEnum) -> (u32, u32) {
    match s.kind {
        1 => (s.u[0], s.u[1]),
        2 | 3 => (s.u[1], s.u[4]),
        _ => (0, 0),
    }
}

pub struct Mapped {
    ptr: *mut c_void,
    len: usize,
}

unsafe impl Send for Mapped {}

impl Mapped {
    pub fn new(dev: &Device, offset: u32, len: usize) -> Result<Self> {
        let p = unsafe {
            mmap64(
                ptr::null_mut(),
                len,
                PROT_READ | PROT_WRITE,
                MAP_SHARED,
                dev.fd,
                i64::from(offset),
            )
        };
        if p as isize == -1 {
            return Err(dev.fail("mmap", errno()));
        }
        Ok(Self { ptr: p, len })
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr.cast::<u8>(), self.len) }
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.ptr.cast::<u8>(), self.len) }
    }
}

impl Drop for Mapped {
    fn drop(&mut self) {
        unsafe { munmap(self.ptr, self.len) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size_enum(kind: u32, u: [u32; 6]) -> FrmSizeEnum {
        let mut s: FrmSizeEnum = zeroed();
        s.kind = kind;
        s.u = u;
        s
    }

    #[test]
    fn a_stepwise_frame_size_range_reports_its_maximum_width_and_height() {
        let s = size_enum(3, [16, 4096, 2, 16, 4096, 2]);
        assert_eq!(max_size_of(&s), (4096, 4096));
    }

    #[test]
    fn a_discrete_frame_size_reports_that_size() {
        let s = size_enum(1, [1920, 1080, 0, 0, 0, 0]);
        assert_eq!(max_size_of(&s), (1920, 1080));
    }
}
