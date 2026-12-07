use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr::{self, NonNull};
use std::sync::OnceLock;

use hwmedia_core::{Error, Result};
use ndk_sys::{
    AMediaCodec, AMediaCodecBufferInfo, AMediaCodec_configure, AMediaCodec_createCodecByName,
    AMediaCodec_createDecoderByType, AMediaCodec_createEncoderByType, AMediaCodec_delete,
    AMediaCodec_dequeueInputBuffer, AMediaCodec_dequeueOutputBuffer, AMediaCodec_getInputBuffer,
    AMediaCodec_getInputFormat, AMediaCodec_getOutputBuffer, AMediaCodec_getOutputFormat,
    AMediaCodec_queueInputBuffer, AMediaCodec_releaseOutputBuffer, AMediaCodec_setParameters,
    AMediaCodec_start, AMediaCodec_stop, AMediaFormat, AMediaFormat_copy, AMediaFormat_delete,
    AMediaFormat_getInt32, AMediaFormat_new, AMediaFormat_setBuffer, AMediaFormat_setInt32,
    AMediaFormat_setString, ANativeWindow,
};

pub const FLAG_KEY: u32 = 1;
pub const FLAG_CONFIG: u32 = 2;
pub const FLAG_EOS: u32 = 4;
pub const INFO_TRY_AGAIN: isize = -1;
pub const INFO_FORMAT_CHANGED: isize = -2;
pub const INFO_BUFFERS_CHANGED: isize = -3;

pub fn status(what: &str, code: i32) -> Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(Error::platform(
            i64::from(code),
            format!("{what} failed with media status {code}"),
        ))
    }
}

fn key(name: &str) -> CString {
    CString::new(name).expect("format keys have no nul byte")
}

pub struct Format(NonNull<AMediaFormat>);

unsafe impl Send for Format {}

impl Format {
    pub fn new() -> Result<Self> {
        NonNull::new(unsafe { AMediaFormat_new() })
            .map(Self)
            .ok_or_else(|| Error::platform(0, "AMediaFormat_new returned null"))
    }

    pub fn from_raw(ptr: *mut AMediaFormat) -> Option<Self> {
        NonNull::new(ptr).map(Self)
    }

    pub fn as_ptr(&self) -> *mut AMediaFormat {
        self.0.as_ptr()
    }

    pub fn duplicate(&self) -> Result<Self> {
        let copy = Self::new()?;
        status("AMediaFormat_copy", unsafe {
            AMediaFormat_copy(copy.as_ptr(), self.as_ptr()).0
        })?;
        Ok(copy)
    }

    pub fn set_i32(&mut self, name: &str, value: i32) {
        unsafe { AMediaFormat_setInt32(self.0.as_ptr(), key(name).as_ptr(), value) };
    }

    pub fn set_str(&mut self, name: &str, value: &str) {
        let value = key(value);
        unsafe { AMediaFormat_setString(self.0.as_ptr(), key(name).as_ptr(), value.as_ptr()) };
    }

    pub fn set_buffer(&mut self, name: &str, value: &[u8]) {
        unsafe {
            AMediaFormat_setBuffer(
                self.0.as_ptr(),
                key(name).as_ptr(),
                value.as_ptr().cast(),
                value.len(),
            )
        };
    }

    pub fn i32(&self, name: &str) -> Option<i32> {
        let mut out = 0;
        let found = unsafe { AMediaFormat_getInt32(self.0.as_ptr(), key(name).as_ptr(), &mut out) };
        found.then_some(out)
    }
}

impl Drop for Format {
    fn drop(&mut self) {
        unsafe { AMediaFormat_delete(self.0.as_ptr()) };
    }
}

pub struct OutputInfo {
    pub offset: usize,
    pub size: usize,
    pub pts_us: i64,
    pub flags: u32,
}

pub enum Dequeued {
    Nothing,
    FormatChanged,
    Buffer { index: usize, info: OutputInfo },
}

pub struct Codec {
    ptr: NonNull<AMediaCodec>,
    started: bool,
}

unsafe impl Send for Codec {}

impl Codec {
    fn wrap(ptr: *mut AMediaCodec, what: &str) -> Result<Self> {
        NonNull::new(ptr)
            .map(|ptr| Self {
                ptr,
                started: false,
            })
            .ok_or_else(|| Error::platform(0, format!("{what} returned no codec")))
    }

    pub fn decoder(mime: &str) -> Result<Self> {
        Self::wrap(
            unsafe { AMediaCodec_createDecoderByType(key(mime).as_ptr()) },
            "AMediaCodec_createDecoderByType",
        )
    }

    pub fn encoder(mime: &str) -> Result<Self> {
        Self::wrap(
            unsafe { AMediaCodec_createEncoderByType(key(mime).as_ptr()) },
            "AMediaCodec_createEncoderByType",
        )
    }

    pub fn named(name: &str) -> Result<Self> {
        Self::wrap(
            unsafe { AMediaCodec_createCodecByName(key(name).as_ptr()) },
            "AMediaCodec_createCodecByName",
        )
    }

    pub fn name(&self) -> Option<String> {
        let get = api().codec_get_name?;
        let mut raw: *mut c_char = ptr::null_mut();
        let code = unsafe { get(self.ptr.as_ptr(), &mut raw) };
        if code != 0 || raw.is_null() {
            return None;
        }
        let name = unsafe { CStr::from_ptr(raw) }
            .to_string_lossy()
            .into_owned();
        if let Some(release) = api().codec_release_name {
            unsafe { release(self.ptr.as_ptr(), raw) };
        }
        Some(name)
    }

    pub fn configure(
        &mut self,
        format: &Format,
        window: *mut ANativeWindow,
        encode: bool,
    ) -> Result<()> {
        let code = unsafe {
            AMediaCodec_configure(
                self.ptr.as_ptr(),
                format.as_ptr(),
                window,
                ptr::null_mut(),
                u32::from(encode),
            )
        };
        status("AMediaCodec_configure", code.0)
    }

    pub fn start(&mut self) -> Result<()> {
        status("AMediaCodec_start", unsafe {
            AMediaCodec_start(self.ptr.as_ptr()).0
        })?;
        self.started = true;
        Ok(())
    }

    pub fn restart_with(
        &mut self,
        format: &Format,
        window: *mut ANativeWindow,
        encode: bool,
    ) -> Result<()> {
        let name = self
            .name()
            .ok_or_else(|| Error::platform(0, "codec has no name"))?;
        let fresh = Self::named(&name)?;
        *self = fresh;
        self.configure(format, window, encode)?;
        self.start()
    }

    pub fn dequeue_input(&mut self, timeout_us: i64) -> Result<Option<usize>> {
        let index = unsafe { AMediaCodec_dequeueInputBuffer(self.ptr.as_ptr(), timeout_us) };
        match index {
            INFO_TRY_AGAIN => Ok(None),
            i if i < 0 => status("AMediaCodec_dequeueInputBuffer", i as i32).map(|_| None),
            i => Ok(Some(i as usize)),
        }
    }

    pub fn input_buffer(&mut self, index: usize) -> Result<&mut [u8]> {
        let mut size = 0usize;
        let data = unsafe { AMediaCodec_getInputBuffer(self.ptr.as_ptr(), index, &mut size) };
        if data.is_null() {
            return Err(Error::platform(0, "input buffer is not available"));
        }
        Ok(unsafe { std::slice::from_raw_parts_mut(data, size) })
    }

    pub fn queue_input(&mut self, index: usize, len: usize, pts_us: i64, flags: u32) -> Result<()> {
        status("AMediaCodec_queueInputBuffer", unsafe {
            AMediaCodec_queueInputBuffer(self.ptr.as_ptr(), index, 0, len, pts_us as u64, flags).0
        })
    }

    pub fn dequeue_output(&mut self, timeout_us: i64) -> Result<Dequeued> {
        let mut info = AMediaCodecBufferInfo {
            offset: 0,
            size: 0,
            presentationTimeUs: 0,
            flags: 0,
        };
        let index =
            unsafe { AMediaCodec_dequeueOutputBuffer(self.ptr.as_ptr(), &mut info, timeout_us) };
        match index {
            INFO_TRY_AGAIN | INFO_BUFFERS_CHANGED => Ok(Dequeued::Nothing),
            INFO_FORMAT_CHANGED => Ok(Dequeued::FormatChanged),
            i if i < 0 => {
                status("AMediaCodec_dequeueOutputBuffer", i as i32).map(|_| Dequeued::Nothing)
            }
            i => Ok(Dequeued::Buffer {
                index: i as usize,
                info: OutputInfo {
                    offset: info.offset.max(0) as usize,
                    size: info.size.max(0) as usize,
                    pts_us: info.presentationTimeUs,
                    flags: info.flags,
                },
            }),
        }
    }

    pub fn output_buffer(&mut self, index: usize) -> Result<&[u8]> {
        let mut size = 0usize;
        let data = unsafe { AMediaCodec_getOutputBuffer(self.ptr.as_ptr(), index, &mut size) };
        if data.is_null() {
            return Err(Error::platform(0, "output buffer is not available"));
        }
        Ok(unsafe { std::slice::from_raw_parts(data, size) })
    }

    pub fn release_output(&mut self, index: usize, render: bool) -> Result<()> {
        status("AMediaCodec_releaseOutputBuffer", unsafe {
            AMediaCodec_releaseOutputBuffer(self.ptr.as_ptr(), index, render).0
        })
    }

    pub fn output_format(&mut self) -> Option<Format> {
        Format::from_raw(unsafe { AMediaCodec_getOutputFormat(self.ptr.as_ptr()) })
    }

    pub fn input_format(&mut self) -> Option<Format> {
        Format::from_raw(unsafe { AMediaCodec_getInputFormat(self.ptr.as_ptr()) })
    }

    pub fn set_parameters(&mut self, params: &Format) -> Result<()> {
        status("AMediaCodec_setParameters", unsafe {
            AMediaCodec_setParameters(self.ptr.as_ptr(), params.as_ptr()).0
        })
    }
}

impl Drop for Codec {
    fn drop(&mut self) {
        unsafe {
            if self.started {
                AMediaCodec_stop(self.ptr.as_ptr());
            }
            AMediaCodec_delete(self.ptr.as_ptr());
        }
    }
}

type GetName = unsafe extern "C" fn(*mut AMediaCodec, *mut *mut c_char) -> i32;
type ReleaseName = unsafe extern "C" fn(*mut AMediaCodec, *mut c_char);
type StoreNext = unsafe extern "C" fn(*const AMediaFormat, *mut *const c_void) -> i32;
type InfoName = unsafe extern "C" fn(*const c_void) -> *const c_char;
type InfoInt = unsafe extern "C" fn(*const c_void) -> i32;
type InfoFeature = unsafe extern "C" fn(*const c_void, *const c_char) -> i32;
type InfoFormat = unsafe extern "C" fn(*const c_void, *const AMediaFormat) -> i32;
type InfoWidths = unsafe extern "C" fn(*const c_void, *mut *const c_void) -> i32;
type VideoRange = unsafe extern "C" fn(*const c_void, *mut [i32; 2]) -> i32;
type DecoderCreate = unsafe extern "C" fn(*const c_void, usize, *mut *mut c_void) -> c_int;
type DecoderHeader = unsafe extern "C" fn(*const c_void) -> *const c_void;
type HeaderInt = unsafe extern "C" fn(*const c_void) -> i32;
type DecoderSetInt = unsafe extern "C" fn(*mut c_void, i32) -> c_int;
type DecoderSetBool = unsafe extern "C" fn(*mut c_void, bool) -> c_int;
type DecoderStride = unsafe extern "C" fn(*mut c_void) -> usize;
type DecoderDecode = unsafe extern "C" fn(*mut c_void, *mut c_void, usize, usize) -> c_int;
type DecoderDelete = unsafe extern "C" fn(*mut c_void);
type Compress = unsafe extern "C" fn(
    *const BitmapInfo,
    i32,
    *const c_void,
    i32,
    i32,
    *mut c_void,
    unsafe extern "C" fn(*mut c_void, *const c_void, usize) -> bool,
) -> c_int;

#[repr(C)]
pub struct BitmapInfo {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: i32,
    pub flags: u32,
}

pub struct Api {
    pub codec_get_name: Option<GetName>,
    pub codec_release_name: Option<ReleaseName>,
    pub store_next_decoder: Option<StoreNext>,
    pub store_next_encoder: Option<StoreNext>,
    pub info_name: Option<InfoName>,
    pub info_type: Option<InfoInt>,
    pub info_max_instances: Option<InfoInt>,
    pub info_feature: Option<InfoFeature>,
    pub info_format: Option<InfoFormat>,
    pub info_video_caps: Option<InfoWidths>,
    pub caps_widths: Option<VideoRange>,
    pub caps_heights: Option<VideoRange>,
    pub caps_rates: Option<VideoRange>,
    pub image_create: Option<DecoderCreate>,
    pub image_header: Option<DecoderHeader>,
    pub image_width: Option<HeaderInt>,
    pub image_height: Option<HeaderInt>,
    pub image_set_format: Option<DecoderSetInt>,
    pub image_set_unpremul: Option<DecoderSetBool>,
    pub image_min_stride: Option<DecoderStride>,
    pub image_decode: Option<DecoderDecode>,
    pub image_delete: Option<DecoderDelete>,
    pub bitmap_compress: Option<Compress>,
}

fn load<T: Copy>(lib: &Option<libloading::Library>, name: &str) -> Option<T> {
    let lib = lib.as_ref()?;
    let name = format!("{name}\0");
    unsafe { lib.get::<T>(name.as_bytes()).ok().map(|s| *s) }
}

pub fn api() -> &'static Api {
    static API: OnceLock<Api> = OnceLock::new();
    API.get_or_init(|| {
        let media = unsafe { libloading::Library::new("libmediandk.so") }.ok();
        let bitmap = unsafe { libloading::Library::new("libjnigraphics.so") }.ok();
        let api = Api {
            codec_get_name: load(&media, "AMediaCodec_getName"),
            codec_release_name: load(&media, "AMediaCodec_releaseName"),
            store_next_decoder: load(&media, "AMediaCodecStore_findNextDecoderForFormat"),
            store_next_encoder: load(&media, "AMediaCodecStore_findNextEncoderForFormat"),
            info_name: load(&media, "AMediaCodecInfo_getCanonicalName"),
            info_type: load(&media, "AMediaCodecInfo_getMediaCodecInfoType"),
            info_max_instances: load(&media, "AMediaCodecInfo_getMaxSupportedInstances"),
            info_feature: load(&media, "AMediaCodecInfo_isFeatureSupported"),
            info_format: load(&media, "AMediaCodecInfo_isFormatSupported"),
            info_video_caps: load(&media, "AMediaCodecInfo_getVideoCapabilities"),
            caps_widths: load(&media, "ACodecVideoCapabilities_getSupportedWidths"),
            caps_heights: load(&media, "ACodecVideoCapabilities_getSupportedHeights"),
            caps_rates: load(&media, "ACodecVideoCapabilities_getSupportedFrameRates"),
            image_create: load(&bitmap, "AImageDecoder_createFromBuffer"),
            image_header: load(&bitmap, "AImageDecoder_getHeaderInfo"),
            image_width: load(&bitmap, "AImageDecoderHeaderInfo_getWidth"),
            image_height: load(&bitmap, "AImageDecoderHeaderInfo_getHeight"),
            image_set_format: load(&bitmap, "AImageDecoder_setAndroidBitmapFormat"),
            image_set_unpremul: load(&bitmap, "AImageDecoder_setUnpremultipliedRequired"),
            image_min_stride: load(&bitmap, "AImageDecoder_getMinimumStride"),
            image_decode: load(&bitmap, "AImageDecoder_decodeImage"),
            image_delete: load(&bitmap, "AImageDecoder_delete"),
            bitmap_compress: load(&bitmap, "AndroidBitmap_compress"),
        };
        std::mem::forget((media, bitmap));
        api
    })
}
