use std::ffi::c_int;
use std::fs::{self, File};
use std::os::fd::AsRawFd;
use std::sync::{Arc, Mutex};

use crate::{normalize_pci_bus_id, DeviceIdentity};

use super::caps::{codec_of, direction_of, ProbedConfig};
use super::decoder::export_dma;
use super::ffi::{
    ConfigAttrib, SurfaceAttrib, Va, VaConfigId, VaDisplay, ATTRIB_MAX_PICTURE_HEIGHT,
    ATTRIB_MAX_PICTURE_WIDTH, ATTRIB_RATE_CONTROL, ATTRIB_RT_FORMAT, SURFACE_ATTRIB_MAX_HEIGHT,
    SURFACE_ATTRIB_MAX_WIDTH, SURFACE_ATTRIB_MIN_HEIGHT, SURFACE_ATTRIB_MIN_WIDTH,
    SURFACE_ATTRIB_PIXEL_FORMAT, VA_ATTRIB_NOT_SUPPORTED, VA_STATUS_SUCCESS,
};
use super::va::{
    Config, SurfaceFormat, SurfacePool, NV12, P010, P012, XYUV, Y210, Y212, Y410, Y412, YUY2,
};

const LARGEST_CODING_BLOCK: u32 = 64;

pub struct Device {
    pub va: Arc<Va>,
    pub display: VaDisplay,
    pub vendor: String,
    pub identity: DeviceIdentity,
    _file: File,
}

unsafe impl Send for Device {}
unsafe impl Sync for Device {}

static SHARED: Mutex<Vec<(String, Arc<Device>)>> = Mutex::new(Vec::new());

impl Drop for Device {
    fn drop(&mut self) {
        unsafe { (self.va.terminate)(self.display) };
    }
}

pub fn cache_key(node: &str) -> String {
    fs::canonicalize(node)
        .unwrap_or_else(|_| node.into())
        .to_string_lossy()
        .into_owned()
}

pub fn node_identity(node: &str) -> DeviceIdentity {
    let name = node.rsplit('/').next().unwrap_or(node);
    let resolved = fs::canonicalize(node).unwrap_or_else(|_| node.into());
    let name = resolved
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.to_string());
    let name = name.as_str();
    let pci = fs::read_link(format!("/sys/class/drm/{name}/device"))
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .filter(|n| n.matches(':').count() == 2)
        .map(|n| normalize_pci_bus_id(&n));
    DeviceIdentity {
        pci_bus_id: pci,
        ..DeviceIdentity::default()
    }
}

pub fn render_nodes() -> Vec<String> {
    let Ok(dir) = fs::read_dir("/dev/dri") else {
        return Vec::new();
    };
    let mut nodes: Vec<String> = dir
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| name.starts_with("renderD"))
        .map(|name| format!("/dev/dri/{name}"))
        .collect();
    nodes.sort();
    nodes
}

impl Device {
    pub fn is_nvidia(&self) -> bool {
        let vendor = self.vendor.to_ascii_lowercase();
        vendor.contains("nvdec") || vendor.contains("nvidia")
    }

    pub fn shared(va: &Arc<Va>, node: &str) -> Result<Arc<Device>, String> {
        let key = cache_key(node);
        let mut shared = SHARED.lock().map_err(|e| e.to_string())?;
        if let Some((_, device)) = shared.iter().find(|(n, _)| *n == key) {
            return Ok(device.clone());
        }
        let device = Arc::new(Device::open(va, node)?);
        shared.push((key, device.clone()));
        Ok(device)
    }

    pub fn open(va: &Arc<Va>, node: &str) -> Result<Device, String> {
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(node)
            .map_err(|e| format!("{node}: {e}"))?;
        let display = unsafe { (va.get_display_drm)(file.as_raw_fd()) };
        if display.is_null() {
            return Err(format!("{node}: vaGetDisplayDRM returned null"));
        }
        let (mut major, mut minor) = (0, 0);
        let status = {
            let _starting = crate::gpu_guard::driver_start_lock();
            unsafe { (va.initialize)(display, &mut major, &mut minor) }
        };
        if status != VA_STATUS_SUCCESS {
            return Err(format!("{node}: vaInitialize: {}", va.describe(status)));
        }
        let vendor = va.vendor(display);
        Ok(Device {
            va: va.clone(),
            display,
            vendor,
            identity: node_identity(node),
            _file: file,
        })
    }

    pub fn profiles(&self) -> Vec<i32> {
        let capacity = unsafe { (self.va.max_num_profiles)(self.display) }.max(0) as usize;
        let mut list = vec![0 as c_int; capacity];
        let mut count = 0;
        let status =
            unsafe { (self.va.query_profiles)(self.display, list.as_mut_ptr(), &mut count) };
        if status != VA_STATUS_SUCCESS {
            return Vec::new();
        }
        list.truncate(count.max(0) as usize);
        list
    }

    pub fn entrypoints(&self, profile: i32) -> Vec<i32> {
        let capacity = unsafe { (self.va.max_num_entrypoints)(self.display) }.max(0) as usize;
        let mut list = vec![0 as c_int; capacity];
        let mut count = 0;
        let status = unsafe {
            (self.va.query_entrypoints)(self.display, profile, list.as_mut_ptr(), &mut count)
        };
        if status != VA_STATUS_SUCCESS {
            return Vec::new();
        }
        list.truncate(count.max(0) as usize);
        list
    }

    pub fn config_attribute(&self, profile: i32, entrypoint: i32, kind: u32) -> u32 {
        let mut attrib = ConfigAttrib { kind, value: 0 };
        let status =
            unsafe { (self.va.get_attribs)(self.display, profile, entrypoint, &mut attrib, 1) };
        if status != VA_STATUS_SUCCESS || attrib.value == VA_ATTRIB_NOT_SUPPORTED {
            0
        } else {
            attrib.value
        }
    }

    fn attributes(&self, profile: i32, entrypoint: i32) -> Option<[ConfigAttrib; 4]> {
        let mut attribs = [
            ConfigAttrib {
                kind: ATTRIB_RT_FORMAT,
                value: 0,
            },
            ConfigAttrib {
                kind: ATTRIB_RATE_CONTROL,
                value: 0,
            },
            ConfigAttrib {
                kind: ATTRIB_MAX_PICTURE_WIDTH,
                value: 0,
            },
            ConfigAttrib {
                kind: ATTRIB_MAX_PICTURE_HEIGHT,
                value: 0,
            },
        ];
        let status = unsafe {
            (self.va.get_attribs)(
                self.display,
                profile,
                entrypoint,
                attribs.as_mut_ptr(),
                attribs.len() as c_int,
            )
        };
        (status == VA_STATUS_SUCCESS).then_some(attribs)
    }

    fn surface_limits(
        &self,
        profile: i32,
        entrypoint: i32,
        rt_format: u32,
    ) -> Option<SurfaceLimits> {
        let mut attrib = ConfigAttrib {
            kind: ATTRIB_RT_FORMAT,
            value: rt_format,
        };
        let mut config: VaConfigId = 0;
        let status = unsafe {
            (self.va.create_config)(
                self.display,
                profile,
                entrypoint,
                &mut attrib,
                1,
                &mut config,
            )
        };
        if status != VA_STATUS_SUCCESS {
            return None;
        }
        let mut limits = SurfaceLimits::default();
        for item in self.surface_attributes(config) {
            let value = item.value.value as u32;
            match item.kind {
                SURFACE_ATTRIB_MIN_WIDTH => limits.min.0 = value,
                SURFACE_ATTRIB_MIN_HEIGHT => limits.min.1 = value,
                SURFACE_ATTRIB_MAX_WIDTH => limits.max.0 = value,
                SURFACE_ATTRIB_MAX_HEIGHT => limits.max.1 = value,
                _ => {}
            }
        }
        unsafe { (self.va.destroy_config)(self.display, config) };
        Some(limits)
    }

    fn surface_attributes(&self, config: VaConfigId) -> Vec<SurfaceAttrib> {
        let mut count: u32 = 0;
        let first = unsafe {
            (self.va.query_surface_attribs)(self.display, config, std::ptr::null_mut(), &mut count)
        };
        if first != VA_STATUS_SUCCESS || count == 0 {
            return Vec::new();
        }
        let blank = SurfaceAttrib {
            kind: 0,
            flags: 0,
            value: super::ffi::GenericValue { kind: 0, value: 0 },
        };
        let mut list = vec![blank; count as usize];
        let second = unsafe {
            (self.va.query_surface_attribs)(self.display, config, list.as_mut_ptr(), &mut count)
        };
        if second != VA_STATUS_SUCCESS {
            return Vec::new();
        }
        list.truncate(count as usize);
        list
    }

    pub fn pixel_formats(&self, config: &Config) -> Vec<u32> {
        self.surface_attributes(config.id)
            .into_iter()
            .filter(|item| item.kind == SURFACE_ATTRIB_PIXEL_FORMAT)
            .map(|item| item.value.value as u32)
            .collect()
    }

    fn exports(self: &Arc<Self>, format: SurfaceFormat) -> bool {
        let side = LARGEST_CODING_BLOCK;
        SurfacePool::new(self, format, side, side, 1)
            .ok()
            .and_then(|pool| pool.take())
            .is_some_and(|surface| export_dma(self, &surface).is_ok())
    }

    pub fn probe(self: &Arc<Self>) -> Vec<ProbedConfig> {
        let exported = [NV12, P010, P012, YUY2, Y210, Y212, XYUV, Y410, Y412]
            .into_iter()
            .filter(|format| self.exports(*format))
            .fold(0, |bits, format| bits | format.rt);
        let mut out = Vec::new();
        for profile in self.profiles() {
            if codec_of(profile).is_none() {
                continue;
            }
            for entrypoint in self.entrypoints(profile) {
                if direction_of(entrypoint).is_none() {
                    continue;
                }
                let Some(attribs) = self.attributes(profile, entrypoint) else {
                    continue;
                };
                let rt = attribs[0].value;
                if attribs[0].value == VA_ATTRIB_NOT_SUPPORTED || rt == 0 {
                    continue;
                }
                let rate = if attribs[1].value == VA_ATTRIB_NOT_SUPPORTED {
                    0
                } else {
                    attribs[1].value
                };
                let mut width = if attribs[2].value == VA_ATTRIB_NOT_SUPPORTED {
                    0
                } else {
                    attribs[2].value
                };
                let mut height = if attribs[3].value == VA_ATTRIB_NOT_SUPPORTED {
                    0
                } else {
                    attribs[3].value
                };
                let surface = self
                    .surface_limits(profile, entrypoint, rt & rt.wrapping_neg())
                    .unwrap_or_default();
                let (w, h) = surface.max;
                if w != 0 && h != 0 {
                    width = if width == 0 { w } else { width.min(w) };
                    height = if height == 0 { h } else { height.min(h) };
                }
                out.push(ProbedConfig {
                    va_profile: profile,
                    entrypoint,
                    rt_formats: rt,
                    rate_control: rate,
                    min_width: surface.min.0,
                    min_height: surface.min.1,
                    max_width: width,
                    max_height: height,
                    dmabuf_formats: exported,
                });
            }
        }
        out
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct SurfaceLimits {
    min: (u32, u32),
    max: (u32, u32),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_key_keeps_missing_nodes_verbatim() {
        assert_eq!(cache_key("/no/such/node"), "/no/such/node");
    }

    #[test]
    fn aliases_of_one_node_share_one_cache_key() {
        let Some(direct) = fs::canonicalize("/dev/dri/renderD128").ok() else {
            return;
        };
        let Ok(entries) = fs::read_dir("/dev/dri/by-path") else {
            return;
        };
        let mut checked = 0;
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(bus) = name.strip_suffix("-render") else {
                continue;
            };
            let alias = format!("/dev/dri/by-path/{bus}-render");
            if fs::canonicalize(&alias).ok().as_deref() != Some(direct.as_path()) {
                continue;
            }
            checked += 1;
            assert_eq!(
                cache_key(&alias),
                cache_key("/dev/dri/renderD128"),
                "{alias}"
            );
        }
        assert!(checked > 0);
    }
}
