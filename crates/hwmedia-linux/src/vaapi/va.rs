use std::ffi::c_void;
use std::sync::{Arc, Mutex};

use hwmedia_core::{Error, Result};

use super::ffi::*;
use super::probe::Device;

pub fn check(dev: &Device, status: VaStatus, what: &str) -> Result<()> {
    if status == VA_STATUS_SUCCESS {
        Ok(())
    } else {
        Err(Error::platform(
            i64::from(status),
            format!("{what}: {}", dev.va.describe(status)),
        ))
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

pub struct SurfacePool {
    pub dev: Arc<Device>,
    pub width: u32,
    pub height: u32,
    ids: Vec<VaSurfaceId>,
    free: Mutex<Vec<VaSurfaceId>>,
}

impl SurfacePool {
    pub fn new(dev: &Arc<Device>, width: u32, height: u32, count: usize) -> Result<Arc<Self>> {
        let mut ids = vec![0 as VaSurfaceId; count];
        let mut format = SurfaceAttrib {
            kind: SURFACE_ATTRIB_PIXEL_FORMAT,
            flags: 2,
            value: GenericValue {
                kind: GENERIC_INTEGER,
                value: u64::from(FOURCC_NV12),
            },
        };
        let status = unsafe {
            (dev.va.create_surfaces)(
                dev.display,
                1,
                width,
                height,
                ids.as_mut_ptr(),
                count as u32,
                &mut format,
                1,
            )
        };
        check(dev, status, "vaCreateSurfaces")?;
        let free = ids.iter().rev().copied().collect();
        Ok(Arc::new(SurfacePool {
            dev: dev.clone(),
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
}

impl Context {
    pub fn new(
        dev: &Arc<Device>,
        config: &Config,
        width: u32,
        height: u32,
        targets: &mut [VaSurfaceId],
    ) -> Result<Context> {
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

    fn buffer_bytes(&self, kind: u32, data: *const c_void, size: usize) -> Result<VaBufferId> {
        let mut id = 0;
        let status = unsafe {
            (self.dev.va.create_buffer)(
                self.dev.display,
                self.id,
                kind,
                size as u32,
                1,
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
        let status = unsafe { (self.dev.va.sync_surface)(self.dev.display, surface) };
        check(&self.dev, status, "vaSyncSurface")
    }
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

pub fn nv12_format() -> ImageFormat {
    ImageFormat {
        fourcc: FOURCC_NV12,
        byte_order: 1,
        bits_per_pixel: 12,
        depth: 0,
        red_mask: 0,
        green_mask: 0,
        blue_mask: 0,
        alpha_mask: 0,
        reserved: [0; 4],
    }
}

impl<'a> MappedImage<'a> {
    pub fn create(dev: &'a Device, width: u32, height: u32) -> Result<Self> {
        let mut format = nv12_format();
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
