#![cfg(any(target_os = "macos", target_os = "ios"))]

use std::ffi::c_void;
use std::os::raw::{c_char, c_double, c_int, c_long};

pub type CFTypeRef = *const c_void;
pub type CFIndex = c_long;

pub const UTF8: u32 = 0x0800_0100;
pub const NUMBER_DOUBLE: c_int = 13;
pub const NUMBER_SINT32: c_int = 3;
pub const ALPHA_PREMULTIPLIED_LAST: u32 = 1;
pub const HEVC: u32 = 0x6876_6331;
pub const JPEG: u32 = 0x6a70_6567;

#[repr(C)]
pub struct DictionaryKeyCallBacks {
    _private: [u8; 0],
}

#[repr(C)]
pub struct DictionaryValueCallBacks {
    _private: [u8; 0],
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    pub static kCFTypeDictionaryKeyCallBacks: DictionaryKeyCallBacks;
    pub static kCFTypeDictionaryValueCallBacks: DictionaryValueCallBacks;

    pub fn CFRelease(cf: CFTypeRef);
    pub fn CFArrayGetCount(array: CFTypeRef) -> CFIndex;
    pub fn CFArrayGetValueAtIndex(array: CFTypeRef, index: CFIndex) -> CFTypeRef;
    pub fn CFStringGetLength(s: CFTypeRef) -> CFIndex;
    pub fn CFStringGetMaximumSizeForEncoding(length: CFIndex, encoding: u32) -> CFIndex;
    pub fn CFStringGetCString(
        s: CFTypeRef,
        buffer: *mut c_char,
        size: CFIndex,
        encoding: u32,
    ) -> u8;
    pub fn CFStringCreateWithBytes(
        alloc: CFTypeRef,
        bytes: *const u8,
        len: CFIndex,
        encoding: u32,
        is_external: u8,
    ) -> CFTypeRef;
    pub fn CFDataCreate(alloc: CFTypeRef, bytes: *const u8, len: CFIndex) -> CFTypeRef;
    pub fn CFDataCreateMutable(alloc: CFTypeRef, capacity: CFIndex) -> CFTypeRef;
    pub fn CFDataGetLength(data: CFTypeRef) -> CFIndex;
    pub fn CFDataGetBytePtr(data: CFTypeRef) -> *const u8;
    pub fn CFNumberCreate(alloc: CFTypeRef, kind: c_int, value: *const c_void) -> CFTypeRef;
    pub fn CFNumberGetValue(number: CFTypeRef, kind: c_int, out: *mut c_void) -> u8;
    pub fn CFBooleanGetValue(b: CFTypeRef) -> u8;
    pub fn CFDictionaryGetValue(dict: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    pub fn CFDictionaryCreate(
        alloc: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: CFIndex,
        key_callbacks: *const DictionaryKeyCallBacks,
        value_callbacks: *const DictionaryValueCallBacks,
    ) -> CFTypeRef;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    pub static kCGColorSpaceSRGB: CFTypeRef;
    pub static kCGColorSpaceDisplayP3: CFTypeRef;

    pub fn CGColorSpaceCreateWithName(name: CFTypeRef) -> CFTypeRef;
    pub fn CGColorSpaceCopyName(space: CFTypeRef) -> CFTypeRef;
    pub fn CGColorSpaceCopyICCData(space: CFTypeRef) -> CFTypeRef;
    pub fn CGImageGetWidth(image: CFTypeRef) -> usize;
    pub fn CGImageGetHeight(image: CFTypeRef) -> usize;
    pub fn CGImageGetColorSpace(image: CFTypeRef) -> CFTypeRef;
    pub fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: CFTypeRef,
        bitmap_info: u32,
    ) -> CFTypeRef;
    pub fn CGBitmapContextCreateImage(context: CFTypeRef) -> CFTypeRef;
    pub fn CGContextDrawImage(context: CFTypeRef, rect: CGRect, image: CFTypeRef);
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CGRect {
    pub x: c_double,
    pub y: c_double,
    pub width: c_double,
    pub height: c_double,
}

#[link(name = "ImageIO", kind = "framework")]
extern "C" {
    pub static kCGImageDestinationLossyCompressionQuality: CFTypeRef;

    pub fn CGImageSourceCopyTypeIdentifiers() -> CFTypeRef;
    pub fn CGImageDestinationCopyTypeIdentifiers() -> CFTypeRef;
    pub fn CGImageSourceCreateWithData(data: CFTypeRef, options: CFTypeRef) -> CFTypeRef;
    pub fn CGImageSourceGetCount(source: CFTypeRef) -> usize;
    pub fn CGImageSourceCreateImageAtIndex(
        source: CFTypeRef,
        index: usize,
        options: CFTypeRef,
    ) -> CFTypeRef;
    pub fn CGImageDestinationCreateWithData(
        data: CFTypeRef,
        uti: CFTypeRef,
        count: usize,
        options: CFTypeRef,
    ) -> CFTypeRef;
    pub fn CGImageDestinationAddImage(dest: CFTypeRef, image: CFTypeRef, properties: CFTypeRef);
    pub fn CGImageDestinationFinalize(dest: CFTypeRef) -> u8;
}

#[link(name = "VideoToolbox", kind = "framework")]
extern "C" {
    pub fn VTIsHardwareDecodeSupported(codec_type: u32) -> u8;
}

#[cfg(target_os = "macos")]
#[link(name = "VideoToolbox", kind = "framework")]
extern "C" {
    pub static kVTVideoEncoderList_CodecType: CFTypeRef;
    pub static kVTVideoEncoderList_IsHardwareAccelerated: CFTypeRef;

    pub fn VTCopyVideoEncoderList(options: CFTypeRef, list_out: *mut CFTypeRef) -> i32;
}

pub struct Cf(CFTypeRef);

unsafe impl Send for Cf {}

impl Cf {
    pub fn new(raw: CFTypeRef) -> Option<Cf> {
        (!raw.is_null()).then(|| Cf(raw))
    }

    pub fn raw(&self) -> CFTypeRef {
        self.0
    }
}

impl Drop for Cf {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

pub fn string_from(s: CFTypeRef) -> String {
    unsafe {
        let max = CFStringGetMaximumSizeForEncoding(CFStringGetLength(s), UTF8) + 1;
        let mut buf = vec![0u8; max as usize];
        if CFStringGetCString(s, buf.as_mut_ptr() as *mut c_char, max, UTF8) == 0 {
            return String::new();
        }
        let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
        String::from_utf8_lossy(&buf[..end]).into_owned()
    }
}

pub fn strings_from(array: CFTypeRef) -> Vec<String> {
    unsafe {
        (0..CFArrayGetCount(array))
            .map(|i| string_from(CFArrayGetValueAtIndex(array, i)))
            .collect()
    }
}

pub fn cf_string(s: &str) -> Option<Cf> {
    unsafe {
        Cf::new(CFStringCreateWithBytes(
            std::ptr::null(),
            s.as_ptr(),
            s.len() as CFIndex,
            UTF8,
            0,
        ))
    }
}

pub fn cf_data(bytes: &[u8]) -> Option<Cf> {
    unsafe {
        Cf::new(CFDataCreate(
            std::ptr::null(),
            bytes.as_ptr(),
            bytes.len() as CFIndex,
        ))
    }
}

pub fn data_bytes(data: &Cf) -> Vec<u8> {
    unsafe {
        let len = CFDataGetLength(data.raw()) as usize;
        std::slice::from_raw_parts(CFDataGetBytePtr(data.raw()), len).to_vec()
    }
}
