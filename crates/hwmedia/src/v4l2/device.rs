use std::ffi::{c_int, c_void, CString};
use std::os::fd::{FromRawFd, OwnedFd};
use std::ptr;

use crate::{Error, Layer, Result};

use crate::v4l2::probe::{media_node_of, NodeProbe};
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

    pub fn driver_name(&self) -> String {
        self.query_caps().map_or_else(
            |_| String::new(),
            |cap| {
                let name = cap.driver.split(|b| *b == 0).next().unwrap_or_default();
                String::from_utf8_lossy(name).into_owned()
            },
        )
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

    pub fn export_capture(&self, index: u32, plane: u32) -> Result<OwnedFd> {
        let mut e: ExportBuffer = zeroed();
        e.kind = BUF_TYPE_CAPTURE_MPLANE;
        e.index = index;
        e.plane = plane;
        e.flags = (O_CLOEXEC | O_RDWR) as u32;
        self.check("VIDIOC_EXPBUF", VIDIOC_EXPBUF, &mut e)?;
        Ok(unsafe { OwnedFd::from_raw_fd(e.fd) })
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

    fn try_size(&self, pixel_format: u32, asked: u32) -> Option<(u32, u32)> {
        let mut fmt: Format = zeroed();
        fmt.kind = BUF_TYPE_OUTPUT_MPLANE;
        fmt.fmt.pix_mp.pixelformat = pixel_format;
        fmt.fmt.pix_mp.width = asked;
        fmt.fmt.pix_mp.height = asked;
        fmt.fmt.pix_mp.num_planes = 1;
        self.call(VIDIOC_TRY_FMT, &mut fmt).ok()?;
        let got = unsafe { fmt.fmt.pix_mp };
        (got.pixelformat == pixel_format).then_some((got.width, got.height))
    }

    pub fn size_range(&self, pixel_format: u32) -> ((u32, u32), (u32, u32)) {
        let mut s: FrmSizeEnum = zeroed();
        s.index = 0;
        s.pixel_format = pixel_format;
        if self.call(VIDIOC_ENUM_FRAMESIZES, &mut s).is_ok() {
            return (min_size_of(&s), max_size_of(&s));
        }
        let max = clamped_size(|asked| self.try_size(pixel_format, asked));
        let min = self.try_size(pixel_format, 1).unwrap_or((0, 0));
        (min, max)
    }

    pub fn control_range(&self, id: u32) -> Option<(i64, i64)> {
        let mut q: QueryExtCtrl = zeroed();
        q.id = id;
        self.call(VIDIOC_QUERY_EXT_CTRL, &mut q).ok()?;
        if q.flags & CTRL_FLAG_DISABLED != 0 {
            return None;
        }
        Some((q.minimum, q.maximum))
    }

    pub fn menu_items(&self, id: u32) -> Vec<u32> {
        let Some((min, max)) = self.control_range(id) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for index in min.max(0)..=max.min(255) {
            let mut m: QueryMenu = zeroed();
            m.id = id;
            m.index = index as u32;
            if self.call(VIDIOC_QUERYMENU, &mut m).is_ok() {
                out.push(index as u32);
            }
        }
        out
    }

    pub fn map_buffers(&self, kind: u32, count: u32, planes: usize) -> Result<Vec<Vec<Mapped>>> {
        let mut req: RequestBuffers = zeroed();
        req.count = count;
        req.kind = kind;
        req.memory = MEMORY_MMAP;
        self.check("VIDIOC_REQBUFS", VIDIOC_REQBUFS, &mut req)?;
        (0..req.count)
            .map(|index| {
                let mut info = [zeroed::<BufPlane>(); MAX_PLANES];
                let mut buf: Buffer = zeroed();
                buf.index = index;
                buf.kind = kind;
                buf.memory = MEMORY_MMAP;
                buf.length = planes as u32;
                buf.m.planes = info.as_mut_ptr();
                self.check("VIDIOC_QUERYBUF", VIDIOC_QUERYBUF, &mut buf)?;
                info.iter()
                    .take(planes)
                    .map(|p| Mapped::new(self, unsafe { p.m.mem_offset }, p.length as usize))
                    .collect()
            })
            .collect()
    }

    pub fn queue_buffer(
        &self,
        kind: u32,
        index: u32,
        planes: &mut [BufPlane],
        timestamp: Timeval,
    ) -> std::result::Result<(), i32> {
        let mut buf: Buffer = zeroed();
        buf.index = index;
        buf.kind = kind;
        buf.memory = MEMORY_MMAP;
        buf.length = planes.len() as u32;
        buf.timestamp = timestamp;
        buf.m.planes = planes.as_mut_ptr();
        self.call(VIDIOC_QBUF, &mut buf)
    }

    pub fn dequeue_buffer(
        &self,
        kind: u32,
        planes: usize,
    ) -> std::result::Result<(Buffer, [BufPlane; MAX_PLANES]), i32> {
        let mut info = [zeroed::<BufPlane>(); MAX_PLANES];
        let mut buf: Buffer = zeroed();
        buf.kind = kind;
        buf.memory = MEMORY_MMAP;
        buf.length = planes as u32;
        buf.m.planes = info.as_mut_ptr();
        self.call(VIDIOC_DQBUF, &mut buf)?;
        Ok((buf, info))
    }

    pub fn stream_on(&self, kind: u32) -> Result<()> {
        let mut kind = kind as i32;
        self.check("VIDIOC_STREAMON", VIDIOC_STREAMON, &mut kind)
    }

    pub fn set_control(&self, id: u32, value: i32) -> Result<()> {
        let mut ctrl = Control { id, value };
        self.check(
            &format!("VIDIOC_S_CTRL {id:#x} = {value}"),
            VIDIOC_S_CTRL,
            &mut ctrl,
        )
    }

    pub fn probe_node(&self) -> NodeProbe {
        let output_formats = self.output_formats();
        let (min_sizes, max_sizes) = output_formats
            .iter()
            .map(|f| {
                let (min, max) = self.size_range(*f);
                ((*f, min), (*f, max))
            })
            .unzip();
        let controls = [
            CID_HEVC_SPS,
            CID_HEVC_PPS,
            CID_HEVC_SLICE_PARAMS,
            CID_HEVC_SCALING_MATRIX,
            CID_HEVC_DECODE_PARAMS,
            CID_HEVC_DECODE_MODE,
            CID_HEVC_START_CODE,
        ]
        .into_iter()
        .filter(|id| self.control_range(*id).is_some())
        .collect();
        let node = self.path.rsplit('/').next().unwrap_or_default();
        let driver = self.driver_name();
        NodeProbe {
            driver,
            output_formats,
            capture_formats: self.capture_formats(),
            min_sizes,
            max_sizes,
            controls,
            h264_profile_menu: self.menu_items(CID_H264_PROFILE),
            h264_level_menu: self.menu_items(CID_H264_LEVEL),
            bitrate_modes: self.menu_items(CID_BITRATE_MODE),
            max_b_frames: self.control_range(CID_B_FRAMES).map(|(_, max)| max),
            hevc_profile_menu: self.menu_items(CID_HEVC_PROFILE),
            hevc_level_menu: self.menu_items(CID_HEVC_LEVEL),
            decode_modes: self.menu_items(CID_HEVC_DECODE_MODE),
            start_codes: self.menu_items(CID_HEVC_START_CODE),
            media: media_node_of(&std::path::Path::new("/sys/class/video4linux").join(node)),
        }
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

pub fn min_size_of(s: &FrmSizeEnum) -> (u32, u32) {
    match s.kind {
        2 | 3 => (s.u[0], s.u[3]),
        _ => (0, 0),
    }
}

pub fn max_size_of(s: &FrmSizeEnum) -> (u32, u32) {
    match s.kind {
        1 => (s.u[0], s.u[1]),
        2 | 3 => (s.u[1], s.u[4]),
        _ => (0, 0),
    }
}

pub fn clamped_size(try_size: impl Fn(u32) -> Option<(u32, u32)>) -> (u32, u32) {
    match try_size(u32::MAX) {
        Some((w, h)) if w < u32::MAX && h < u32::MAX => (w, h),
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
        assert_eq!(min_size_of(&s), (16, 16));
        assert_eq!(max_size_of(&s), (4096, 4096));
    }

    #[test]
    fn a_discrete_frame_size_reports_that_size() {
        let s = size_enum(1, [1920, 1080, 0, 0, 0, 0]);
        assert_eq!(max_size_of(&s), (1920, 1080));
    }
}
