use hwmedia_core::{Codec, Direction, SampleFormat};
use objc2_audio_toolbox::{kAudioDecoderComponentType, kAudioEncoderComponentType};
use objc2_core_audio_types::{
    kAudioFormatAppleLossless, kAudioFormatFlagIsPacked, kAudioFormatFlagIsSignedInteger,
    kAudioFormatFlagsNativeEndian, kAudioFormatFlagsNativeFloatPacked, kAudioFormatLinearPCM,
    kAudioFormatMPEG4AAC, kAudioFormatOpus, AudioClassDescription,
};

use super::converter::Asbd;

pub(crate) const AAC_FRAMES: u32 = 1024;
pub(crate) const ALAC_FRAMES: u32 = 4096;
pub(crate) const ALAC_16_BIT: u32 = 1;
pub(crate) const AAC_LC_OBJECT: u32 = 2;
pub(crate) const MANUFACTURER_HARDWARE: u32 = 0x61706877;
pub(crate) const MANUFACTURER_SOFTWARE: u32 = 0x6170706c;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    F32,
    I16,
}

impl Kind {
    pub(crate) fn of(format: SampleFormat) -> Self {
        match format {
            SampleFormat::F32Interleaved | SampleFormat::F32Planar => Kind::F32,
            SampleFormat::I16Interleaved | SampleFormat::I16Planar => Kind::I16,
        }
    }

    pub(crate) fn sample_bytes(self) -> u32 {
        match self {
            Kind::F32 => 4,
            Kind::I16 => 2,
        }
    }
}

pub(crate) fn format_id(codec: &Codec) -> Option<u32> {
    match codec {
        Codec::Aac => Some(kAudioFormatMPEG4AAC),
        Codec::Alac => Some(kAudioFormatAppleLossless),
        Codec::Opus => Some(kAudioFormatOpus),
        _ => None,
    }
}

pub(crate) fn component_type(direction: Direction) -> u32 {
    match direction {
        Direction::Decode => kAudioDecoderComponentType,
        Direction::Encode => kAudioEncoderComponentType,
    }
}

pub(crate) fn class_description(
    direction: Direction,
    format: u32,
    manufacturer: u32,
) -> AudioClassDescription {
    AudioClassDescription {
        mType: component_type(direction),
        mSubType: format,
        mManufacturer: manufacturer,
    }
}

pub(crate) fn pcm(rate: u32, channels: u32, kind: Kind) -> Asbd {
    let bytes = kind.sample_bytes();
    Asbd {
        mSampleRate: f64::from(rate),
        mFormatID: kAudioFormatLinearPCM,
        mFormatFlags: match kind {
            Kind::F32 => kAudioFormatFlagsNativeFloatPacked,
            Kind::I16 => {
                kAudioFormatFlagIsSignedInteger
                    | kAudioFormatFlagIsPacked
                    | kAudioFormatFlagsNativeEndian
            }
        },
        mBytesPerPacket: bytes * channels,
        mFramesPerPacket: 1,
        mBytesPerFrame: bytes * channels,
        mChannelsPerFrame: channels,
        mBitsPerChannel: bytes * 8,
        mReserved: 0,
    }
}

pub(crate) fn compressed(codec: &Codec, rate: u32, channels: u32) -> Option<Asbd> {
    let (format, flags, frames) = match codec {
        Codec::Aac => (kAudioFormatMPEG4AAC, AAC_LC_OBJECT, AAC_FRAMES),
        Codec::Alac => (kAudioFormatAppleLossless, ALAC_16_BIT, ALAC_FRAMES),
        Codec::Opus => (kAudioFormatOpus, 0, rate / 50),
        _ => return None,
    };
    Some(Asbd {
        mSampleRate: f64::from(rate),
        mFormatID: format,
        mFormatFlags: flags,
        mBytesPerPacket: 0,
        mFramesPerPacket: frames,
        mBytesPerFrame: 0,
        mChannelsPerFrame: channels,
        mBitsPerChannel: 0,
        mReserved: 0,
    })
}

const SAMPLE_RATE_TABLE: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

pub(crate) fn synthesized_asc(rate: u32, channels: u16) -> Option<Vec<u8>> {
    let index = SAMPLE_RATE_TABLE.iter().position(|r| *r == rate)? as u8;
    let layout = channels.min(7) as u8;
    Some(vec![
        ((AAC_LC_OBJECT as u8) << 3) | (index >> 1),
        ((index & 1) << 7) | (layout << 3),
    ])
}

pub(crate) fn synthesized_alac_config(rate: u32, channels: u16) -> Vec<u8> {
    let mut config = Vec::with_capacity(24);
    config.extend_from_slice(&ALAC_FRAMES.to_be_bytes());
    config.extend_from_slice(&[0, 16, 40, 10, 14, channels.min(255) as u8]);
    config.extend_from_slice(&255u16.to_be_bytes());
    config.extend_from_slice(&0u32.to_be_bytes());
    config.extend_from_slice(&0u32.to_be_bytes());
    config.extend_from_slice(&rate.to_be_bytes());
    config
}

pub(crate) fn us_for_frames(frames: i64, rate: u32) -> i64 {
    let rate = i128::from(rate.max(1));
    ((i128::from(frames) * 1_000_000 + rate / 2).div_euclid(rate)) as i64
}

pub(crate) fn frames_for_us(us: i64, rate: u32) -> i64 {
    ((i128::from(us) * i128::from(rate) + 500_000).div_euclid(1_000_000)) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asc_for_44100_stereo_is_the_known_two_bytes() {
        assert_eq!(synthesized_asc(44100, 2), Some(vec![0x12, 0x10]));
        assert_eq!(synthesized_asc(48000, 2), Some(vec![0x11, 0x90]));
        assert_eq!(synthesized_asc(12345, 2), None);
    }

    #[test]
    fn alac_config_has_the_fixed_length() {
        let config = synthesized_alac_config(44100, 2);
        assert_eq!(config.len(), 24);
        assert_eq!(&config[20..], &44100u32.to_be_bytes());
    }

    #[test]
    fn frame_and_microsecond_conversions_invert() {
        for frames in [-2112, -1, 0, 1, 1024, 480_000] {
            assert_eq!(frames_for_us(us_for_frames(frames, 44100), 44100), frames);
        }
        assert_eq!(us_for_frames(48000, 48000), 1_000_000);
    }
}
