use std::ffi::c_void;
use std::ptr::NonNull;

use hwmedia_core::{Capabilities, Codec, CodecCaps, Direction, Implementation, Media};
use objc2_audio_toolbox::{
    kAudioFormatProperty_Decoders, kAudioFormatProperty_Encoders, AudioFormatGetProperty,
    AudioFormatGetPropertyInfo,
};
use objc2_core_audio_types::AudioClassDescription;

use super::converter::Converter;
use super::formats::{self, Kind, MANUFACTURER_HARDWARE};

const CANDIDATE_RATES: [u32; 15] = [
    8000, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000, 64000, 88200, 96000, 7350,
    176400, 192000,
];
const MAX_CHANNELS: u16 = 8;

fn classes(direction: Direction, format: u32) -> Vec<AudioClassDescription> {
    let property = match direction {
        Direction::Decode => kAudioFormatProperty_Decoders,
        Direction::Encode => kAudioFormatProperty_Encoders,
    };
    let mut size = 0u32;
    let status = unsafe {
        AudioFormatGetPropertyInfo(
            property,
            4,
            (&format as *const u32).cast::<c_void>(),
            NonNull::from(&mut size),
        )
    };
    if status != 0 || size == 0 {
        return Vec::new();
    }
    let count = size as usize / std::mem::size_of::<AudioClassDescription>();
    let mut out = vec![
        AudioClassDescription {
            mType: 0,
            mSubType: 0,
            mManufacturer: 0
        };
        count
    ];
    let mut size = (count * std::mem::size_of::<AudioClassDescription>()) as u32;
    let status = unsafe {
        AudioFormatGetProperty(
            property,
            4,
            (&format as *const u32).cast::<c_void>(),
            &mut size,
            out.as_mut_ptr().cast(),
        )
    };
    if status != 0 {
        return Vec::new();
    }
    out.truncate(size as usize / std::mem::size_of::<AudioClassDescription>());
    out
}

fn trial(
    codec: &Codec,
    direction: Direction,
    class: AudioClassDescription,
    rate: u32,
    channels: u16,
) -> bool {
    let Some(compressed) = formats::compressed(codec, rate, u32::from(channels)) else {
        return false;
    };
    let kind = match codec {
        Codec::Alac => Kind::I16,
        _ => Kind::F32,
    };
    let pcm = formats::pcm(rate, u32::from(channels), kind);
    let (source, destination) = match direction {
        Direction::Decode => (compressed, pcm),
        Direction::Encode => (pcm, compressed),
    };
    Converter::new(&source, &destination, Some(class)).is_ok()
}

fn entry(
    codec: &Codec,
    direction: Direction,
    implementation: Implementation,
    classes: &[AudioClassDescription],
) -> Option<CodecCaps> {
    let mut rates: Vec<u32> = CANDIDATE_RATES
        .iter()
        .copied()
        .filter(|rate| {
            classes
                .iter()
                .any(|class| trial(codec, direction, *class, *rate, 2))
        })
        .collect();
    if rates.is_empty() {
        rates = CANDIDATE_RATES
            .iter()
            .copied()
            .filter(|rate| {
                classes
                    .iter()
                    .any(|class| trial(codec, direction, *class, *rate, 1))
            })
            .collect();
    }
    if rates.is_empty() {
        return None;
    }
    rates.sort_unstable();
    let rate = if rates.contains(&48000) {
        48000
    } else {
        rates[0]
    };
    let max_channels = (1..=MAX_CHANNELS)
        .filter(|channels| {
            classes
                .iter()
                .any(|class| trial(codec, direction, *class, rate, *channels))
        })
        .max()?;
    let mut caps = CodecCaps::new(Media::Audio, direction, codec.clone(), implementation);
    caps.sample_rates = rates;
    caps.max_channels = max_channels;
    Some(caps)
}

pub(crate) fn probe_into(caps: &mut Capabilities) {
    for codec in [Codec::Aac, Codec::Alac, Codec::Opus] {
        let Some(format) = formats::format_id(&codec) else {
            continue;
        };
        for direction in [Direction::Decode, Direction::Encode] {
            if codec == Codec::Opus && direction == Direction::Encode {
                continue;
            }
            let all = classes(direction, format);
            let (hardware, software): (Vec<_>, Vec<_>) = all
                .into_iter()
                .partition(|c| c.mManufacturer == MANUFACTURER_HARDWARE);
            if let Some(found) = entry(&codec, direction, Implementation::Hardware, &hardware) {
                caps.entries.push(found);
            }
            if let Some(found) = entry(&codec, direction, Implementation::NotHardware, &software) {
                caps.entries.push(found);
            }
        }
    }
}
