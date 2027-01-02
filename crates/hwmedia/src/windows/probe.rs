use crate::{
    Capabilities, ChromaFormat, Codec, CodecCaps, Direction, Implementation, Media, RateControl,
};
use windows::core::Interface;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_FORMAT_P010};
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVLowLatencyMode, ICodecAPI, MFAudioFormat_AAC,
    MFMediaType_Audio, MFT_CATEGORY_AUDIO_DECODER, MFT_CATEGORY_AUDIO_ENCODER,
    MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER,
    MFT_ENUM_FLAG_SYNCMFT, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
};

use crate::windows::audio::{decoder_input_type, default_asc};
use crate::windows::codec_api::rate_control_value;
use crate::windows::d3d::{adapters, open_gpu};
use crate::windows::mfprobe::{
    decode_profiles, dxva_formats, dxva_largest, encoder_largest, encoder_largest_ten_bit,
    find_decoder, hardware_encoders, software_decoder_exists, video_subtype,
};
use crate::windows::mft::{activate, enumerate, friendly_name};
use crate::windows::wic;

const VIDEO_CODECS: [Codec; 4] = [Codec::H264, Codec::Hevc, Codec::Av1, Codec::Vp9];
const SAMPLE_RATES: [u32; 12] = [
    8000, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000, 64000, 88200, 96000,
];
const AAC_CHANNELS: [u16; 7] = [1, 2, 3, 4, 5, 6, 8];

pub(crate) struct Probed {
    pub capabilities: Capabilities,
    pub notes: Vec<String>,
}

pub(crate) fn probe() -> Probed {
    let mut entries = Vec::new();
    let mut notes = Vec::new();
    if crate::windows::com::init().is_err() {
        return Probed {
            capabilities: Capabilities::empty("windows"),
            notes: vec!["Media Foundation did not start".into()],
        };
    }
    let names: Vec<String> = adapters().into_iter().map(|(_, n)| n).collect();
    notes.push(format!("hardware adapters: {}", names.join(", ")));
    match open_gpu(None) {
        Ok(gpu) => {
            let identity = gpu.identity();
            let first = entries.len();
            for codec in VIDEO_CODECS {
                decode_entry(&gpu, &codec, &mut entries, &mut notes);
            }
            for entry in &mut entries[first..] {
                entry.device = identity.clone();
            }
        }
        Err(e) => notes.push(format!("no D3D11 device: {e}")),
    }
    for codec in [Codec::H264, Codec::Hevc, Codec::Av1, Codec::Vp9] {
        encode_entry(&codec, &mut entries, &mut notes);
    }
    audio_entries(&mut entries);
    entries.extend(wic::entries());
    Probed {
        capabilities: Capabilities {
            backend: "windows".into(),
            entries,
        },
        notes,
    }
}

fn decode_entry(
    gpu: &crate::windows::d3d::Gpu,
    codec: &Codec,
    entries: &mut Vec<CodecCaps>,
    notes: &mut Vec<String>,
) {
    let Some(profiles) = decode_profiles(codec) else {
        return;
    };
    let mut depths = Vec::new();
    let mut largest = (0, 0);
    for (profile, depth) in [(profiles.eight, 8u8), (profiles.ten, 10u8)] {
        let Some(profile) = profile else { continue };
        let Some((nv12, p010)) = dxva_formats(&gpu.device, &profile) else {
            continue;
        };
        let format = if depth == 8 {
            DXGI_FORMAT_NV12
        } else {
            DXGI_FORMAT_P010
        };
        if !(if depth == 8 { nv12 } else { p010 }) {
            continue;
        }
        if let Some(size) = dxva_largest(&gpu.device, &profile, format) {
            depths.push(depth);
            largest = (largest.0.max(size.0), largest.1.max(size.1));
        }
    }
    if depths.is_empty() {
        notes.push(format!(
            "{codec} decode: the {} has no DXVA profile",
            gpu.name
        ));
        return;
    }
    match find_decoder(codec, gpu) {
        Ok(Some(mft)) => notes.push(format!(
            "{codec} decode: {} through DXVA on {} (enumerated as hardware: {})",
            mft.name, gpu.name, mft.flagged_hardware
        )),
        _ => {
            notes.push(format!(
                "{codec} decode: no D3D11 aware decoder MFT (software MFT present: {})",
                software_decoder_exists(codec)
            ));
            return;
        }
    }
    let mut caps = CodecCaps::new(
        Media::Video,
        Direction::Decode,
        codec.clone(),
        Implementation::Hardware,
    );
    caps.max_width = largest.0;
    caps.max_height = largest.1;
    caps.bit_depths = depths;
    caps.chroma_formats = vec![ChromaFormat::Yuv420];
    caps.low_latency = true;
    entries.push(caps);
}

fn encode_entry(codec: &Codec, entries: &mut Vec<CodecCaps>, notes: &mut Vec<String>) {
    let mut found = None;
    for candidate in hardware_encoders(codec) {
        let transform = match activate(&candidate.activate) {
            Ok(t) => t,
            Err(e) => {
                notes.push(format!(
                    "{codec} encode: {} did not activate: {e}",
                    candidate.name
                ));
                continue;
            }
        };
        let Some(size) = encoder_largest(codec, &transform) else {
            notes.push(format!(
                "{codec} encode: {} accepts no size",
                candidate.name
            ));
            continue;
        };
        let api: Option<ICodecAPI> = transform.cast().ok();
        let mut rate_control = Vec::new();
        let mut low_latency = false;
        if let Some(api) = &api {
            for mode in [
                RateControl::Cbr,
                RateControl::Vbr,
                RateControl::ConstantQuality,
            ] {
                let value = crate::windows::com::variant_u32(rate_control_value(mode));
                if unsafe { api.SetValue(&CODECAPI_AVEncCommonRateControlMode, &value) }.is_ok() {
                    rate_control.push(mode);
                }
            }
            low_latency = unsafe { api.IsSupported(&CODECAPI_AVLowLatencyMode) }.is_ok();
        }
        let mut depths = vec![8];
        if codec == &Codec::Hevc
            && encoder_largest_ten_bit(codec, &transform)
                .is_some_and(|(w, h)| w >= size.0 && h >= size.1)
        {
            depths.push(10);
        }
        found = Some((
            candidate.name.clone(),
            size,
            rate_control,
            low_latency,
            depths,
        ));
        let _ = unsafe { transform.GetAttributes() };
        break;
    }
    let Some((name, size, rate_control, low_latency, depths)) = found else {
        notes.push(format!("{codec} encode: no hardware encoder MFT"));
        return;
    };
    notes.push(format!("{codec} encode: {name}"));
    let mut caps = CodecCaps::new(
        Media::Video,
        Direction::Encode,
        codec.clone(),
        Implementation::Hardware,
    );
    caps.max_width = size.0;
    caps.max_height = size.1;
    caps.bit_depths = depths;
    caps.chroma_formats = vec![ChromaFormat::Yuv420];
    caps.rate_control = rate_control;
    caps.low_latency = low_latency;
    caps.max_temporal_layers = 1;
    entries.push(caps);
    let _ = video_subtype(codec);
}

fn audio_entries(entries: &mut Vec<CodecCaps>) {
    for direction in [Direction::Decode, Direction::Encode] {
        let category = match direction {
            Direction::Decode => MFT_CATEGORY_AUDIO_DECODER,
            Direction::Encode => MFT_CATEGORY_AUDIO_ENCODER,
        };
        let flags = windows::Win32::Media::MediaFoundation::MFT_ENUM_FLAG(
            MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_ASYNCMFT.0 | MFT_ENUM_FLAG_SORTANDFILTER.0,
        );
        let hardware = enumerate(
            category,
            windows::Win32::Media::MediaFoundation::MFT_ENUM_FLAG(
                MFT_ENUM_FLAG_HARDWARE.0 | MFT_ENUM_FLAG_SORTANDFILTER.0,
            ),
            None,
            None,
        )
        .map(|l| l.len())
        .unwrap_or(0);
        let (input, output) = match direction {
            Direction::Decode => (Some((MFMediaType_Audio, MFAudioFormat_AAC)), None),
            Direction::Encode => (None, Some((MFMediaType_Audio, MFAudioFormat_AAC))),
        };
        let Ok(list) = enumerate(category, flags, input, output) else {
            continue;
        };
        let implementation = if hardware > 0 {
            Implementation::Hardware
        } else {
            Implementation::NotHardware
        };
        for candidate in list {
            let _ = friendly_name(&candidate);
            let Ok(transform) = activate(&candidate) else {
                continue;
            };
            let mut rates = Vec::new();
            let mut max_channels = 0u16;
            if direction == Direction::Decode {
                let takes = |rate, channels| {
                    default_asc(rate, channels)
                        .and_then(|asc| decoder_input_type(rate, channels, &asc).ok())
                        .is_some_and(|ty| unsafe { transform.SetInputType(0, &ty, 0) }.is_ok())
                };
                rates.extend(SAMPLE_RATES.into_iter().filter(|rate| takes(*rate, 2)));
                max_channels = AAC_CHANNELS
                    .into_iter()
                    .rfind(|channels| rates.last().is_some_and(|rate| takes(*rate, *channels)))
                    .unwrap_or(0);
            }
            let listed = |index| match direction {
                Direction::Decode => None,
                Direction::Encode => unsafe { transform.GetOutputAvailableType(0, index) }.ok(),
            };
            for ty in (0..).map_while(listed) {
                let rate = unsafe { ty.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) }.unwrap_or(0);
                let ch = unsafe { ty.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) }.unwrap_or(0) as u16;
                if rate != 0 && !rates.contains(&rate) {
                    rates.push(rate);
                }
                max_channels = max_channels.max(ch);
            }
            rates.sort_unstable();
            if rates.is_empty() {
                continue;
            }
            let mut caps = CodecCaps::new(Media::Audio, direction, Codec::Aac, implementation);
            caps.sample_rates = rates;
            caps.max_channels = max_channels;
            entries.push(caps);
            break;
        }
    }
}
