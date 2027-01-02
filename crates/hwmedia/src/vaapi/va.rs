use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::{ChromaFormat, Error, PixelFormat, Result};

use super::caps::*;
use super::ffi::*;
use super::probe::Device;

pub fn check(dev: &Device, status: VaStatus, what: &str) -> Result<()> {
    if status == VA_STATUS_SUCCESS {
        Ok(())
    } else {
        Err(status_error(
            status,
            format!("{what}: {}", dev.va.describe(status)),
        ))
    }
}

fn status_error(status: VaStatus, message: String) -> Error {
    match status {
        VA_STATUS_ERROR_UNSUPPORTED_PROFILE
        | VA_STATUS_ERROR_UNSUPPORTED_ENTRYPOINT
        | VA_STATUS_ERROR_UNSUPPORTED_RT_FORMAT
        | VA_STATUS_ERROR_RESOLUTION_NOT_SUPPORTED => {
            Error::unsupported(crate::Layer::Backend, message)
        }
        _ => Error::platform(i64::from(status), message),
    }
}

pub fn align16(value: u32) -> u32 {
    value.div_ceil(16) * 16
}

pub struct Config {
    pub dev: Arc<Device>,
    pub id: VaConfigId,
}

impl Config {
    pub fn new(
        dev: &Arc<Device>,
        profile: i32,
        entrypoint: i32,
        attribs: &mut [ConfigAttrib],
    ) -> Result<Config> {
        let mut id = 0;
        let status = unsafe {
            (dev.va.create_config)(
                dev.display,
                profile,
                entrypoint,
                attribs.as_mut_ptr(),
                attribs.len() as i32,
                &mut id,
            )
        };
        check(dev, status, "vaCreateConfig")?;
        Ok(Config {
            dev: dev.clone(),
            id,
        })
    }
}

impl Drop for Config {
    fn drop(&mut self) {
        unsafe { (self.dev.va.destroy_config)(self.dev.display, self.id) };
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfaceFormat {
    pub rt: u32,
    pub fourcc: u32,
    pub bits_per_pixel: u32,
    pub bytes_per_sample: usize,
    pub pixel: PixelFormat,
}

pub const NV12: SurfaceFormat = SurfaceFormat {
    rt: RT_YUV420,
    fourcc: FOURCC_NV12,
    bits_per_pixel: 12,
    bytes_per_sample: 1,
    pixel: PixelFormat::Nv12,
};

pub const P010: SurfaceFormat = SurfaceFormat {
    rt: RT_YUV420_10,
    fourcc: FOURCC_P010,
    bits_per_pixel: 24,
    bytes_per_sample: 2,
    pixel: PixelFormat::P010,
};

pub const P012: SurfaceFormat = SurfaceFormat {
    rt: RT_YUV420_12,
    fourcc: FOURCC_P012,
    bits_per_pixel: 24,
    bytes_per_sample: 2,
    pixel: PixelFormat::P012,
};

pub const NV16: SurfaceFormat = SurfaceFormat {
    rt: RT_YUV422,
    fourcc: FOURCC_NV16,
    bits_per_pixel: 16,
    bytes_per_sample: 1,
    pixel: PixelFormat::Nv16,
};

pub const P210: SurfaceFormat = SurfaceFormat {
    rt: RT_YUV422_10,
    fourcc: FOURCC_P210,
    bits_per_pixel: 32,
    bytes_per_sample: 2,
    pixel: PixelFormat::P210,
};

pub const P216: SurfaceFormat = SurfaceFormat {
    rt: RT_YUV422_12,
    fourcc: FOURCC_P216,
    bits_per_pixel: 32,
    bytes_per_sample: 2,
    pixel: PixelFormat::P216,
};

pub const I444: SurfaceFormat = SurfaceFormat {
    rt: RT_YUV444,
    fourcc: FOURCC_444P,
    bits_per_pixel: 24,
    bytes_per_sample: 1,
    pixel: PixelFormat::I444,
};

pub const P410: SurfaceFormat = SurfaceFormat {
    rt: RT_YUV444_10,
    fourcc: FOURCC_P410,
    bits_per_pixel: 48,
    bytes_per_sample: 2,
    pixel: PixelFormat::I444P16,
};

pub const P412: SurfaceFormat = SurfaceFormat {
    rt: RT_YUV444_12,
    fourcc: FOURCC_P412,
    bits_per_pixel: 48,
    bytes_per_sample: 2,
    pixel: PixelFormat::I444P12,
};

const fn packed(
    rt: u32,
    fourcc: u32,
    bits_per_pixel: u32,
    bytes_per_sample: usize,
    pixel: PixelFormat,
) -> SurfaceFormat {
    SurfaceFormat {
        rt,
        fourcc,
        bits_per_pixel,
        bytes_per_sample,
        pixel,
    }
}

pub const YUY2: SurfaceFormat = packed(RT_YUV422, FOURCC_YUY2, 16, 1, PixelFormat::Nv16);
pub const Y210: SurfaceFormat = packed(RT_YUV422_10, FOURCC_Y210, 32, 2, PixelFormat::P210);
pub const Y212: SurfaceFormat = packed(RT_YUV422_12, FOURCC_Y212, 32, 2, PixelFormat::P216);
pub const XYUV: SurfaceFormat = packed(RT_YUV444, FOURCC_XYUV, 32, 1, PixelFormat::I444);
pub const Y410: SurfaceFormat = packed(RT_YUV444_10, FOURCC_Y410, 32, 2, PixelFormat::I444P16);
pub const Y412: SurfaceFormat = packed(RT_YUV444_12, FOURCC_Y412, 64, 2, PixelFormat::I444P12);

impl SurfaceFormat {
    pub fn of_depth(depth: u8) -> Result<SurfaceFormat> {
        SurfaceFormat::of(depth, ChromaFormat::Yuv420)
    }

    pub fn of(depth: u8, chroma: ChromaFormat) -> Result<SurfaceFormat> {
        match (depth, chroma) {
            (8, ChromaFormat::Yuv420) => Ok(NV12),
            (10, ChromaFormat::Yuv420) => Ok(P010),
            (12, ChromaFormat::Yuv420) => Ok(P012),
            (8, ChromaFormat::Yuv422) => Ok(YUY2),
            (10, ChromaFormat::Yuv422) => Ok(Y210),
            (12, ChromaFormat::Yuv422) => Ok(Y212),
            (8, ChromaFormat::Yuv444) => Ok(XYUV),
            (10, ChromaFormat::Yuv444) => Ok(Y410),
            (12, ChromaFormat::Yuv444) => Ok(Y412),
            (depth, chroma) => Err(Error::unsupported(
                crate::Layer::Capability,
                format!("{depth} bit {chroma:?} video is not handled through VA-API"),
            )),
        }
    }

    fn fallback(&self) -> Option<SurfaceFormat> {
        match self.fourcc {
            FOURCC_YUY2 => Some(NV16),
            FOURCC_Y210 => Some(P210),
            FOURCC_Y212 => Some(P216),
            FOURCC_XYUV => Some(I444),
            FOURCC_Y410 => Some(P410),
            FOURCC_Y412 => Some(P412),
            _ => None,
        }
    }

    pub fn chroma(&self) -> ChromaFormat {
        match self.pixel {
            PixelFormat::Nv12 | PixelFormat::P010 | PixelFormat::P012 => ChromaFormat::Yuv420,
            PixelFormat::Nv16 | PixelFormat::P210 | PixelFormat::P216 => ChromaFormat::Yuv422,
            PixelFormat::I444 | PixelFormat::I444P16 | PixelFormat::I444P12 => ChromaFormat::Yuv444,
            _ => ChromaFormat::Yuv420,
        }
    }

    pub fn depth(&self) -> u8 {
        match self.pixel {
            PixelFormat::P010 | PixelFormat::P210 | PixelFormat::I444P16 => 10,
            PixelFormat::P012 | PixelFormat::P216 | PixelFormat::I444P12 => 12,
            _ => 8,
        }
    }

    pub fn chroma_downsample(&self) -> (usize, usize) {
        match self.chroma() {
            ChromaFormat::Yuv420 => (2, 2),
            ChromaFormat::Yuv422 => (2, 1),
            _ => (1, 1),
        }
    }
}

pub struct SurfacePool {
    pub dev: Arc<Device>,
    pub format: SurfaceFormat,
    pub width: u32,
    pub height: u32,
    ids: Vec<VaSurfaceId>,
    free: Mutex<Vec<VaSurfaceId>>,
}

impl SurfacePool {
    pub fn new(
        dev: &Arc<Device>,
        format: SurfaceFormat,
        width: u32,
        height: u32,
        count: usize,
    ) -> Result<Arc<Self>> {
        match Self::create(dev, format, width, height, count) {
            Err(e) if e.kind == crate::ErrorKind::Unsupported => match format.fallback() {
                Some(other) => Self::create(dev, other, width, height, count),
                None => Err(e),
            },
            made => made,
        }
    }

    fn create(
        dev: &Arc<Device>,
        format: SurfaceFormat,
        width: u32,
        height: u32,
        count: usize,
    ) -> Result<Arc<Self>> {
        let mut ids = vec![0 as VaSurfaceId; count];
        let mut attrib = SurfaceAttrib {
            kind: SURFACE_ATTRIB_PIXEL_FORMAT,
            flags: 2,
            value: GenericValue {
                kind: GENERIC_INTEGER,
                value: u64::from(format.fourcc),
            },
        };
        let status = unsafe {
            (dev.va.create_surfaces)(
                dev.display,
                format.rt,
                width,
                height,
                ids.as_mut_ptr(),
                count as u32,
                &mut attrib,
                1,
            )
        };
        check(dev, status, "vaCreateSurfaces")?;
        let free = ids.iter().rev().copied().collect();
        Ok(Arc::new(SurfacePool {
            dev: dev.clone(),
            format,
            width,
            height,
            ids,
            free: Mutex::new(free),
        }))
    }

    pub fn ids(&self) -> Vec<VaSurfaceId> {
        self.ids.clone()
    }

    pub fn available(&self) -> usize {
        self.free.lock().map(|f| f.len()).unwrap_or(0)
    }

    pub fn take(self: &Arc<Self>) -> Option<Arc<Surface>> {
        let id = self.free.lock().ok()?.pop()?;
        Some(Arc::new(Surface {
            id,
            pool: self.clone(),
        }))
    }
}

impl Drop for SurfacePool {
    fn drop(&mut self) {
        unsafe {
            (self.dev.va.destroy_surfaces)(
                self.dev.display,
                self.ids.as_mut_ptr(),
                self.ids.len() as i32,
            )
        };
    }
}

pub struct Surface {
    pub id: VaSurfaceId,
    pub pool: Arc<SurfacePool>,
}

impl Drop for Surface {
    fn drop(&mut self) {
        if let Ok(mut free) = self.pool.free.lock() {
            free.push(self.id);
        }
    }
}

pub struct Context {
    pub dev: Arc<Device>,
    pub id: VaContextId,
    pub deadline: Duration,
    _claim: Option<crate::gpu_guard::Claim>,
}

impl Context {
    pub fn new(
        dev: &Arc<Device>,
        config: &Config,
        width: u32,
        height: u32,
        targets: &mut [VaSurfaceId],
    ) -> Result<Context> {
        let claim = claim_nvidia(dev)?;
        let _serial = dev.is_nvidia().then(crate::gpu_guard::nvidia_vaapi_lock);
        let mut id = 0;
        let status = unsafe {
            (dev.va.create_context)(
                dev.display,
                config.id,
                width as i32,
                height as i32,
                VA_PROGRESSIVE,
                targets.as_mut_ptr(),
                targets.len() as i32,
                &mut id,
            )
        };
        check(dev, status, "vaCreateContext")?;
        Ok(Context {
            dev: dev.clone(),
            id,
            deadline: SYNC_DEADLINE,
            _claim: claim,
        })
    }

    pub fn buffer<T>(&self, kind: u32, data: &T) -> Result<VaBufferId> {
        self.buffer_bytes(
            kind,
            data as *const T as *const c_void,
            std::mem::size_of::<T>(),
        )
    }

    pub fn buffer_slice(&self, kind: u32, data: &[u8]) -> Result<VaBufferId> {
        self.buffer_bytes(kind, data.as_ptr() as *const c_void, data.len())
    }

    pub fn buffer_array<T: Copy>(&self, kind: u32, data: &[T]) -> Result<VaBufferId> {
        self.buffer_elements(
            kind,
            data.as_ptr() as *const c_void,
            std::mem::size_of::<T>(),
            data.len(),
        )
    }

    fn buffer_bytes(&self, kind: u32, data: *const c_void, size: usize) -> Result<VaBufferId> {
        self.buffer_elements(kind, data, size, 1)
    }

    fn buffer_elements(
        &self,
        kind: u32,
        data: *const c_void,
        size: usize,
        count: usize,
    ) -> Result<VaBufferId> {
        let mut id = 0;
        let status = unsafe {
            (self.dev.va.create_buffer)(
                self.dev.display,
                self.id,
                kind,
                size as u32,
                count as u32,
                data as *mut c_void,
                &mut id,
            )
        };
        check(&self.dev, status, "vaCreateBuffer")?;
        Ok(id)
    }

    pub fn empty_buffer(&self, kind: u32, size: usize) -> Result<VaBufferId> {
        self.buffer_bytes(kind, std::ptr::null(), size)
    }

    pub fn destroy_buffer(&self, id: VaBufferId) {
        unsafe { (self.dev.va.destroy_buffer)(self.dev.display, id) };
    }

    pub fn picture(&self, target: VaSurfaceId, buffers: &mut [VaBufferId]) -> Result<()> {
        let va = &self.dev.va;
        let status = unsafe { (va.begin_picture)(self.dev.display, self.id, target) };
        check(&self.dev, status, "vaBeginPicture")?;
        let status = unsafe {
            (va.render_picture)(
                self.dev.display,
                self.id,
                buffers.as_mut_ptr(),
                buffers.len() as i32,
            )
        };
        if let Err(e) = check(&self.dev, status, "vaRenderPicture") {
            unsafe { (va.end_picture)(self.dev.display, self.id) };
            return Err(e);
        }
        let status = unsafe { (va.end_picture)(self.dev.display, self.id) };
        check(&self.dev, status, "vaEndPicture")
    }

    pub fn sync(&self, surface: VaSurfaceId) -> Result<()> {
        let _serial = self
            .dev
            .is_nvidia()
            .then(crate::gpu_guard::nvidia_vaapi_lock);
        let sync = self.dev.va.sync_surface;
        let display = self.dev.display as usize;
        run_bounded(self.deadline, move || unsafe {
            sync(display as VaDisplay, surface)
        })
        .and_then(|status| check(&self.dev, status, "vaSyncSurface"))
    }
}

fn claim_nvidia(dev: &Device) -> Result<Option<crate::gpu_guard::Claim>> {
    if !dev.is_nvidia() {
        return Ok(None);
    }
    let bus = dev.identity.pci_bus_id.clone();
    if let Some(bus) = &bus {
        let visible = super::nvd::visible_topology();
        super::nvd::check_narrowing(visible.len(), super::nvd::installed_gpus())
            .map_err(|e| Error::unsupported(crate::Layer::Backend, e))?;
        let nvd_gpu = std::env::var("NVD_GPU").ok();
        super::nvd::check_ordinal(bus, nvd_gpu.as_deref(), &visible)
            .map_err(|e| Error::unsupported(crate::Layer::Backend, e))?;
    }
    crate::gpu_guard::global()
        .claim(crate::gpu_guard::Kind::NvidiaVaapi, bus)
        .map(Some)
}

const HEALTHY_SYNC_MAX_MS: u64 = 82;
const HEALTHY_SYNC_FACTOR: u64 = 100;
pub const SYNC_DEADLINE: Duration =
    Duration::from_millis(HEALTHY_SYNC_MAX_MS * HEALTHY_SYNC_FACTOR);

pub fn run_bounded<T: Send + 'static>(
    deadline: Duration,
    call: impl FnOnce() -> T + Send + 'static,
) -> Result<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("hwmedia-vaapi-sync".into())
        .spawn(move || {
            let _ = tx.send(call());
        })
        .map_err(|e| Error::platform(-1, format!("vaSyncSurface watchdog thread: {e}")))?;
    rx.recv_timeout(deadline).map_err(|_| {
        Error::platform(
            -1,
            format!(
                "vaSyncSurface did not return within {} ms, the driver is wedged (NVIDIA VA-API needs NVD_GPU to name a visible CUDA ordinal and must not share a process with other GPU contexts)",
                deadline.as_millis()
            ),
        )
    })
}

impl Drop for Context {
    fn drop(&mut self) {
        unsafe { (self.dev.va.destroy_context)(self.dev.display, self.id) };
    }
}

pub struct MappedImage<'a> {
    dev: &'a Device,
    pub image: Image,
    pub data: *mut u8,
}

fn image_format(format: SurfaceFormat) -> ImageFormat {
    ImageFormat {
        fourcc: format.fourcc,
        byte_order: 1,
        bits_per_pixel: format.bits_per_pixel,
        depth: 0,
        red_mask: 0,
        green_mask: 0,
        blue_mask: 0,
        alpha_mask: 0,
        reserved: [0; 4],
    }
}

impl<'a> MappedImage<'a> {
    pub fn create(dev: &'a Device, format: SurfaceFormat, width: u32, height: u32) -> Result<Self> {
        let mut format = image_format(format);
        let mut image: Image = unsafe { std::mem::zeroed() };
        let status = unsafe {
            (dev.va.create_image)(
                dev.display,
                &mut format,
                width as i32,
                height as i32,
                &mut image,
            )
        };
        check(dev, status, "vaCreateImage")?;
        let mut data: *mut c_void = std::ptr::null_mut();
        let status = unsafe { (dev.va.map_buffer)(dev.display, image.buf, &mut data) };
        if let Err(e) = check(dev, status, "vaMapBuffer") {
            unsafe { (dev.va.destroy_image)(dev.display, image.image_id) };
            return Err(e);
        }
        Ok(MappedImage {
            dev,
            image,
            data: data as *mut u8,
        })
    }

    pub fn of_surface(dev: &'a Device, format: SurfaceFormat, surface: &Surface) -> Result<Self> {
        let mut image: Image = unsafe { std::mem::zeroed() };
        let status = unsafe { (dev.va.derive_image)(dev.display, surface.id, &mut image) };
        check(dev, status, "vaDeriveImage")?;
        let mut data: *mut c_void = std::ptr::null_mut();
        let status = unsafe { (dev.va.map_buffer)(dev.display, image.buf, &mut data) };
        if let Err(e) = check(dev, status, "vaMapBuffer") {
            unsafe { (dev.va.destroy_image)(dev.display, image.image_id) };
            return Err(e);
        }
        if image.format.fourcc == 0 {
            image.format.fourcc = format.fourcc;
        }
        Ok(MappedImage {
            dev,
            image,
            data: data as *mut u8,
        })
    }

    pub fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.data, self.image.data_size as usize) }
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.data, self.image.data_size as usize) }
    }
}

impl Drop for MappedImage<'_> {
    fn drop(&mut self) {
        unsafe {
            (self.dev.va.unmap_buffer)(self.dev.display, self.image.buf);
            (self.dev.va.destroy_image)(self.dev.display, self.image.image_id);
        }
    }
}

pub const VA_PROGRESSIVE: i32 = 1;

#[cfg(test)]
mod poll_tests {
    use super::*;

    #[test]
    fn blocked_call_times_out_instead_of_blocking() {
        let err = run_bounded(Duration::from_millis(30), || {
            std::thread::sleep(Duration::from_secs(2))
        })
        .unwrap_err();
        assert!(err.message.contains("wedged"));
    }

    #[test]
    fn what_the_hardware_lacks_is_unsupported_and_a_failure_stays_platform() {
        for status in [0x0c, 0x0d, 0x0e, 0x13] {
            let err = status_error(status, "x".into());
            assert_eq!(err.kind, crate::ErrorKind::Unsupported, "{status}");
        }
        let err = status_error(1, "x".into());
        assert_eq!(err.kind, crate::ErrorKind::Platform(1));
    }

    #[test]
    fn finished_call_returns_its_value() {
        assert_eq!(run_bounded(Duration::from_secs(5), || 7).unwrap(), 7);
    }
}
