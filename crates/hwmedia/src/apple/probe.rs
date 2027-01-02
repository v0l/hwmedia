use std::ptr;

use crate::{
    Capabilities, ChromaFormat, Codec, CodecCaps, Direction, Implementation, Media, ProfileCaps,
    RateControl,
};
use objc2_core_foundation::{CFBoolean, CFRetained, CFString, CFType};
use objc2_core_media::{
    kCMVideoCodecType_AV1, kCMVideoCodecType_AppleProRes422, kCMVideoCodecType_AppleProRes422HQ,
    kCMVideoCodecType_AppleProRes422LT, kCMVideoCodecType_AppleProRes422Proxy,
    kCMVideoCodecType_AppleProRes4444, kCMVideoCodecType_AppleProRes4444XQ, kCMVideoCodecType_H264,
    kCMVideoCodecType_HEVC, kCMVideoCodecType_JPEG, kCMVideoCodecType_VP9, CMVideoCodecType,
};
use objc2_video_toolbox::{
    kVTCompressionPropertyKey_AverageBitRate, kVTCompressionPropertyKey_BaseLayerFrameRateFraction,
    kVTCompressionPropertyKey_ConstantBitRate, kVTCompressionPropertyKey_ProfileLevel,
    kVTCompressionPropertyKey_Quality,
    kVTCompressionPropertyKey_UsingHardwareAcceleratedVideoEncoder,
    kVTVideoEncoderSpecification_EnableLowLatencyRateControl,
    kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder, VTCompressionSession,
    VTIsHardwareDecodeSupported, VTSessionCopyProperty, VTSessionSetProperty,
};

use crate::apple::cf::{dict, out_ptr};
use crate::apple::formats;
use crate::Instance;

pub const SIZE_LADDER: [(u32, u32); 16] = [
    (16384, 16384),
    (16384, 8640),
    (16384, 8192),
    (8192, 8192),
    (8192, 4320),
    (7680, 4320),
    (6144, 3456),
    (5120, 2880),
    (4096, 4096),
    (4096, 2304),
    (3840, 2160),
    (2560, 1440),
    (1920, 1080),
    (1280, 720),
    (640, 360),
    (256, 144),
];

pub fn video_codec_type(codec: &Codec) -> Option<CMVideoCodecType> {
    match codec {
        Codec::H264 => Some(kCMVideoCodecType_H264),
        Codec::Hevc => Some(kCMVideoCodecType_HEVC),
        Codec::Av1 => Some(kCMVideoCodecType_AV1),
        Codec::Vp9 => Some(kCMVideoCodecType_VP9),
        Codec::ProRes => Some(kCMVideoCodecType_AppleProRes422),
        Codec::Jpeg => Some(kCMVideoCodecType_JPEG),
        _ => None,
    }
}

pub fn prores_codec_type(profile: Option<u32>) -> Option<CMVideoCodecType> {
    match profile.unwrap_or(1) {
        1 => Some(kCMVideoCodecType_AppleProRes422),
        2 => Some(kCMVideoCodecType_AppleProRes422HQ),
        3 => Some(kCMVideoCodecType_AppleProRes422LT),
        4 => Some(kCMVideoCodecType_AppleProRes422Proxy),
        5 => Some(kCMVideoCodecType_AppleProRes4444),
        6 => Some(kCMVideoCodecType_AppleProRes4444XQ),
        _ => None,
    }
}

pub fn hardware_encoder_spec() -> CFRetained<objc2_core_foundation::CFDictionary<CFString, CFType>>
{
    let yes: &CFType = CFBoolean::new(true).as_ref();
    dict(&[(
        unsafe { kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder },
        yes,
    )])
}

pub fn low_latency_encoder_spec(
) -> CFRetained<objc2_core_foundation::CFDictionary<CFString, CFType>> {
    let yes: &CFType = CFBoolean::new(true).as_ref();
    dict(&[
        (
            unsafe { kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder },
            yes,
        ),
        (
            unsafe { kVTVideoEncoderSpecification_EnableLowLatencyRateControl },
            yes,
        ),
    ])
}

pub fn trial_encoder(
    codec_type: CMVideoCodecType,
    width: u32,
    height: u32,
    low_latency: bool,
) -> Option<CFRetained<VTCompressionSession>> {
    trial_encoder_session(codec_type, width, height, low_latency, None, None).ok()
}

pub fn trial_encoder_produces_frame(codec: &Codec, width: u32, height: u32) -> bool {
    if video_codec_type(codec).is_none() {
        return false;
    }
    let config = crate::VideoEncoderConfig {
        codec: codec.clone(),
        width,
        height,
        frame_rate_num: 30,
        frame_rate_den: 1,
        bitrate_bps: 4_000_000,
        ..Default::default()
    };
    let Ok(mut encoder) = crate::apple::encoder::VtVideoEncoder::open(config, Default::default())
    else {
        return false;
    };
    let Ok(buffer) = crate::apple::frames::new_pixel_buffer(
        width,
        height,
        crate::apple::frames::pixel_format_for_depth(8),
    ) else {
        return false;
    };
    let Ok(frame) = crate::apple::frames::video_frame(buffer, 0, None, None) else {
        return false;
    };
    if encoder
        .submit(crate::VideoEncoderInput {
            frame,
            key_frame: true,
        })
        .is_err()
    {
        return false;
    }
    let Ok(id) = encoder.flush() else {
        return false;
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        match encoder.poll() {
            Some(crate::Event::Output(_)) => {
                encoder.close();
                return true;
            }
            Some(crate::Event::Flushed(got)) if got == id => break,
            Some(crate::Event::Error(_)) => return false,
            _ => std::thread::sleep(std::time::Duration::from_millis(1)),
        }
    }
    encoder.close();
    false
}

pub type EncoderSink = (
    unsafe extern "C-unwind" fn(
        *mut std::ffi::c_void,
        *mut std::ffi::c_void,
        i32,
        objc2_video_toolbox::VTEncodeInfoFlags,
        *mut objc2_core_media::CMSampleBuffer,
    ),
    *mut std::ffi::c_void,
);

pub fn trial_encoder_session(
    codec_type: CMVideoCodecType,
    width: u32,
    height: u32,
    low_latency: bool,
    sink: Option<EncoderSink>,
    pixel_format: Option<u32>,
) -> crate::Result<CFRetained<VTCompressionSession>> {
    let session =
        create_encoder_session(codec_type, width, height, low_latency, sink, pixel_format)?;
    if !reports_hardware(&session) {
        return Err(crate::Error::no_hardware(
            "the encoder session does not report hardware acceleration",
        ));
    }
    Ok(session)
}

pub fn create_encoder_session(
    codec_type: CMVideoCodecType,
    width: u32,
    height: u32,
    low_latency: bool,
    sink: Option<EncoderSink>,
    pixel_format: Option<u32>,
) -> crate::Result<CFRetained<VTCompressionSession>> {
    let spec = if low_latency {
        low_latency_encoder_spec()
    } else {
        hardware_encoder_spec()
    };
    let format_number = pixel_format.map(|f| crate::apple::cf::num(i64::from(f)));
    let source = format_number.as_ref().map(|n| {
        dict(&[(
            unsafe { objc2_core_video::kCVPixelBufferPixelFormatTypeKey },
            n.as_ref(),
        )])
    });
    let (callback, refcon) = match sink {
        Some((f, r)) => (Some(f), r),
        None => (None, ptr::null_mut()),
    };
    let mut raw: *mut VTCompressionSession = ptr::null_mut();
    let status = unsafe {
        VTCompressionSession::create(
            None,
            width as i32,
            height as i32,
            codec_type,
            Some(spec.as_opaque()),
            source.as_ref().map(|s| s.as_opaque()),
            None,
            callback,
            refcon,
            out_ptr(&mut raw),
        )
    };
    crate::apple::cf::check("VTCompressionSessionCreate", status)?;
    let raw = ptr::NonNull::new(raw)
        .ok_or_else(|| crate::Error::invalid_state("compression session was null"))?;
    Ok(unsafe { CFRetained::from_raw(raw) })
}

fn reports_hardware(session: &VTCompressionSession) -> bool {
    let target: &CFType = session.as_ref();
    let mut value: *const CFType = ptr::null();
    let status = unsafe {
        VTSessionCopyProperty(
            target,
            kVTCompressionPropertyKey_UsingHardwareAcceleratedVideoEncoder,
            None,
            (&mut value as *mut *const CFType).cast(),
        )
    };
    let Some(raw) = ptr::NonNull::new(value as *mut CFType) else {
        return false;
    };
    let value: CFRetained<CFType> = unsafe { CFRetained::from_raw(raw) };
    status == 0
        && value
            .downcast_ref::<objc2_core_foundation::CFBoolean>()
            .is_some_and(|b| b.as_bool())
}

fn property_accepted(session: &VTCompressionSession, key: &CFString, value: &CFType) -> bool {
    let session: &CFType = session.as_ref();
    unsafe { VTSessionSetProperty(session, key, Some(value)) == 0 }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SizeLimit {
    pub max_width: u32,
    pub max_height: u32,
    pub max_short_side: u32,
}

pub fn largest_size(opens: impl Fn(u32, u32) -> bool) -> Option<SizeLimit> {
    let (width, height) = SIZE_LADDER.iter().copied().find(|(w, h)| opens(*w, *h))?;
    Some(if width != height && opens(height, width) {
        SizeLimit {
            max_width: width.max(height),
            max_height: width.max(height),
            max_short_side: width.min(height),
        }
    } else {
        SizeLimit {
            max_width: width,
            max_height: height,
            max_short_side: 0,
        }
    })
}

fn encoder_rate_controls(session: &VTCompressionSession) -> Vec<RateControl> {
    let bitrate = crate::apple::cf::num(1_000_000);
    let quality = crate::apple::cf::float(0.5);
    let mut out = Vec::new();
    if property_accepted(
        session,
        unsafe { kVTCompressionPropertyKey_AverageBitRate },
        bitrate.as_ref(),
    ) {
        out.push(RateControl::Vbr);
    }
    if property_accepted(
        session,
        unsafe { kVTCompressionPropertyKey_ConstantBitRate },
        bitrate.as_ref(),
    ) {
        out.push(RateControl::Cbr);
    }
    if property_accepted(
        session,
        unsafe { kVTCompressionPropertyKey_Quality },
        quality.as_ref(),
    ) {
        out.push(RateControl::ConstantQuality);
    }
    out
}

fn encoder_temporal_layers(session: &VTCompressionSession) -> u8 {
    let fraction = crate::apple::cf::float(0.5);
    if property_accepted(
        session,
        unsafe { kVTCompressionPropertyKey_BaseLayerFrameRateFraction },
        fraction.as_ref(),
    ) {
        2
    } else {
        1
    }
}

fn encoder_profiles(codec: &Codec, codec_type: CMVideoCodecType) -> Vec<ProfileCaps> {
    let Some(session) = trial_encoder(codec_type, 640, 360, false) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for ladder in formats::profile_ladders(codec) {
        let profile = ladder.profile;
        let mut best = None;
        for (level, name) in ladder.levels {
            let value: &CFType = name.as_ref();
            if property_accepted(
                &session,
                unsafe { kVTCompressionPropertyKey_ProfileLevel },
                value,
            ) {
                best = Some(level);
            }
        }
        if let Some(max_level) = best {
            found.push(ProfileCaps { profile, max_level });
        }
    }
    found
}

fn encoder_entry(codec: Codec) -> Option<CodecCaps> {
    match codec {
        Codec::ProRes => None,
        Codec::H264 | Codec::Hevc => {
            let codec_type = video_codec_type(&codec)?;
            let size = largest_size(|w, h| trial_encoder_produces_frame(&codec, w, h))?;
            let session = trial_encoder(codec_type, 640, 360, false)?;
            let mut caps = CodecCaps::new(
                Media::Video,
                Direction::Encode,
                codec.clone(),
                Implementation::Hardware,
            );
            caps.max_width = size.max_width;
            caps.max_height = size.max_height;
            caps.max_short_side = size.max_short_side;
            caps.rate_control = encoder_rate_controls(&session);
            caps.max_temporal_layers = encoder_temporal_layers(&session);
            caps.low_latency = trial_encoder(codec_type, 640, 360, true).is_some();
            caps.profiles = encoder_profiles(&codec, codec_type);
            caps.chroma_formats = vec![ChromaFormat::Yuv420];
            caps.bit_depths = formats::encoder_bit_depths(&codec, codec_type);
            caps.max_instances = instance_limit(encoder_instance_limit(codec_type));
            Some(caps)
        }
        _ => None,
    }
}

fn prores_encoder_entries() -> Option<CodecCaps> {
    let first = prores_codec_type(Some(1))?;
    let size = largest_size(|w, h| trial_encoder(first, w, h, false).is_some())?;
    let mut caps = CodecCaps::new(
        Media::Video,
        Direction::Encode,
        Codec::ProRes,
        Implementation::Hardware,
    );
    caps.max_width = size.max_width;
    caps.max_height = size.max_height;
    caps.max_short_side = size.max_short_side;
    caps.profiles = (1..=6)
        .filter_map(|profile| {
            let codec_type = prores_codec_type(Some(profile))?;
            trial_encoder(codec_type, 640, 360, false)
                .is_some()
                .then_some(ProfileCaps {
                    profile,
                    max_level: 0,
                })
        })
        .collect();
    if caps.profiles.is_empty() {
        return None;
    }
    caps.chroma_formats = vec![ChromaFormat::Yuv422, ChromaFormat::Yuv444];
    caps.bit_depths = vec![10];
    caps.max_instances = instance_limit(encoder_instance_limit(first));
    Some(caps)
}

pub const INSTANCE_PROBE_CAP: u32 = 32;

fn encoder_instance_limit(codec_type: CMVideoCodecType) -> u32 {
    let mut held = Vec::new();
    while (held.len() as u32) < INSTANCE_PROBE_CAP {
        match trial_encoder(codec_type, 640, 360, false) {
            Some(session) => held.push(session),
            None => break,
        }
    }
    held.len() as u32
}

fn decoder_instance_limit(codec: &Codec) -> u32 {
    let Some(description) =
        crate::apple::decoder::trial_description(codec, 640, 360, None, None, 8)
    else {
        return 0;
    };
    let mut held = Vec::new();
    while (held.len() as u32) < INSTANCE_PROBE_CAP {
        match crate::apple::decoder::open_trial_session(&description) {
            Some(session) => held.push(session),
            None => break,
        }
    }
    held.len() as u32
}

fn instance_limit(opened: u32) -> u32 {
    if opened >= INSTANCE_PROBE_CAP {
        0
    } else {
        opened
    }
}

fn register_supplemental_decoder(codec_type: CMVideoCodecType) {
    type Register = unsafe extern "C-unwind" fn(CMVideoCodecType);
    let symbol = unsafe {
        libc::dlsym(
            libc::RTLD_DEFAULT,
            c"VTRegisterSupplementalVideoDecoderIfAvailable".as_ptr(),
        )
    };
    if !symbol.is_null() {
        let register = unsafe { std::mem::transmute::<*mut libc::c_void, Register>(symbol) };
        unsafe { register(codec_type) };
    }
}

fn decoder_entry(codec: Codec) -> Option<CodecCaps> {
    let codec_type = video_codec_type(&codec)?;
    if codec == Codec::Vp9 {
        register_supplemental_decoder(codec_type);
    }
    if !unsafe { VTIsHardwareDecodeSupported(codec_type) } {
        return None;
    }
    let mut caps = CodecCaps::new(
        Media::Video,
        Direction::Decode,
        codec.clone(),
        Implementation::Hardware,
    );
    let ladder = formats::decoder_trials(&codec);
    let size = ladder.size?;
    caps.max_width = size.max_width;
    caps.max_height = size.max_height;
    caps.max_short_side = size.max_short_side;
    caps.bit_depths = ladder.bit_depths;
    caps.profiles = ladder.profiles;
    caps.chroma_formats = ladder.chroma_formats;
    caps.low_latency = true;
    caps.max_instances = instance_limit(decoder_instance_limit(&codec));
    Some(caps)
}

pub fn probe() -> Capabilities {
    let mut caps = Capabilities::empty("apple");
    for codec in [Codec::H264, Codec::Hevc, Codec::Av1] {
        if let Some(entry) = decoder_entry(codec.clone()) {
            caps.entries.push(entry);
        }
        if let Some(entry) = encoder_entry(codec) {
            caps.entries.push(entry);
        }
    }
    if let Some(entry) = decoder_entry(Codec::ProRes) {
        caps.entries.push(entry);
    }
    if let Some(entry) = prores_encoder_entries() {
        caps.entries.push(entry);
    }
    if let Some(entry) = decoder_entry(Codec::Vp9) {
        caps.entries.push(entry);
    }
    crate::apple::audio::probe::probe_into(&mut caps);
    caps
}
