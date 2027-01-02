use std::ffi::{c_int, c_long, c_ulong, c_void};
use std::mem::size_of;

pub const BUF_TYPE_CAPTURE_MPLANE: u32 = 9;
pub const BUF_TYPE_OUTPUT_MPLANE: u32 = 10;
pub const MEMORY_MMAP: u32 = 1;
pub const CAP_M2M_MPLANE: u32 = 0x0000_4000;
pub const CAP_STREAMING: u32 = 0x0400_0000;
pub const CAP_DEVICE_CAPS: u32 = 0x8000_0000;
pub const BUF_FLAG_ERROR: u32 = 0x0000_0040;
pub const BUF_FLAG_KEYFRAME: u32 = 0x0000_0008;
pub const CID_BITRATE_MODE: u32 = 0x0099_09ce;
pub const CID_BITRATE: u32 = 0x0099_09cf;
pub const CID_B_FRAMES: u32 = 0x0099_09ca;
pub const CID_REPEAT_SEQUENCE_HEADER: u32 = 0x0099_09e2;
pub const CID_FORCE_KEY_FRAME: u32 = 0x0099_09e5;
pub const CID_H264_I_PERIOD: u32 = 0x0099_0a66;
pub const BUF_FLAG_LAST: u32 = 0x0010_0000;
pub const EVENT_EOS: u32 = 2;
pub const EVENT_SOURCE_CHANGE: u32 = 5;
pub const EVENT_SRC_CH_RESOLUTION: u32 = 1;
pub const DEC_CMD_START: u32 = 0;
pub const DEC_CMD_STOP: u32 = 1;
pub const CID_MIN_BUFFERS_FOR_CAPTURE: u32 = 0x0098_0927;
pub const SEL_TGT_COMPOSE: u32 = 0x0100;
pub const MAX_PLANES: usize = 8;
pub const CTRL_FLAG_DISABLED: u32 = 0x0001;
pub const BUF_FLAG_REQUEST_FD: u32 = 0x0080_0000;
pub const CTRL_WHICH_REQUEST_VAL: u32 = 0x0f01_0000;
pub const POLLPRI: i16 = 0x0002;
pub const O_CLOEXEC: c_int = 0o2000000;

pub const fn fourcc(code: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*code)
}

pub const PIX_NV12: u32 = fourcc(b"NV12");
pub const PIX_NM12: u32 = fourcc(b"NM12");
pub const PIX_H264: u32 = fourcc(b"H264");
pub const PIX_H264_SLICE: u32 = fourcc(b"S264");
pub const PIX_HEVC_SLICE: u32 = fourcc(b"S265");
pub const PIX_VP8_FRAME: u32 = fourcc(b"VP8F");
pub const PIX_VP9_FRAME: u32 = fourcc(b"VP9F");
pub const PIX_AV1_FRAME: u32 = fourcc(b"AV1F");
pub const PIX_NV12_COL128: u32 = fourcc(b"NC12");
pub const PIX_NV12_10_COL128: u32 = fourcc(b"NC30");
pub const PIX_P010: u32 = fourcc(b"P010");
pub const PIX_P010M: u32 = fourcc(b"PM10");
pub const PIX_NV15: u32 = fourcc(b"NV15");
pub const PIX_NV12_COL128_MP: u32 = fourcc(b"Nc12");
pub const PIX_NV12_10_COL128_MP: u32 = fourcc(b"Nc30");

pub const CID_H264_LEVEL: u32 = 0x0099_0a67;
pub const CID_H264_PROFILE: u32 = 0x0099_0a6b;
pub const CID_HEVC_PROFILE: u32 = 0x0099_0b67;
pub const CID_HEVC_LEVEL: u32 = 0x0099_0b68;
pub const CID_STATELESS_BASE: u32 = 0x00a4_0900;
pub const CID_HEVC_SPS: u32 = CID_STATELESS_BASE + 400;
pub const CID_HEVC_PPS: u32 = CID_STATELESS_BASE + 401;
pub const CID_HEVC_SLICE_PARAMS: u32 = CID_STATELESS_BASE + 402;
pub const CID_HEVC_SCALING_MATRIX: u32 = CID_STATELESS_BASE + 403;
pub const CID_HEVC_DECODE_PARAMS: u32 = CID_STATELESS_BASE + 404;
pub const CID_HEVC_DECODE_MODE: u32 = CID_STATELESS_BASE + 405;
pub const CID_HEVC_START_CODE: u32 = CID_STATELESS_BASE + 406;
pub const PIX_HEVC: u32 = fourcc(b"HEVC");
pub const PIX_VP8: u32 = fourcc(b"VP80");
pub const PIX_VP9: u32 = fourcc(b"VP90");
pub const PIX_AV1: u32 = fourcc(b"AV01");

#[repr(C)]
pub struct Capability {
    pub driver: [u8; 16],
    pub card: [u8; 32],
    pub bus_info: [u8; 32],
    pub version: u32,
    pub capabilities: u32,
    pub device_caps: u32,
    pub reserved: [u32; 3],
}

#[repr(C)]
pub struct FmtDesc {
    pub index: u32,
    pub kind: u32,
    pub flags: u32,
    pub description: [u8; 32],
    pub pixelformat: u32,
    pub mbus_code: u32,
    pub reserved: [u32; 3],
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct PlaneFmt {
    pub sizeimage: u32,
    pub bytesperline: u32,
    pub reserved: [u16; 6],
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct PixMp {
    pub width: u32,
    pub height: u32,
    pub pixelformat: u32,
    pub field: u32,
    pub colorspace: u32,
    pub plane_fmt: [PlaneFmt; MAX_PLANES],
    pub num_planes: u8,
    pub flags: u8,
    pub ycbcr_enc: u8,
    pub quantization: u8,
    pub xfer_func: u8,
    pub reserved: [u8; 7],
}

#[repr(C)]
pub union FmtUnion {
    pub pix_mp: PixMp,
    pub raw: [u8; 200],
    pub align: *mut c_void,
}

#[repr(C)]
pub struct Format {
    pub kind: u32,
    pub fmt: FmtUnion,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Timeval {
    pub sec: c_long,
    pub usec: c_long,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Timespec {
    pub sec: c_long,
    pub nsec: c_long,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Timecode {
    pub kind: u32,
    pub flags: u32,
    pub frames: u8,
    pub seconds: u8,
    pub minutes: u8,
    pub hours: u8,
    pub userbits: [u8; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union PlaneM {
    pub mem_offset: u32,
    pub userptr: c_ulong,
    pub fd: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BufPlane {
    pub bytesused: u32,
    pub length: u32,
    pub m: PlaneM,
    pub data_offset: u32,
    pub reserved: [u32; 11],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union BufM {
    pub offset: u32,
    pub userptr: c_ulong,
    pub planes: *mut BufPlane,
    pub fd: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Buffer {
    pub index: u32,
    pub kind: u32,
    pub bytesused: u32,
    pub flags: u32,
    pub field: u32,
    pub timestamp: Timeval,
    pub timecode: Timecode,
    pub sequence: u32,
    pub memory: u32,
    pub m: BufM,
    pub length: u32,
    pub reserved2: u32,
    pub request_fd: i32,
}

#[repr(C)]
pub struct RequestBuffers {
    pub count: u32,
    pub kind: u32,
    pub memory: u32,
    pub capabilities: u32,
    pub flags: u8,
    pub reserved: [u8; 3],
}

#[repr(C)]
pub union EventU {
    pub src_change: u32,
    pub data: [u8; 64],
    pub align: u64,
}

#[repr(C)]
pub struct Event {
    pub kind: u32,
    pub u: EventU,
    pub pending: u32,
    pub sequence: u32,
    pub timestamp: Timespec,
    pub id: u32,
    pub reserved: [u32; 8],
}

#[repr(C)]
pub struct SubscribeEvent {
    pub kind: u32,
    pub id: u32,
    pub flags: u32,
    pub reserved: [u32; 5],
}

#[repr(C)]
pub union DecoderCmdU {
    pub raw: [u32; 16],
    pub align: u64,
}

#[repr(C)]
pub struct DecoderCmd {
    pub cmd: u32,
    pub flags: u32,
    pub u: DecoderCmdU,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
}

#[repr(C)]
pub struct Selection {
    pub kind: u32,
    pub target: u32,
    pub flags: u32,
    pub r: Rect,
    pub reserved: [u32; 9],
}

#[repr(C)]
pub struct Control {
    pub id: u32,
    pub value: i32,
}

#[repr(C)]
pub struct StreamParm {
    pub kind: u32,
    pub parm: [u32; 50],
}

#[repr(C)]
pub struct FrmSizeEnum {
    pub index: u32,
    pub pixel_format: u32,
    pub kind: u32,
    pub u: [u32; 6],
    pub reserved: [u32; 2],
}

#[repr(C)]
pub struct QueryExtCtrl {
    pub id: u32,
    pub kind: u32,
    pub name: [u8; 32],
    pub minimum: i64,
    pub maximum: i64,
    pub step: u64,
    pub default_value: i64,
    pub flags: u32,
    pub elem_size: u32,
    pub elems: u32,
    pub nr_of_dims: u32,
    pub dims: [u32; 4],
    pub reserved: [u32; 32],
}

#[repr(C, packed)]
pub struct QueryMenu {
    pub id: u32,
    pub index: u32,
    pub name: [u8; 32],
    pub reserved: u32,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct ExtControl {
    pub id: u32,
    pub size: u32,
    pub reserved2: [u32; 1],
    pub ptr: *mut c_void,
}

#[repr(C)]
pub struct ExtControls {
    pub which: u32,
    pub count: u32,
    pub error_idx: u32,
    pub request_fd: i32,
    pub reserved: [u32; 1],
    pub controls: *mut ExtControl,
}

#[repr(C)]
pub struct ExportBuffer {
    pub kind: u32,
    pub index: u32,
    pub plane: u32,
    pub flags: u32,
    pub fd: i32,
    pub reserved: [u32; 11],
}

#[repr(C)]
pub struct PollFd {
    pub fd: c_int,
    pub events: i16,
    pub revents: i16,
}

const IOC_WRITE: c_ulong = 1;
const IOC_READ: c_ulong = 2;

pub const fn ioc(dir: c_ulong, nr: c_ulong, size: usize) -> c_ulong {
    (dir << 30) | ((size as c_ulong) << 16) | ((b'V' as c_ulong) << 8) | nr
}

pub const VIDIOC_QUERYCAP: c_ulong = ioc(IOC_READ, 0, size_of::<Capability>());
pub const VIDIOC_ENUM_FMT: c_ulong = ioc(IOC_READ | IOC_WRITE, 2, size_of::<FmtDesc>());
pub const VIDIOC_G_FMT: c_ulong = ioc(IOC_READ | IOC_WRITE, 4, size_of::<Format>());
pub const VIDIOC_S_FMT: c_ulong = ioc(IOC_READ | IOC_WRITE, 5, size_of::<Format>());
pub const VIDIOC_TRY_FMT: c_ulong = ioc(IOC_READ | IOC_WRITE, 64, size_of::<Format>());
pub const VIDIOC_REQBUFS: c_ulong = ioc(IOC_READ | IOC_WRITE, 8, size_of::<RequestBuffers>());
pub const VIDIOC_QUERYBUF: c_ulong = ioc(IOC_READ | IOC_WRITE, 9, size_of::<Buffer>());
pub const VIDIOC_QBUF: c_ulong = ioc(IOC_READ | IOC_WRITE, 15, size_of::<Buffer>());
pub const VIDIOC_DQBUF: c_ulong = ioc(IOC_READ | IOC_WRITE, 17, size_of::<Buffer>());
pub const VIDIOC_STREAMON: c_ulong = ioc(IOC_WRITE, 18, size_of::<c_int>());
pub const VIDIOC_STREAMOFF: c_ulong = ioc(IOC_WRITE, 19, size_of::<c_int>());
pub const VIDIOC_EXPBUF: c_ulong = ioc(IOC_READ | IOC_WRITE, 16, size_of::<ExportBuffer>());
pub const VIDIOC_S_EXT_CTRLS: c_ulong = ioc(IOC_READ | IOC_WRITE, 72, size_of::<ExtControls>());
pub const MEDIA_IOC_REQUEST_ALLOC: c_ulong =
    (IOC_READ << 30) | ((size_of::<c_int>() as c_ulong) << 16) | ((b'|' as c_ulong) << 8) | 5;
pub const MEDIA_REQUEST_IOC_QUEUE: c_ulong = ((b'|' as c_ulong) << 8) | 0x80;
pub const VIDIOC_G_CTRL: c_ulong = ioc(IOC_READ | IOC_WRITE, 27, size_of::<Control>());
pub const VIDIOC_S_CTRL: c_ulong = ioc(IOC_READ | IOC_WRITE, 28, size_of::<Control>());
pub const VIDIOC_S_PARM: c_ulong = ioc(IOC_READ | IOC_WRITE, 22, size_of::<StreamParm>());
pub const VIDIOC_QUERYMENU: c_ulong = ioc(IOC_READ | IOC_WRITE, 37, size_of::<QueryMenu>());
pub const VIDIOC_QUERY_EXT_CTRL: c_ulong =
    ioc(IOC_READ | IOC_WRITE, 103, size_of::<QueryExtCtrl>());
pub const VIDIOC_ENUM_FRAMESIZES: c_ulong = ioc(IOC_READ | IOC_WRITE, 74, size_of::<FrmSizeEnum>());
pub const VIDIOC_DQEVENT: c_ulong = ioc(IOC_READ, 89, size_of::<Event>());
pub const VIDIOC_SUBSCRIBE_EVENT: c_ulong = ioc(IOC_WRITE, 90, size_of::<SubscribeEvent>());
pub const VIDIOC_G_SELECTION: c_ulong = ioc(IOC_READ | IOC_WRITE, 94, size_of::<Selection>());
pub const VIDIOC_DECODER_CMD: c_ulong = ioc(IOC_READ | IOC_WRITE, 96, size_of::<DecoderCmd>());

pub const O_RDWR: c_int = 2;
pub const O_NONBLOCK: c_int = 0o4000;
pub const PROT_READ: c_int = 1;
pub const PROT_WRITE: c_int = 2;
pub const MAP_SHARED: c_int = 1;

extern "C" {
    pub fn open(path: *const std::ffi::c_char, flags: c_int, ...) -> c_int;
    pub fn close(fd: c_int) -> c_int;
    pub fn ioctl(fd: c_int, request: c_ulong, arg: *mut c_void) -> c_int;
    pub fn mmap64(
        addr: *mut c_void,
        len: usize,
        prot: c_int,
        flags: c_int,
        fd: c_int,
        offset: i64,
    ) -> *mut c_void;
    pub fn munmap(addr: *mut c_void, len: usize) -> c_int;
    pub fn poll(fds: *mut PollFd, count: c_ulong, timeout_ms: c_int) -> c_int;
}

pub fn zeroed<T>() -> T {
    unsafe { std::mem::zeroed() }
}

pub fn timeval_of(pts_us: i64) -> Timeval {
    let pts = pts_us.max(0);
    Timeval {
        sec: (pts / 1_000_000) as c_long,
        usec: (pts % 1_000_000) as c_long,
    }
}

#[allow(clippy::unnecessary_cast)]
pub fn pts_of(t: &Timeval) -> i64 {
    t.sec as i64 * 1_000_000 + t.usec as i64
}

#[cfg(all(test, target_pointer_width = "64"))]
mod tests {
    use super::*;

    #[test]
    fn ioctl_numbers_match_the_kernel_headers_on_64_bit() {
        assert_eq!(VIDIOC_QUERYCAP, 0x8068_5600);
        assert_eq!(VIDIOC_ENUM_FMT, 0xc040_5602);
        assert_eq!(VIDIOC_G_FMT, 0xc0d0_5604);
        assert_eq!(VIDIOC_S_FMT, 0xc0d0_5605);
        assert_eq!(VIDIOC_REQBUFS, 0xc014_5608);
        assert_eq!(VIDIOC_QBUF, 0xc058_560f);
        assert_eq!(VIDIOC_DQBUF, 0xc058_5611);
        assert_eq!(VIDIOC_STREAMON, 0x4004_5612);
        assert_eq!(VIDIOC_DQEVENT, 0x8088_5659);
        assert_eq!(VIDIOC_SUBSCRIBE_EVENT, 0x4020_565a);
        assert_eq!(VIDIOC_DECODER_CMD, 0xc048_5660);
        assert_eq!(VIDIOC_S_CTRL, 0xc008_561c);
        assert_eq!(VIDIOC_S_PARM, 0xc0cc_5616);
        assert_eq!(VIDIOC_G_SELECTION, 0xc040_565e);
        assert_eq!(VIDIOC_QUERYMENU, 0xc02c_5625);
        assert_eq!(VIDIOC_QUERY_EXT_CTRL, 0xc0e8_5667);
        assert_eq!(VIDIOC_S_EXT_CTRLS, 0xc020_5648);
        assert_eq!(VIDIOC_EXPBUF, 0xc040_5610);
        assert_eq!(MEDIA_IOC_REQUEST_ALLOC, 0x8004_7c05);
        assert_eq!(MEDIA_REQUEST_IOC_QUEUE, 0x7c80);
        assert_eq!(size_of::<ExtControl>(), 20);
        assert_eq!(size_of::<ExtControls>(), 32);
        assert_eq!(size_of::<ExportBuffer>(), 64);
    }
}

#[cfg(test)]
mod common_tests {
    use super::*;

    #[test]
    fn fourcc_codes_are_little_endian_ascii() {
        assert_eq!(PIX_NV12, 0x3231_564e);
        assert_eq!(PIX_H264, 0x3436_3248);
    }

    #[test]
    fn timestamps_round_trip_through_a_timeval() {
        for pts in [0i64, 1, 999_999, 1_000_000, 123_456_789] {
            assert_eq!(pts_of(&timeval_of(pts)), pts);
        }
        assert_eq!(pts_of(&timeval_of(-5)), 0);
    }
}
