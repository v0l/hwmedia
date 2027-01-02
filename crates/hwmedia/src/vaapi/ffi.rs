use std::ffi::{c_char, c_int, c_uint, c_void, CStr};
use std::sync::Arc;

use libloading::Library;

pub type VaDisplay = *mut c_void;
pub type VaStatus = c_int;
pub type VaConfigId = c_uint;
pub type VaContextId = c_uint;
pub type VaSurfaceId = c_uint;
pub type VaBufferId = c_uint;
pub type VaImageId = c_uint;

pub const VA_STATUS_SUCCESS: VaStatus = 0;
pub const VA_STATUS_ERROR_UNSUPPORTED_PROFILE: VaStatus = 0x0c;
pub const VA_STATUS_ERROR_UNSUPPORTED_ENTRYPOINT: VaStatus = 0x0d;
pub const VA_STATUS_ERROR_UNSUPPORTED_RT_FORMAT: VaStatus = 0x0e;
pub const VA_STATUS_ERROR_RESOLUTION_NOT_SUPPORTED: VaStatus = 0x13;
pub const VA_ATTRIB_NOT_SUPPORTED: u32 = 0x8000_0000;
pub const VA_INVALID_ID: c_uint = 0xffff_ffff;

pub const ATTRIB_RT_FORMAT: u32 = 0;
pub const ATTRIB_RATE_CONTROL: u32 = 5;
pub const ATTRIB_ENC_PACKED_HEADERS: u32 = 10;
pub const ATTRIB_MAX_PICTURE_WIDTH: u32 = 18;
pub const ATTRIB_MAX_PICTURE_HEIGHT: u32 = 19;

pub const SURFACE_ATTRIB_PIXEL_FORMAT: i32 = 1;
pub const SURFACE_ATTRIB_MIN_WIDTH: i32 = 2;
pub const SURFACE_ATTRIB_MAX_WIDTH: i32 = 3;
pub const SURFACE_ATTRIB_MIN_HEIGHT: i32 = 4;
pub const SURFACE_ATTRIB_MAX_HEIGHT: i32 = 5;
pub const GENERIC_INTEGER: i32 = 1;

pub const BUFFER_PICTURE_PARAMETER: u32 = 0;
pub const BUFFER_IQ_MATRIX: u32 = 1;
pub const BUFFER_SLICE_PARAMETER: u32 = 4;
pub const BUFFER_SLICE_DATA: u32 = 5;
pub const BUFFER_ENC_CODED: u32 = 21;
pub const BUFFER_ENC_SEQUENCE: u32 = 22;
pub const BUFFER_ENC_PICTURE: u32 = 23;
pub const BUFFER_ENC_SLICE: u32 = 24;
pub const BUFFER_ENC_MISC: u32 = 27;
pub const BUFFER_ENC_PACKED_HEADER_PARAMETER: u32 = 25;
pub const BUFFER_ENC_PACKED_HEADER_DATA: u32 = 26;

pub const MISC_FRAME_RATE: u32 = 0;
pub const MISC_RATE_CONTROL: u32 = 1;
pub const MISC_HRD: u32 = 5;

pub const FOURCC_NV12: u32 = 0x3231_564E;
pub const FOURCC_P010: u32 = 0x3031_3050;
pub const FOURCC_I420: u32 = 0x3032_3449;
pub const FOURCC_IMC3: u32 = 0x3343_4D49;
pub const FOURCC_Y800: u32 = 0x3030_3859;
pub const FOURCC_400P: u32 = 0x5030_3034;
pub const FOURCC_YUY2: u32 = 0x3259_5559;
pub const FOURCC_422H: u32 = 0x4832_3234;
pub const FOURCC_422V: u32 = 0x5632_3234;
pub const FOURCC_444P: u32 = 0x5034_3434;
pub const FOURCC_411P: u32 = 0x5031_3134;
pub const FOURCC_P210: u32 = 0x3031_3250;
pub const FOURCC_P012: u32 = 0x3231_3050;
pub const FOURCC_P216: u32 = 0x3631_3250;
pub const FOURCC_NV16: u32 = 0x3631_564E;
pub const FOURCC_P410: u32 = 0x3031_3450;
pub const FOURCC_P412: u32 = 0x3231_3450;
pub const FOURCC_Y210: u32 = 0x3031_3259;
pub const FOURCC_Y212: u32 = 0x3231_3259;
pub const FOURCC_XYUV: u32 = 0x5655_5958;
pub const FOURCC_Y410: u32 = 0x3031_3459;
pub const FOURCC_Y412: u32 = 0x3231_3459;
pub const BUFFER_Q_MATRIX: u32 = 11;
pub const BUFFER_HUFFMAN_TABLE: u32 = 12;
pub const PACKED_RAW_DATA: u32 = 4;
pub const PACKED_RAW_DATA_ATTRIB: u32 = 0x10;
pub const EXPORT_MEM_TYPE_DRM_PRIME_2: u32 = 0x4000_0000;
pub const EXPORT_READ_ONLY: u32 = 0x0001;
pub const EXPORT_COMPOSED_LAYERS: u32 = 0x0008;
pub const EXPORT_SEPARATE_LAYERS: u32 = 0x0004;

pub const PICTURE_H264_INVALID: u32 = 0x01;
pub const PICTURE_H264_SHORT_TERM: u32 = 0x08;
pub const PICTURE_H264_LONG_TERM: u32 = 0x10;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ConfigAttrib {
    pub kind: u32,
    pub value: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GenericValue {
    pub kind: i32,
    pub value: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SurfaceAttrib {
    pub kind: i32,
    pub flags: u32,
    pub value: GenericValue,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ImageFormat {
    pub fourcc: u32,
    pub byte_order: u32,
    pub bits_per_pixel: u32,
    pub depth: u32,
    pub red_mask: u32,
    pub green_mask: u32,
    pub blue_mask: u32,
    pub alpha_mask: u32,
    pub reserved: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Image {
    pub image_id: VaImageId,
    pub format: ImageFormat,
    pub buf: VaBufferId,
    pub width: u16,
    pub height: u16,
    pub data_size: u32,
    pub num_planes: u32,
    pub pitches: [u32; 3],
    pub offsets: [u32; 3],
    pub num_palette_entries: i32,
    pub entry_bytes: i32,
    pub component_order: [i8; 4],
    pub reserved: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CodedSegment {
    pub size: u32,
    pub bit_offset: u32,
    pub status: u32,
    pub reserved: u32,
    pub buf: *mut c_void,
    pub next: *mut c_void,
    pub va_reserved: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmObject {
    pub fd: c_int,
    pub size: u32,
    pub modifier: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmLayer {
    pub drm_format: u32,
    pub num_planes: u32,
    pub object_index: [u32; 4],
    pub offset: [u32; 4],
    pub pitch: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DrmPrimeDescriptor {
    pub fourcc: u32,
    pub width: u32,
    pub height: u32,
    pub num_objects: u32,
    pub objects: [DrmObject; 4],
    pub num_layers: u32,
    pub layers: [DrmLayer; 4],
}

type GetDisplayDrm = unsafe extern "C" fn(c_int) -> VaDisplay;
type Initialize = unsafe extern "C" fn(VaDisplay, *mut c_int, *mut c_int) -> VaStatus;
type Terminate = unsafe extern "C" fn(VaDisplay) -> VaStatus;
type MaxNum = unsafe extern "C" fn(VaDisplay) -> c_int;
type QueryProfiles = unsafe extern "C" fn(VaDisplay, *mut c_int, *mut c_int) -> VaStatus;
type QueryEntrypoints = unsafe extern "C" fn(VaDisplay, c_int, *mut c_int, *mut c_int) -> VaStatus;
type GetAttribs =
    unsafe extern "C" fn(VaDisplay, c_int, c_int, *mut ConfigAttrib, c_int) -> VaStatus;
type CreateConfig = unsafe extern "C" fn(
    VaDisplay,
    c_int,
    c_int,
    *mut ConfigAttrib,
    c_int,
    *mut VaConfigId,
) -> VaStatus;
type DestroyConfig = unsafe extern "C" fn(VaDisplay, VaConfigId) -> VaStatus;
type QuerySurfaceAttribs =
    unsafe extern "C" fn(VaDisplay, VaConfigId, *mut SurfaceAttrib, *mut c_uint) -> VaStatus;
type ErrorStr = unsafe extern "C" fn(VaStatus) -> *const c_char;
type VendorString = unsafe extern "C" fn(VaDisplay) -> *const c_char;
type CreateSurfaces = unsafe extern "C" fn(
    VaDisplay,
    c_uint,
    c_uint,
    c_uint,
    *mut VaSurfaceId,
    c_uint,
    *mut SurfaceAttrib,
    c_uint,
) -> VaStatus;
type DestroySurfaces = unsafe extern "C" fn(VaDisplay, *mut VaSurfaceId, c_int) -> VaStatus;
type CreateContext = unsafe extern "C" fn(
    VaDisplay,
    VaConfigId,
    c_int,
    c_int,
    c_int,
    *mut VaSurfaceId,
    c_int,
    *mut VaContextId,
) -> VaStatus;
type DestroyContext = unsafe extern "C" fn(VaDisplay, VaContextId) -> VaStatus;
type CreateBuffer = unsafe extern "C" fn(
    VaDisplay,
    VaContextId,
    c_uint,
    c_uint,
    c_uint,
    *mut c_void,
    *mut VaBufferId,
) -> VaStatus;
type DestroyBuffer = unsafe extern "C" fn(VaDisplay, VaBufferId) -> VaStatus;
type MapBuffer = unsafe extern "C" fn(VaDisplay, VaBufferId, *mut *mut c_void) -> VaStatus;
type UnmapBuffer = unsafe extern "C" fn(VaDisplay, VaBufferId) -> VaStatus;
type BeginPicture = unsafe extern "C" fn(VaDisplay, VaContextId, VaSurfaceId) -> VaStatus;
type RenderPicture =
    unsafe extern "C" fn(VaDisplay, VaContextId, *mut VaBufferId, c_int) -> VaStatus;
type EndPicture = unsafe extern "C" fn(VaDisplay, VaContextId) -> VaStatus;
type SyncSurface = unsafe extern "C" fn(VaDisplay, VaSurfaceId) -> VaStatus;
type DeriveImage = unsafe extern "C" fn(VaDisplay, VaSurfaceId, *mut Image) -> VaStatus;
type CreateImage =
    unsafe extern "C" fn(VaDisplay, *mut ImageFormat, c_int, c_int, *mut Image) -> VaStatus;
type DestroyImage = unsafe extern "C" fn(VaDisplay, VaImageId) -> VaStatus;
type GetImage = unsafe extern "C" fn(
    VaDisplay,
    VaSurfaceId,
    c_int,
    c_int,
    c_uint,
    c_uint,
    VaImageId,
) -> VaStatus;
type PutImage = unsafe extern "C" fn(
    VaDisplay,
    VaSurfaceId,
    VaImageId,
    c_int,
    c_int,
    c_uint,
    c_uint,
    c_int,
    c_int,
    c_uint,
    c_uint,
) -> VaStatus;
type ExportSurface =
    unsafe extern "C" fn(VaDisplay, VaSurfaceId, u32, u32, *mut c_void) -> VaStatus;

pub struct Va {
    _va: Library,
    _va_drm: Library,
    pub get_display_drm: GetDisplayDrm,
    pub initialize: Initialize,
    pub terminate: Terminate,
    pub max_num_profiles: MaxNum,
    pub max_num_entrypoints: MaxNum,
    pub query_profiles: QueryProfiles,
    pub query_entrypoints: QueryEntrypoints,
    pub get_attribs: GetAttribs,
    pub create_config: CreateConfig,
    pub destroy_config: DestroyConfig,
    pub query_surface_attribs: QuerySurfaceAttribs,
    pub create_surfaces: CreateSurfaces,
    pub destroy_surfaces: DestroySurfaces,
    pub create_context: CreateContext,
    pub destroy_context: DestroyContext,
    pub create_buffer: CreateBuffer,
    pub destroy_buffer: DestroyBuffer,
    pub map_buffer: MapBuffer,
    pub unmap_buffer: UnmapBuffer,
    pub begin_picture: BeginPicture,
    pub render_picture: RenderPicture,
    pub end_picture: EndPicture,
    pub sync_surface: SyncSurface,
    pub create_image: CreateImage,
    pub derive_image: DeriveImage,
    pub destroy_image: DestroyImage,
    pub get_image: GetImage,
    pub put_image: PutImage,
    pub export_surface: ExportSurface,
    error_str: ErrorStr,
    vendor_string: VendorString,
}

fn open_first(names: &[&str]) -> Result<Library, String> {
    let mut last = String::new();
    for name in names {
        match unsafe { Library::new(*name) } {
            Ok(lib) => return Ok(lib),
            Err(e) => last = e.to_string(),
        }
    }
    Err(last)
}

macro_rules! sym {
    ($lib:expr, $name:literal) => {
        *unsafe { $lib.get($name) }.map_err(|e| e.to_string())?
    };
}

impl Va {
    pub fn load() -> Result<Arc<Va>, String> {
        let va = open_first(&["libva.so.2", "libva.so"])?;
        let va_drm = open_first(&["libva-drm.so.2", "libva-drm.so"])?;
        Ok(Arc::new(Va {
            get_display_drm: sym!(va_drm, b"vaGetDisplayDRM\0"),
            initialize: sym!(va, b"vaInitialize\0"),
            terminate: sym!(va, b"vaTerminate\0"),
            max_num_profiles: sym!(va, b"vaMaxNumProfiles\0"),
            max_num_entrypoints: sym!(va, b"vaMaxNumEntrypoints\0"),
            query_profiles: sym!(va, b"vaQueryConfigProfiles\0"),
            query_entrypoints: sym!(va, b"vaQueryConfigEntrypoints\0"),
            get_attribs: sym!(va, b"vaGetConfigAttributes\0"),
            create_config: sym!(va, b"vaCreateConfig\0"),
            destroy_config: sym!(va, b"vaDestroyConfig\0"),
            query_surface_attribs: sym!(va, b"vaQuerySurfaceAttributes\0"),
            create_surfaces: sym!(va, b"vaCreateSurfaces\0"),
            destroy_surfaces: sym!(va, b"vaDestroySurfaces\0"),
            create_context: sym!(va, b"vaCreateContext\0"),
            destroy_context: sym!(va, b"vaDestroyContext\0"),
            create_buffer: sym!(va, b"vaCreateBuffer\0"),
            destroy_buffer: sym!(va, b"vaDestroyBuffer\0"),
            map_buffer: sym!(va, b"vaMapBuffer\0"),
            unmap_buffer: sym!(va, b"vaUnmapBuffer\0"),
            begin_picture: sym!(va, b"vaBeginPicture\0"),
            render_picture: sym!(va, b"vaRenderPicture\0"),
            end_picture: sym!(va, b"vaEndPicture\0"),
            sync_surface: sym!(va, b"vaSyncSurface\0"),
            create_image: sym!(va, b"vaCreateImage\0"),
            derive_image: sym!(va, b"vaDeriveImage\0"),
            destroy_image: sym!(va, b"vaDestroyImage\0"),
            get_image: sym!(va, b"vaGetImage\0"),
            put_image: sym!(va, b"vaPutImage\0"),
            export_surface: sym!(va, b"vaExportSurfaceHandle\0"),
            error_str: sym!(va, b"vaErrorStr\0"),
            vendor_string: sym!(va, b"vaQueryVendorString\0"),
            _va: va,
            _va_drm: va_drm,
        }))
    }

    pub fn describe(&self, status: VaStatus) -> String {
        let text = unsafe { (self.error_str)(status) };
        if text.is_null() {
            return format!("status {status}");
        }
        unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned()
    }

    pub fn vendor(&self, display: VaDisplay) -> String {
        let text = unsafe { (self.vendor_string)(display) };
        if text.is_null() {
            return String::new();
        }
        unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned()
    }
}
