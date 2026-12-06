use std::ptr;

use hwmedia_core::{
    Capabilities, ChromaFormat, Codec, CodecCaps, Direction, Implementation, Media, ProfileCaps,
    RateControl,
};
use objc2_core_foundation::{CFBoolean, CFRetained, CFString, CFType};
use objc2_core_media::{
    kCMVideoCodecType_AV1, kCMVideoCodecType_AppleProRes422, kCMVideoCodecType_H264,
    kCMVideoCodecType_HEVC, CMVideoCodecType, CMVideoFormatDescription,
};
use objc2_video_toolbox::{
    kVTCompressionPropertyKey_AverageBitRate, kVTCompressionPropertyKey_BaseLayerFrameRateFraction,
    kVTCompressionPropertyKey_ConstantBitRate, kVTCompressionPropertyKey_ProfileLevel,
    kVTCompressionPropertyKey_Quality, kVTVideoEncoderSpecification_EnableLowLatencyRateControl,
    kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder,
    VTCompressionSession, VTDecompressionSession, VTIsHardwareDecodeSupported, VTSessionSetProperty,
};

use crate::cf::{dict, out_const_ptr, out_ptr};
use crate::formats;

pub const SIZE_LADDER: [(u32, u32); 12] = [
    (16384, 8640),
    (8192, 4320),
    (7680, 4320),
    (6144, 3456),
    (5120, 2880),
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
        Codec::ProRes => Some(kCMVideoCodecType_AppleProRes422),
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
    let spec = if low_latency {
        low_latency_encoder_spec()
    } else {
        hardware_encoder_spec()
    };
    let mut raw: *mut VTCompressionSession = ptr::null_mut();
    let status = unsafe {
        VTCompressionSession::create(
            None,
            width as i32,
            height as i32,
            codec_type,
            Some(spec.as_opaque()),
            None,
            None,
            None,
            ptr::null_mut(),
            out_ptr(&mut raw),
        )
    };
    if status != 0 {
        return None;
    }
    let raw = ptr::NonNull::new(raw)?;
    Some(unsafe { CFRetained::from_raw(raw) })
}

fn property_accepted(session: &VTCompressionSession, key: &CFString, value: &CFType) -> bool {
    let session: &CFType = session.as_ref();
    unsafe { VTSessionSetProperty(session, key, Some(value)) == 0 }
}

fn largest_encoder_size(codec_type: CMVideoCodecType) -> Option<(u32, u32)> {
    SIZE_LADDER
        .iter()
        .copied()
        .find(|(w, h)| trial_encoder(codec_type, *w, *h, false).is_some())
}

fn encoder_rate_controls(session: &VTCompressionSession) -> Vec<RateControl> {
    let bitrate = crate::cf::num(1_000_000);
    let quality = crate::cf::float(0.5);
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
    let fraction = crate::cf::float(0.5);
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
    let codec_type = video_codec_type(&codec)?;
    let (width, height) = largest_encoder_size(codec_type)?;
    let session = trial_encoder(codec_type, 640, 360, false)?;
    let mut caps = CodecCaps::new(
        Media::Video,
        Direction::Encode,
        codec.clone(),
        Implementation::Hardware,
    );
    caps.max_width = width;
    caps.max_height = height;
    caps.rate_control = encoder_rate_controls(&session);
    caps.max_temporal_layers = encoder_temporal_layers(&session);
    caps.low_latency = trial_encoder(codec_type, 640, 360, true).is_some();
    caps.profiles = encoder_profiles(&codec, codec_type);
    caps.chroma_formats = vec![ChromaFormat::Yuv420];
    caps.bit_depths = formats::encoder_bit_depths(&codec, codec_type);
    Some(caps)
}

pub fn trial_decoder(
    codec_type: CMVideoCodecType,
    description: &CMVideoFormatDescription,
) -> Option<CFRetained<VTDecompressionSession>> {
    crate::decoder::create_session(codec_type, description, None, true)
        .ok()
        .map(|(session, _)| session)
}

pub fn trial_decoder_at(codec_type: CMVideoCodecType, width: u32, height: u32) -> bool {
    let mut raw: *const CMVideoFormatDescription = ptr::null();
    let status = unsafe {
        objc2_core_media::CMVideoFormatDescriptionCreate(
            None,
            codec_type,
            width as i32,
            height as i32,
            None,
            out_const_ptr(&mut raw),
        )
    };
    let Some(raw) = ptr::NonNull::new(raw as *mut CMVideoFormatDescription) else {
        return false;
    };
    let description = unsafe { CFRetained::from_raw(raw) };
    status == 0 && trial_decoder(codec_type, &description).is_some()
}

fn decoder_entry(codec: Codec) -> Option<CodecCaps> {
    let codec_type = video_codec_type(&codec)?;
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
    caps.max_width = ladder.max_width;
    caps.max_height = ladder.max_height;
    caps.bit_depths = ladder.bit_depths;
    caps.profiles = ladder.profiles;
    caps.chroma_formats = ladder.chroma_formats;
    caps.low_latency = true;
    Some(caps)
}

pub fn probe() -> Capabilities {
    let mut caps = Capabilities::empty("apple");
    for codec in [Codec::H264, Codec::Hevc, Codec::Av1, Codec::ProRes] {
        if let Some(entry) = decoder_entry(codec.clone()) {
            caps.entries.push(entry);
        }
        if let Some(entry) = encoder_entry(codec) {
            caps.entries.push(entry);
        }
    }
    caps
}
