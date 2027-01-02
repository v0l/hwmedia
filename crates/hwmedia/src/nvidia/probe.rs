use std::sync::Arc;

use crate::{
    Capabilities, ChromaFormat, Codec, CodecCaps, Direction, Error, Implementation, Media,
    ProfileCaps, RateControl,
};
use cudarc::driver::{CudaContext, DriverError};
use kodecs_nvenc::cuvid::Api as CuvidApi;
use kodecs_nvenc::sys::cuviddec::{cudaVideoChromaFormat, cudaVideoCodec, CUVIDDECODECAPS};
use kodecs_nvenc::sys::nvEncodeAPI::{
    GUID, NV_ENC_AV1_PROFILE_MAIN_GUID, NV_ENC_CAPS, NV_ENC_CODEC_AV1_GUID, NV_ENC_CODEC_H264_GUID,
    NV_ENC_CODEC_HEVC_GUID, NV_ENC_H264_PROFILE_BASELINE_GUID, NV_ENC_H264_PROFILE_HIGH_444_GUID,
    NV_ENC_H264_PROFILE_HIGH_GUID, NV_ENC_H264_PROFILE_MAIN_GUID, NV_ENC_HEVC_PROFILE_FREXT_GUID,
    NV_ENC_HEVC_PROFILE_MAIN10_GUID, NV_ENC_HEVC_PROFILE_MAIN_GUID,
};

use super::decoder::surface_format;
use super::encode_api::{library_loads, EncodeApi, Revision, Session, ENCODE_LIBRARIES};
use super::layout::pixel_for;

const NV12_FORMAT: u32 = 0x1;
const P010_FORMAT: u32 = 0x10000;
pub(crate) const NV16_FORMAT: u32 = 0x4000_0001;
pub(crate) const P210_FORMAT: u32 = 0x4000_0002;
pub(crate) const CAPS_SUPPORT_YUV422_ENCODE: u32 = 59;

pub(crate) fn guid_eq(a: &GUID, b: &GUID) -> bool {
    a.Data1 == b.Data1 && a.Data2 == b.Data2 && a.Data3 == b.Data3 && a.Data4 == b.Data4
}

pub(crate) fn codec_guid(codec: &Codec) -> Option<GUID> {
    match codec {
        Codec::H264 => Some(NV_ENC_CODEC_H264_GUID),
        Codec::Hevc => Some(NV_ENC_CODEC_HEVC_GUID),
        Codec::Av1 => Some(NV_ENC_CODEC_AV1_GUID),
        _ => None,
    }
}

pub(crate) fn cuvid_codec(codec: &Codec) -> Option<cudaVideoCodec> {
    match codec {
        Codec::H264 => Some(cudaVideoCodec::cudaVideoCodec_H264),
        Codec::Hevc => Some(cudaVideoCodec::cudaVideoCodec_HEVC),
        Codec::Vp8 => Some(cudaVideoCodec::cudaVideoCodec_VP8),
        Codec::Vp9 => Some(cudaVideoCodec::cudaVideoCodec_VP9),
        Codec::Av1 => Some(cudaVideoCodec::cudaVideoCodec_AV1),
        _ => None,
    }
}

pub(crate) fn cuvid_chroma(chroma: ChromaFormat) -> cudaVideoChromaFormat {
    match chroma {
        ChromaFormat::Mono => cudaVideoChromaFormat::cudaVideoChromaFormat_Monochrome,
        ChromaFormat::Yuv420 => cudaVideoChromaFormat::cudaVideoChromaFormat_420,
        ChromaFormat::Yuv422 => cudaVideoChromaFormat::cudaVideoChromaFormat_422,
        ChromaFormat::Yuv444 => cudaVideoChromaFormat::cudaVideoChromaFormat_444,
    }
}

const DECODE_CODECS: [Codec; 5] = [Codec::H264, Codec::Hevc, Codec::Vp8, Codec::Vp9, Codec::Av1];
const CHROMAS: [ChromaFormat; 3] = [
    ChromaFormat::Yuv420,
    ChromaFormat::Yuv422,
    ChromaFormat::Yuv444,
];
const DEPTHS: [u8; 2] = [8, 10];

pub(crate) struct Libraries<'a> {
    pub cuda: &'a [&'a str],
    pub cuvid: &'a [&'a str],
    pub encode: &'a [&'a str],
}

pub(crate) const SYSTEM_LIBRARIES: Libraries<'static> = Libraries {
    cuda: &["libcuda.so.1", "libcuda.so"],
    cuvid: &["libnvcuvid.so.1", "libnvcuvid.so"],
    encode: ENCODE_LIBRARIES,
};

pub struct Nvidia {
    pub(crate) context: Arc<CudaContext>,
    pub(crate) encode: Option<&'static EncodeApi>,
    pub(crate) decode: Option<&'static CuvidApi>,
    pub(crate) capabilities: Capabilities,
}

pub(crate) fn open_context(ordinal: usize) -> Result<Arc<CudaContext>, DriverError> {
    let _starting = crate::gpu_guard::driver_start_lock();
    CudaContext::new(ordinal)
}

impl Nvidia {
    pub fn probe(ordinal: usize) -> Result<Self, Error> {
        Self::probe_with(ordinal, &SYSTEM_LIBRARIES)
    }

    pub(crate) fn probe_with(ordinal: usize, libraries: &Libraries) -> Result<Self, Error> {
        if !library_loads(libraries.cuda) {
            return Err(Error::no_hardware(
                "the NVIDIA driver library is not installed",
            ));
        }
        let context = open_context(ordinal).map_err(|e| {
            Error::no_hardware(format!(
                "no usable NVIDIA device at ordinal {ordinal}: {e:?}"
            ))
        })?;
        let encode = EncodeApi::get_from(libraries.encode).ok();
        let decode = if library_loads(libraries.cuvid) {
            CuvidApi::get().ok()
        } else {
            None
        };
        if encode.is_none() && decode.is_none() {
            return Err(Error::no_hardware(
                "the NVIDIA driver has neither NVENC nor NVDEC libraries",
            ));
        }
        let mut capabilities = Capabilities::empty("nvidia");
        if let Some(api) = decode {
            capabilities.entries.extend(probe_decode(api));
        }
        if let Some(api) = encode {
            capabilities.entries.extend(probe_encode(api, &context));
        }
        let identity = super::identity::identity_of(&context);
        for entry in &mut capabilities.entries {
            entry.device = Some(identity.clone());
        }
        Ok(Self {
            context,
            encode,
            decode,
            capabilities,
        })
    }
}

fn probe_decode(api: &CuvidApi) -> Vec<CodecCaps> {
    let mut out = Vec::new();
    for codec in DECODE_CODECS {
        let Some(cu_codec) = cuvid_codec(&codec) else {
            continue;
        };
        let mut entry = CodecCaps::new(
            Media::Video,
            Direction::Decode,
            codec,
            Implementation::Hardware,
        );
        let mut found = false;
        for chroma in CHROMAS {
            for depth in DEPTHS {
                let mut caps: CUVIDDECODECAPS = unsafe { std::mem::zeroed() };
                caps.eCodecType = cu_codec;
                caps.eChromaFormat = cuvid_chroma(chroma);
                caps.nBitDepthMinus8 = u32::from(depth - 8);
                let status = unsafe { (api.get_decoder_caps)(&mut caps) };
                let surface = pixel_for(chroma, depth > 8).map(surface_format);
                if status.0 != 0
                    || caps.bIsSupported == 0
                    || surface.is_none_or(|s| caps.nOutputFormatMask & (1 << s) == 0)
                {
                    continue;
                }
                let smallest = (u32::from(caps.nMinWidth), u32::from(caps.nMinHeight));
                entry.include_minimum(!found, smallest);
                found = true;
                entry.max_width = entry.max_width.max(caps.nMaxWidth);
                entry.max_height = entry.max_height.max(caps.nMaxHeight);
                if !entry.chroma_formats.contains(&chroma) {
                    entry.chroma_formats.push(chroma);
                }
                if !entry.bit_depths.contains(&depth) {
                    entry.bit_depths.push(depth);
                }
            }
        }
        if found {
            entry.low_latency = true;
            out.push(entry);
        }
    }
    out
}

const H264_PROFILE_HIGH_10_GUID: GUID = GUID {
    Data1: 0x8f0c337e,
    Data2: 0x186c,
    Data3: 0x48e9,
    Data4: [0xa6, 0x9d, 0x7a, 0x83, 0x34, 0x08, 0x97, 0x58],
};

const H264_PROFILE_HIGH_422_GUID: GUID = GUID {
    Data1: 0xff3242e9,
    Data2: 0x613c,
    Data3: 0x4295,
    Data4: [0xa1, 0xe8, 0x2a, 0x7f, 0xe9, 0x4d, 0x81, 0x33],
};

fn h264_profiles() -> [(GUID, u32); 6] {
    [
        (NV_ENC_H264_PROFILE_BASELINE_GUID, 66),
        (NV_ENC_H264_PROFILE_MAIN_GUID, 77),
        (NV_ENC_H264_PROFILE_HIGH_GUID, 100),
        (H264_PROFILE_HIGH_10_GUID, 110),
        (H264_PROFILE_HIGH_422_GUID, 122),
        (NV_ENC_H264_PROFILE_HIGH_444_GUID, 244),
    ]
}

fn hevc_profiles() -> [(GUID, u32); 3] {
    [
        (NV_ENC_HEVC_PROFILE_MAIN_GUID, 1),
        (NV_ENC_HEVC_PROFILE_MAIN10_GUID, 2),
        (NV_ENC_HEVC_PROFILE_FREXT_GUID, 4),
    ]
}

fn profile_table(codec: &Codec) -> Vec<(GUID, u32)> {
    match codec {
        Codec::H264 => h264_profiles().to_vec(),
        Codec::Hevc => hevc_profiles().to_vec(),
        Codec::Av1 => vec![(NV_ENC_AV1_PROFILE_MAIN_GUID, 0)],
        _ => Vec::new(),
    }
}

pub(crate) fn profile_guid(codec: &Codec, profile: u32) -> Option<GUID> {
    profile_table(codec)
        .into_iter()
        .find(|(_, n)| *n == profile)
        .map(|(g, _)| g)
}

fn profile_numbers(codec: &Codec, available: &[GUID]) -> Vec<u32> {
    let table = profile_table(codec);
    table
        .into_iter()
        .filter(|(guid, _)| available.iter().any(|a| guid_eq(a, guid)))
        .map(|(_, n)| n)
        .collect()
}

fn probe_encode(api: &'static EncodeApi, context: &Arc<CudaContext>) -> Vec<CodecCaps> {
    let Ok(session) = Session::open(api, context.clone()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let guids = session.encode_guids();
    for codec in [Codec::H264, Codec::Hevc, Codec::Av1] {
        let guid = codec_guid(&codec).expect("encode codec has a guid");
        if !guids.iter().any(|g| guid_eq(g, &guid)) {
            continue;
        }
        let mut entry = CodecCaps::new(
            Media::Video,
            Direction::Encode,
            codec.clone(),
            Implementation::Hardware,
        );
        let cap = |c: NV_ENC_CAPS| session.cap(guid, c).unwrap_or(0);
        entry.min_width = cap(NV_ENC_CAPS::NV_ENC_CAPS_WIDTH_MIN).max(0) as u32;
        entry.min_height = cap(NV_ENC_CAPS::NV_ENC_CAPS_HEIGHT_MIN).max(0) as u32;
        entry.max_width = cap(NV_ENC_CAPS::NV_ENC_CAPS_WIDTH_MAX).max(0) as u32;
        entry.max_height = cap(NV_ENC_CAPS::NV_ENC_CAPS_HEIGHT_MAX).max(0) as u32;
        let level_max = cap(NV_ENC_CAPS::NV_ENC_CAPS_LEVEL_MAX).max(0) as u32;
        let available = session.profile_guids(guid);
        entry.profiles = profile_numbers(&codec, &available)
            .into_iter()
            .map(|profile| ProfileCaps {
                profile,
                max_level: level_max,
            })
            .collect();
        entry.bit_depths = vec![8];
        let formats = session.input_formats(guid);
        let has_format = |f: u32| formats.is_empty() || formats.contains(&f);
        if !has_format(NV12_FORMAT) {
            entry.bit_depths.clear();
        }
        if cap(NV_ENC_CAPS::NV_ENC_CAPS_SUPPORT_10BIT_ENCODE) != 0
            && has_format(P010_FORMAT)
            && (codec != Codec::H264 || api.revision == Revision::Sdk13)
        {
            entry.bit_depths.push(10);
        }
        if entry.bit_depths.is_empty() {
            continue;
        }
        entry.chroma_formats = vec![ChromaFormat::Yuv420];
        if session
            .cap_raw(guid, CAPS_SUPPORT_YUV422_ENCODE)
            .unwrap_or(0)
            != 0
            && has_format(NV16_FORMAT)
        {
            entry.chroma_formats.push(ChromaFormat::Yuv422);
        }
        if cap(NV_ENC_CAPS::NV_ENC_CAPS_SUPPORT_YUV444_ENCODE) != 0 {
            entry.chroma_formats.push(ChromaFormat::Yuv444);
        }
        let modes = cap(NV_ENC_CAPS::NV_ENC_CAPS_SUPPORTED_RATECONTROL_MODES);
        entry.rate_control = vec![RateControl::ConstantQuality];
        if modes & 0x1 != 0 {
            entry.rate_control.push(RateControl::Vbr);
        }
        if modes & 0x2 != 0 {
            entry.rate_control.push(RateControl::Cbr);
        }
        entry.max_temporal_layers = if codec == Codec::H264 {
            cap(NV_ENC_CAPS::NV_ENC_CAPS_NUM_MAX_TEMPORAL_LAYERS).clamp(1, 255) as u8
        } else {
            1
        };
        entry.low_latency = true;
        out.push(entry);
    }
    out
}
