use std::collections::VecDeque;
use std::fs::OpenOptions;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

use crate::sand::SandLayout;
use crate::v4l2::device::{errno, Device, Mapped};
use crate::v4l2::hevc_controls::PictureControls;
use crate::v4l2::hevc_sys::{
    HevcDecodeParams, HevcPps, HevcScalingMatrix, HevcSliceParams, HevcSps,
};
use crate::v4l2::probe::{capture_bit_depth, DECODE_MODE_FRAME_BASED, STATELESS_CAPTURE_FORMATS};
use crate::v4l2::stateless::{CaptureFormat, DmaExport, Kernel, Plan};
use crate::v4l2::sys::*;
use crate::{Error, Layer, Result};

struct InFlight {
    id: u64,
    request: OwnedFd,
    output: u32,
    capture: usize,
}

pub struct RequestKernel {
    dev: Device,
    media: std::fs::File,
    capture_formats: Vec<u32>,
    start_code: u32,
    timeout_ms: i32,
    outputs: Vec<Mapped>,
    free_outputs: Vec<u32>,
    in_flight: VecDeque<InFlight>,
    captures: Vec<Vec<Mapped>>,
    plane_stride: Vec<u32>,
    layout: Option<SandLayout>,
    streaming: bool,
}

fn pick_capture_format(depth: u8, offered: &[u32]) -> Option<u32> {
    STATELESS_CAPTURE_FORMATS
        .into_iter()
        .find(|f| offered.contains(f) && capture_bit_depth(*f) == Some(depth))
}

fn control<T>(id: u32, payload: &mut T) -> ExtControl {
    ExtControl {
        id,
        size: std::mem::size_of::<T>() as u32,
        reserved2: [0],
        ptr: (payload as *mut T).cast(),
    }
}

fn value_control(id: u32, value: u32) -> ExtControl {
    ExtControl {
        id,
        size: 0,
        reserved2: [0],
        ptr: value as usize as *mut _,
    }
}

impl RequestKernel {
    pub fn open(
        video: &str,
        media: &str,
        capture_formats: Vec<u32>,
        start_code: u32,
        timeout: Option<std::time::Duration>,
    ) -> Result<Self> {
        let dev = Device::open(video)?;
        let media_file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(media)
            .map_err(|e| {
                Error::no_hardware(format!(
                    "{media} cannot be opened ({e}), the request API needs it"
                ))
            })?;
        Ok(Self {
            dev,
            media: media_file,
            capture_formats,
            start_code,
            timeout_ms: timeout.map_or(-1, |t| t.as_millis().min(i32::MAX as u128) as i32),
            outputs: Vec::new(),
            free_outputs: Vec::new(),
            in_flight: VecDeque::new(),
            captures: Vec::new(),
            plane_stride: Vec::new(),
            layout: None,
            streaming: false,
        })
    }

    fn set_controls(&self, which: u32, request_fd: RawFd, list: &mut [ExtControl]) -> Result<()> {
        let mut set = ExtControls {
            which,
            count: list.len() as u32,
            error_idx: 0,
            request_fd,
            reserved: [0],
            controls: list.as_mut_ptr(),
        };
        self.dev
            .check("VIDIOC_S_EXT_CTRLS", VIDIOC_S_EXT_CTRLS, &mut set)
    }

    fn stream(&mut self, on: bool) {
        for kind in [BUF_TYPE_OUTPUT_MPLANE, BUF_TYPE_CAPTURE_MPLANE] {
            let mut k = kind as i32;
            let _ = self.dev.call(
                if on {
                    VIDIOC_STREAMON
                } else {
                    VIDIOC_STREAMOFF
                },
                &mut k,
            );
        }
        self.streaming = on;
    }

    fn release(&mut self) {
        let _ = self.finish_until(u64::MAX);
        self.in_flight.clear();
        if self.streaming {
            self.stream(false);
        }
        self.outputs.clear();
        self.free_outputs.clear();
        self.captures.clear();
        for kind in [BUF_TYPE_OUTPUT_MPLANE, BUF_TYPE_CAPTURE_MPLANE] {
            let mut req: RequestBuffers = zeroed();
            req.kind = kind;
            req.memory = MEMORY_MMAP;
            let _ = self.dev.call(VIDIOC_REQBUFS, &mut req);
        }
    }

    fn request_buffers(&self, kind: u32, count: u32) -> Result<u32> {
        let mut req: RequestBuffers = zeroed();
        req.count = count;
        req.kind = kind;
        req.memory = MEMORY_MMAP;
        self.dev.check("VIDIOC_REQBUFS", VIDIOC_REQBUFS, &mut req)?;
        Ok(req.count)
    }

    fn map_buffer(&self, kind: u32, index: u32, planes: usize) -> Result<Vec<Mapped>> {
        let mut info = [zeroed::<BufPlane>(); MAX_PLANES];
        let mut buf: Buffer = zeroed();
        buf.index = index;
        buf.kind = kind;
        buf.memory = MEMORY_MMAP;
        buf.length = planes as u32;
        buf.m.planes = info.as_mut_ptr();
        self.dev
            .check("VIDIOC_QUERYBUF", VIDIOC_QUERYBUF, &mut buf)?;
        info.iter()
            .take(planes)
            .map(|p| Mapped::new(&self.dev, unsafe { p.m.mem_offset }, p.length as usize))
            .collect()
    }

    fn queue_buffer(
        &self,
        kind: u32,
        index: u32,
        planes: usize,
        used: u32,
        timestamp: Timeval,
        request: Option<RawFd>,
    ) -> Result<()> {
        let mut info = [zeroed::<BufPlane>(); MAX_PLANES];
        info[0].bytesused = used;
        let mut buf: Buffer = zeroed();
        buf.index = index;
        buf.kind = kind;
        buf.memory = MEMORY_MMAP;
        buf.length = planes as u32;
        buf.m.planes = info.as_mut_ptr();
        buf.timestamp = timestamp;
        if let Some(fd) = request {
            buf.flags |= BUF_FLAG_REQUEST_FD;
            buf.request_fd = fd;
        }
        self.dev.check("VIDIOC_QBUF", VIDIOC_QBUF, &mut buf)
    }

    fn dequeue(&self, kind: u32, planes: usize) -> Result<Buffer> {
        let mut info = [zeroed::<BufPlane>(); MAX_PLANES];
        let mut buf: Buffer = zeroed();
        buf.kind = kind;
        buf.memory = MEMORY_MMAP;
        buf.length = planes as u32;
        buf.m.planes = info.as_mut_ptr();
        self.dev.check("VIDIOC_DQBUF", VIDIOC_DQBUF, &mut buf)?;
        Ok(buf)
    }

    fn finish_until(&mut self, id: u64) -> Result<()> {
        while self.in_flight.front().is_some_and(|f| f.id <= id) {
            let done = self.in_flight.pop_front().expect("front exists");
            self.wait_request(done.request.as_raw_fd())?;
            let out = self.dequeue(BUF_TYPE_OUTPUT_MPLANE, 1)?;
            self.free_outputs.push(done.output);
            let cap = self.dequeue(BUF_TYPE_CAPTURE_MPLANE, 2)?;
            if pts_of(&cap.timestamp) as u64 != done.id {
                return Err(Error::platform(
                    0,
                    format!(
                        "the device finished picture {} when {} was expected",
                        pts_of(&cap.timestamp),
                        done.id
                    ),
                ));
            }
            if out.flags & BUF_FLAG_ERROR != 0 || cap.flags & BUF_FLAG_ERROR != 0 {
                return Err(Error::platform(
                    0,
                    "the device flagged the decoded picture as an error",
                ));
            }
        }
        Ok(())
    }

    fn wait_request(&self, fd: RawFd) -> Result<()> {
        let mut p = PollFd {
            fd,
            events: POLLPRI,
            revents: 0,
        };
        let rc = unsafe { poll(&mut p, 1, self.timeout_ms) };
        match rc {
            1 => Ok(()),
            0 => Err(Error::platform(
                0,
                format!(
                    "the decode request did not finish within {} ms",
                    self.timeout_ms
                ),
            )),
            _ => Err(Error::platform(
                i64::from(errno()),
                "poll on the decode request failed",
            )),
        }
    }

    fn alloc_request(&self) -> Result<OwnedFd> {
        let mut fd: i32 = -1;
        let rc = unsafe {
            ioctl(
                self.media.as_raw_fd(),
                MEDIA_IOC_REQUEST_ALLOC,
                (&mut fd as *mut i32).cast(),
            )
        };
        if rc != 0 {
            return Err(Error::platform(
                i64::from(errno()),
                "MEDIA_IOC_REQUEST_ALLOC failed",
            ));
        }
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }
}

impl Kernel for RequestKernel {
    fn configure(&mut self, plan: &Plan) -> Result<CaptureFormat> {
        self.release();
        let Some(format) = pick_capture_format(plan.bit_depth, &self.capture_formats) else {
            return Err(Error::unsupported(
                Layer::Capability,
                format!(
                    "the device offers no two plane column capture format for {} bit (offered {:?})",
                    plan.bit_depth,
                    self.capture_formats
                        .iter()
                        .map(|f| f.to_le_bytes().map(|b| b as char).iter().collect::<String>())
                        .collect::<Vec<_>>()
                ),
            ));
        };
        let mut sps: HevcSps = plan.sps;
        let mut mode = [
            value_control(CID_HEVC_DECODE_MODE, DECODE_MODE_FRAME_BASED),
            value_control(CID_HEVC_START_CODE, self.start_code),
            control(CID_HEVC_SPS, &mut sps),
        ];
        self.set_controls(0, -1, &mut mode)?;
        let mut out: Format = zeroed();
        out.kind = BUF_TYPE_OUTPUT_MPLANE;
        unsafe {
            out.fmt.pix_mp.width = plan.width;
            out.fmt.pix_mp.height = plan.height;
            out.fmt.pix_mp.pixelformat = PIX_HEVC_SLICE;
            out.fmt.pix_mp.num_planes = 1;
            out.fmt.pix_mp.plane_fmt[0].sizeimage = plan.max_coded_bytes as u32;
        }
        self.dev
            .check("VIDIOC_S_FMT (output)", VIDIOC_S_FMT, &mut out)?;
        let mut cap: Format = zeroed();
        cap.kind = BUF_TYPE_CAPTURE_MPLANE;
        cap.fmt.pix_mp.width = plan.width;
        cap.fmt.pix_mp.height = plan.height;
        cap.fmt.pix_mp.pixelformat = format;
        cap.fmt.pix_mp.num_planes = 2;
        self.dev
            .check("VIDIOC_S_FMT (capture)", VIDIOC_S_FMT, &mut cap)?;
        self.dev
            .check("VIDIOC_G_FMT (capture)", VIDIOC_G_FMT, &mut cap)?;
        let pix = unsafe { cap.fmt.pix_mp };
        let planes = usize::from(pix.num_planes);
        if pix.pixelformat != format || planes != 2 {
            return Err(self.dev.unsupported(&format!(
                "gave {} planes for the capture format, two are needed",
                planes
            )));
        }
        let sizes = [pix.plane_fmt[0].sizeimage, pix.plane_fmt[1].sizeimage];
        let col_height =
            SandLayout::col_height_from(sizes[0] as usize, plan.width as usize, plan.bit_depth);
        let layout = SandLayout {
            bit_depth: plan.bit_depth,
            col_height,
        };
        let outputs = self.request_buffers(BUF_TYPE_OUTPUT_MPLANE, plan.buffers as u32)?;
        for i in 0..outputs {
            let mut maps = self.map_buffer(BUF_TYPE_OUTPUT_MPLANE, i, 1)?;
            self.outputs.push(maps.remove(0));
            self.free_outputs.push(i);
        }
        let granted = self.request_buffers(BUF_TYPE_CAPTURE_MPLANE, plan.buffers as u32)? as usize;
        for i in 0..granted {
            let maps = self.map_buffer(BUF_TYPE_CAPTURE_MPLANE, i as u32, 2)?;
            self.captures.push(maps);
        }
        self.plane_stride = vec![pix.plane_fmt[0].bytesperline, pix.plane_fmt[1].bytesperline];
        self.stream(true);
        self.layout = Some(layout);
        Ok(CaptureFormat {
            pixel_format: format,
            layout,
            width: plan.width,
            stride: self.plane_stride[0],
            buffers: granted,
        })
    }

    fn queue(&mut self, picture: &PictureControls, id: u64, capture: usize) -> Result<()> {
        let busy = self
            .in_flight
            .iter()
            .find(|f| f.capture == capture)
            .map(|f| f.id);
        if let Some(id) = busy {
            self.finish_until(id)?;
        }
        if self.free_outputs.is_empty() {
            if let Some(oldest) = self.in_flight.front().map(|f| f.id) {
                self.finish_until(oldest)?;
            }
        }
        let request = self.alloc_request()?;
        let rfd = request.as_raw_fd();
        let mut sps = picture.sps;
        let mut pps: HevcPps = picture.pps;
        let mut decode: HevcDecodeParams = picture.decode;
        let mut slices: Vec<HevcSliceParams> = picture.slices.clone();
        let mut scaling: Option<HevcScalingMatrix> = picture.scaling;
        let mut list = vec![
            control(CID_HEVC_SPS, &mut sps),
            control(CID_HEVC_PPS, &mut pps),
        ];
        if let Some(s) = scaling.as_mut() {
            list.push(control(CID_HEVC_SCALING_MATRIX, s));
        }
        list.push(control(CID_HEVC_DECODE_PARAMS, &mut decode));
        list.push(ExtControl {
            id: CID_HEVC_SLICE_PARAMS,
            size: (slices.len() * std::mem::size_of::<HevcSliceParams>()) as u32,
            reserved2: [0],
            ptr: slices.as_mut_ptr().cast(),
        });
        self.set_controls(CTRL_WHICH_REQUEST_VAL, rfd, &mut list)?;
        let slot = self.free_outputs.pop().expect("a free output buffer");
        let map = &mut self.outputs[slot as usize];
        if picture.data.len() > map.len() {
            self.free_outputs.push(slot);
            return Err(Error::resource_limit(format!(
                "the picture data is {} bytes, the device output buffer holds {}",
                picture.data.len(),
                map.len()
            )));
        }
        map.bytes_mut()[..picture.data.len()].copy_from_slice(&picture.data);
        let stamp = timeval_of(id as i64);
        self.queue_buffer(BUF_TYPE_CAPTURE_MPLANE, capture as u32, 2, 0, stamp, None)?;
        self.queue_buffer(
            BUF_TYPE_OUTPUT_MPLANE,
            slot,
            1,
            picture.data.len() as u32,
            stamp,
            Some(rfd),
        )?;
        let rc = unsafe { ioctl(rfd, MEDIA_REQUEST_IOC_QUEUE, std::ptr::null_mut()) };
        if rc != 0 {
            return Err(Error::platform(
                i64::from(errno()),
                "MEDIA_REQUEST_IOC_QUEUE failed",
            ));
        }
        self.in_flight.push_back(InFlight {
            id,
            request,
            output: slot,
            capture,
        });
        Ok(())
    }

    fn complete(&mut self, id: u64) -> Result<()> {
        self.finish_until(id)
    }

    fn min_capture_buffers(&self) -> usize {
        let mut ctrl = Control {
            id: CID_MIN_BUFFERS_FOR_CAPTURE,
            value: 0,
        };
        match self.dev.call(VIDIOC_G_CTRL, &mut ctrl) {
            Ok(()) if ctrl.value > 0 => ctrl.value as usize,
            _ => 0,
        }
    }

    fn planes(&self, capture: usize) -> (&[u8], &[u8]) {
        let maps = &self.captures[capture];
        (maps[0].bytes(), maps[1].bytes())
    }

    fn export(&self, capture: usize) -> Result<Vec<DmaExport>> {
        (0..2u32)
            .map(|plane| {
                let mut e: ExportBuffer = zeroed();
                e.kind = BUF_TYPE_CAPTURE_MPLANE;
                e.index = capture as u32;
                e.plane = plane;
                e.flags = (O_CLOEXEC | O_RDWR) as u32;
                self.dev.check("VIDIOC_EXPBUF", VIDIOC_EXPBUF, &mut e)?;
                Ok(DmaExport {
                    fd: unsafe { OwnedFd::from_raw_fd(e.fd) },
                    offset: 0,
                    stride: self.plane_stride[plane as usize],
                })
            })
            .collect()
    }

    fn start_code(&self) -> bool {
        self.start_code != 0
    }
}

impl Drop for RequestKernel {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_capture_format_is_the_two_plane_column_format_of_the_depth() {
        let offered = [
            PIX_NV12_COL128_MP,
            PIX_NV12_10_COL128_MP,
            PIX_NV12_COL128,
            PIX_NV12_10_COL128,
        ];
        assert_eq!(pick_capture_format(8, &offered), Some(PIX_NV12_COL128_MP));
        assert_eq!(
            pick_capture_format(10, &offered),
            Some(PIX_NV12_10_COL128_MP)
        );
        assert_eq!(pick_capture_format(10, &[PIX_NV12_COL128_MP]), None);
        assert_eq!(pick_capture_format(8, &[PIX_NV12]), None);
        assert_eq!(pick_capture_format(12, &offered), None);
    }

    #[test]
    fn a_value_control_carries_its_value_in_the_union_slot() {
        let c = value_control(1, 7);
        let ptr = c.ptr as usize;
        assert_eq!(ptr, 7);
        assert_eq!({ c.size }, 0);
    }
}
