use crate::{Codec, Error};
use windows::core::{Interface, GUID};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11VideoDevice, D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0,
    D3D11_DECODER_PROFILE_AV1_VLD_PROFILE2, D3D11_DECODER_PROFILE_H264_VLD_NOFGT,
    D3D11_DECODER_PROFILE_HEVC_VLD_MAIN, D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10,
    D3D11_DECODER_PROFILE_VP9_VLD_10BIT_PROFILE2, D3D11_DECODER_PROFILE_VP9_VLD_PROFILE0,
    D3D11_VIDEO_DECODER_DESC,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_NV12, DXGI_FORMAT_P010};
use windows::Win32::Media::MediaFoundation::{
    eAVEncH265VProfile_Main_420_10, IMFActivate, IMFTransform, MFMediaType_Video,
    MFVideoFormat_AV1, MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12,
    MFVideoFormat_P010, MFVideoFormat_VP90, MFT_CATEGORY_VIDEO_DECODER, MFT_CATEGORY_VIDEO_ENCODER,
    MFT_ENUM_FLAG, MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER,
    MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_SET_D3D_MANAGER, MF_MT_VIDEO_PROFILE, MF_SA_D3D11_AWARE,
    MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK,
};

use crate::windows::d3d::Gpu;
use crate::windows::mft::{activate, enumerate, friendly_name, video_type, Activated};

pub(crate) const SIZE_LADDER: [(u32, u32); 7] = [
    (8192, 8192),
    (7680, 4320),
    (4096, 4096),
    (4096, 2304),
    (3840, 2160),
    (1920, 1088),
    (1280, 720),
];

pub(crate) struct DecodeProfiles {
    pub eight: Option<GUID>,
    pub ten: Option<GUID>,
}

pub(crate) fn video_subtype(codec: &Codec) -> Option<GUID> {
    match codec {
        Codec::H264 => Some(MFVideoFormat_H264),
        Codec::Hevc => Some(MFVideoFormat_HEVC),
        Codec::Av1 => Some(MFVideoFormat_AV1),
        Codec::Vp9 => Some(MFVideoFormat_VP90),
        _ => None,
    }
}

pub(crate) fn decode_profiles(codec: &Codec) -> Option<DecodeProfiles> {
    Some(match codec {
        Codec::H264 => DecodeProfiles {
            eight: Some(D3D11_DECODER_PROFILE_H264_VLD_NOFGT),
            ten: None,
        },
        Codec::Hevc => DecodeProfiles {
            eight: Some(D3D11_DECODER_PROFILE_HEVC_VLD_MAIN),
            ten: Some(D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10),
        },
        Codec::Av1 => DecodeProfiles {
            eight: Some(D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0),
            ten: Some(D3D11_DECODER_PROFILE_AV1_VLD_PROFILE2),
        },
        Codec::Vp9 => DecodeProfiles {
            eight: Some(D3D11_DECODER_PROFILE_VP9_VLD_PROFILE0),
            ten: Some(D3D11_DECODER_PROFILE_VP9_VLD_10BIT_PROFILE2),
        },
        _ => return None,
    })
}

pub(crate) fn unlock_async(transform: &IMFTransform) -> bool {
    unsafe {
        let Ok(attrs) = transform.GetAttributes() else {
            return false;
        };
        if attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) == 0 {
            return false;
        }
        let _ = attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1);
        true
    }
}

pub(crate) fn accepts_d3d_manager(transform: &IMFTransform, gpu: &Gpu) -> bool {
    unsafe {
        let aware = transform
            .GetAttributes()
            .and_then(|a| a.GetUINT32(&MF_SA_D3D11_AWARE))
            .unwrap_or(0);
        if aware == 0 {
            return false;
        }
        transform
            .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, gpu.manager.as_raw() as usize)
            .is_ok()
    }
}

fn all_flags() -> MFT_ENUM_FLAG {
    MFT_ENUM_FLAG(
        MFT_ENUM_FLAG_SYNCMFT.0
            | MFT_ENUM_FLAG_ASYNCMFT.0
            | MFT_ENUM_FLAG_HARDWARE.0
            | MFT_ENUM_FLAG_SORTANDFILTER.0,
    )
}

fn hardware_flags() -> MFT_ENUM_FLAG {
    MFT_ENUM_FLAG(MFT_ENUM_FLAG_HARDWARE.0 | MFT_ENUM_FLAG_SORTANDFILTER.0)
}

pub(crate) struct DecoderMft {
    pub transform: Activated,
    pub name: String,
    pub flagged_hardware: bool,
}

pub(crate) fn find_decoder(codec: &Codec, gpu: &Gpu) -> Result<Option<DecoderMft>, Error> {
    let Some(subtype) = video_subtype(codec) else {
        return Ok(None);
    };
    let hardware = enumerate(
        MFT_CATEGORY_VIDEO_DECODER,
        hardware_flags(),
        Some((MFMediaType_Video, subtype)),
        None,
    )?;
    let hardware_names: Vec<String> = hardware.iter().map(friendly_name).collect();
    let list = enumerate(
        MFT_CATEGORY_VIDEO_DECODER,
        all_flags(),
        Some((MFMediaType_Video, subtype)),
        None,
    )?;
    for candidate in list {
        let name = friendly_name(&candidate);
        let Ok(transform) = activate(&candidate) else {
            continue;
        };
        unlock_async(&transform);
        if accepts_d3d_manager(&transform, gpu) {
            let flagged_hardware = hardware_names.contains(&name);
            return Ok(Some(DecoderMft {
                transform,
                name,
                flagged_hardware,
            }));
        }
    }
    Ok(None)
}

pub(crate) fn software_decoder_exists(codec: &Codec) -> bool {
    let Some(subtype) = video_subtype(codec) else {
        return false;
    };
    enumerate(
        MFT_CATEGORY_VIDEO_DECODER,
        all_flags(),
        Some((MFMediaType_Video, subtype)),
        None,
    )
    .map(|l| !l.is_empty())
    .unwrap_or(false)
}

pub(crate) fn dxva_formats(device: &ID3D11Device, profile: &GUID) -> Option<(bool, bool)> {
    let video: ID3D11VideoDevice = device.cast().ok()?;
    let check = |format: DXGI_FORMAT| unsafe {
        video
            .CheckVideoDecoderFormat(profile, format)
            .map(|b| b.as_bool())
            .unwrap_or(false)
    };
    Some((check(DXGI_FORMAT_NV12), check(DXGI_FORMAT_P010)))
}

pub(crate) fn dxva_largest(
    device: &ID3D11Device,
    profile: &GUID,
    format: DXGI_FORMAT,
) -> Option<(u32, u32)> {
    let video: ID3D11VideoDevice = device.cast().ok()?;
    SIZE_LADDER.iter().copied().find(|(w, h)| {
        let desc = D3D11_VIDEO_DECODER_DESC {
            Guid: *profile,
            SampleWidth: *w,
            SampleHeight: *h,
            OutputFormat: format,
        };
        unsafe { video.GetVideoDecoderConfigCount(&desc) }
            .map(|n| n > 0)
            .unwrap_or(false)
    })
}

pub(crate) struct EncoderMft {
    pub activate: IMFActivate,
    pub name: String,
}

pub(crate) fn hardware_encoders(codec: &Codec) -> Vec<EncoderMft> {
    let Some(subtype) = video_subtype(codec) else {
        return Vec::new();
    };
    enumerate(
        MFT_CATEGORY_VIDEO_ENCODER,
        hardware_flags(),
        None,
        Some((MFMediaType_Video, subtype)),
    )
    .unwrap_or_default()
    .into_iter()
    .map(|activate| EncoderMft {
        name: friendly_name(&activate),
        activate,
    })
    .collect()
}

pub(crate) fn encoder_takes(codec: &Codec, transform: &IMFTransform, (w, h): (u32, u32)) -> bool {
    unlock_async(transform);
    video_subtype(codec)
        .and_then(|subtype| video_type(subtype, w, h, (30, 1), 8_000_000).ok())
        .is_some_and(|t| unsafe { transform.SetOutputType(0, &t, 0) }.is_ok())
}

pub(crate) fn encoder_input_subtype(bit_depth: u8) -> GUID {
    if bit_depth > 8 {
        MFVideoFormat_P010
    } else {
        MFVideoFormat_NV12
    }
}

pub(crate) fn encoder_output_type(
    codec: &Codec,
    w: u32,
    h: u32,
    fps: (u32, u32),
    bitrate: u32,
    bit_depth: u8,
) -> Option<windows::Win32::Media::MediaFoundation::IMFMediaType> {
    let subtype = video_subtype(codec)?;
    let t = video_type(subtype, w, h, fps, bitrate).ok()?;
    if codec == &Codec::Hevc && bit_depth > 8 {
        unsafe {
            t.SetUINT32(
                &MF_MT_VIDEO_PROFILE,
                eAVEncH265VProfile_Main_420_10.0 as u32,
            )
        }
        .ok()?;
    }
    Some(t)
}

pub(crate) fn encoder_takes_ten_bit(
    codec: &Codec,
    transform: &IMFTransform,
    (w, h): (u32, u32),
) -> bool {
    if codec != &Codec::Hevc {
        return false;
    }
    unlock_async(transform);
    let Some(output) = encoder_output_type(codec, w, h, (30, 1), 8_000_000, 10) else {
        return false;
    };
    if unsafe { transform.SetOutputType(0, &output, 0) }.is_err() {
        return false;
    }
    let input = video_type(MFVideoFormat_P010, w, h, (30, 1), 0);
    input.is_ok_and(|t| unsafe { transform.SetInputType(0, &t, 0) }.is_ok())
}

pub(crate) fn encoder_largest_ten_bit(
    codec: &Codec,
    transform: &IMFTransform,
) -> Option<(u32, u32)> {
    SIZE_LADDER.iter().rev().copied().fold(None, |best, size| {
        if encoder_takes_ten_bit(codec, transform, size) {
            Some(size)
        } else {
            best
        }
    })
}

pub(crate) fn encoder_largest(codec: &Codec, transform: &IMFTransform) -> Option<(u32, u32)> {
    SIZE_LADDER.iter().rev().copied().fold(None, |best, size| {
        if encoder_takes(codec, transform, size) {
            Some(size)
        } else {
            best
        }
    })
}
