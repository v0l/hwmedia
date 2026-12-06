use hwmedia_core::{
    AudioData, AudioEncoderConfig, Chunk, Codec, Error, Event, Layer, Result, SideData,
};
use objc2_audio_toolbox::{
    kAudioConverterApplicableEncodeBitRates, kAudioConverterEncodeBitRate, kAudioConverterPrimeInfo,
};
use objc2_core_audio_types::{AudioClassDescription, AudioValueRange};

use super::converter::{Converter, Feed, PacketDescription};
use super::cookie::{alac_config_from_cookie, asc_from_esds};
use super::formats::{self, Kind};
use super::pcm;
use super::pipe::{AudioInstance, Engine};

const MAX_PACKETS_PER_CALL: usize = 64;
const MAX_PACKET_BYTES: usize = 16384;

pub(crate) struct EncoderEngine {
    rate: u32,
    channels: u16,
    kind: Kind,
    converter: Converter,
    frames_per_packet: u32,
    leading_frames: i64,
    side_data: SideData,
    base_us: i64,
    fed_frames: i64,
    emitted_packets: i64,
    started: bool,
    buffer: Vec<u8>,
    descriptions: Vec<PacketDescription>,
}

fn clamp_bitrate(converter: &Converter, wanted: u32) -> u32 {
    let Ok(bytes) = converter.get_bytes(kAudioConverterApplicableEncodeBitRates) else {
        return wanted;
    };
    let size = std::mem::size_of::<AudioValueRange>();
    let ranges: Vec<AudioValueRange> = bytes
        .chunks_exact(size)
        .map(|chunk| unsafe { std::ptr::read_unaligned(chunk.as_ptr().cast::<AudioValueRange>()) })
        .collect();
    let target = f64::from(wanted);
    ranges
        .iter()
        .map(|r| target.clamp(r.mMinimum, r.mMaximum))
        .min_by(|a, b| (a - target).abs().total_cmp(&(b - target).abs()))
        .map_or(wanted, |v| v as u32)
}

fn make_converter(
    config: &AudioEncoderConfig,
    kind: Kind,
    class: AudioClassDescription,
) -> Result<Converter> {
    let destination = formats::compressed(
        &config.codec,
        config.sample_rate,
        u32::from(config.channels),
    )
    .ok_or_else(|| {
        Error::unsupported(
            Layer::Backend,
            format!("{} is not encodable here", config.codec),
        )
    })?;
    let source = formats::pcm(config.sample_rate, u32::from(config.channels), kind);
    let converter = Converter::new(&source, &destination, Some(class))?;
    if config.codec == Codec::Aac {
        let bitrate = clamp_bitrate(&converter, config.bitrate_bps);
        converter.set_u32(kAudioConverterEncodeBitRate, bitrate)?;
    }
    Ok(converter)
}

fn side_data_of(codec: &Codec, converter: &Converter, config: &AudioEncoderConfig) -> SideData {
    let cookie = converter.encoder_cookie().unwrap_or_default();
    match codec {
        Codec::Aac => SideData::AudioSpecificConfig(
            asc_from_esds(&cookie)
                .or_else(|| formats::synthesized_asc(config.sample_rate, config.channels))
                .unwrap_or_default(),
        ),
        _ => SideData::Raw(alac_config_from_cookie(&cookie).unwrap_or_else(|| {
            formats::synthesized_alac_config(config.sample_rate, config.channels)
        })),
    }
}

impl EncoderEngine {
    pub(crate) fn open(config: &AudioEncoderConfig, hardware: bool) -> Result<Self> {
        let id = formats::format_id(&config.codec).ok_or_else(|| {
            Error::unsupported(
                Layer::Backend,
                format!("{} is not encodable here", config.codec),
            )
        })?;
        if !matches!(config.codec, Codec::Aac | Codec::Alac) {
            return Err(Error::unsupported(
                Layer::Backend,
                format!(
                    "AudioToolbox encode here covers AAC and ALAC, not {}",
                    config.codec
                ),
            ));
        }
        let class = formats::class_description(
            hwmedia_core::Direction::Encode,
            id,
            if hardware {
                formats::MANUFACTURER_HARDWARE
            } else {
                formats::MANUFACTURER_SOFTWARE
            },
        );
        let kind = if config.codec == Codec::Alac {
            Kind::I16
        } else {
            Kind::F32
        };
        let converter = make_converter(config, kind, class)?;
        let frames_per_packet = if config.codec == Codec::Aac {
            formats::AAC_FRAMES
        } else {
            formats::ALAC_FRAMES
        };
        let leading_frames = leading_of(&converter);
        let side_data = side_data_of(&config.codec, &converter, config);
        Ok(Self {
            rate: config.sample_rate,
            channels: config.channels,
            kind,
            converter,
            frames_per_packet,
            leading_frames,
            side_data,
            base_us: 0,
            fed_frames: 0,
            emitted_packets: 0,
            started: false,
            buffer: vec![0; MAX_PACKET_BYTES * MAX_PACKETS_PER_CALL],
            descriptions: vec![
                PacketDescription {
                    mStartOffset: 0,
                    mVariableFramesInPacket: 0,
                    mDataByteSize: 0,
                };
                MAX_PACKETS_PER_CALL
            ],
        })
    }

    fn drain(&mut self, pcm_bytes: &[u8], end: bool) -> Result<Vec<Chunk>> {
        let frame_bytes = self.kind.sample_bytes() * u32::from(self.channels);
        let mut feed = Feed::pcm(pcm_bytes, u32::from(self.channels), frame_bytes, end);
        let mut chunks = Vec::new();
        loop {
            let produced = self.converter.fill(
                &mut feed,
                MAX_PACKETS_PER_CALL,
                &mut self.buffer,
                u32::from(self.channels),
                Some(&mut self.descriptions),
            )?;
            if produced.packets == 0 {
                break;
            }
            for index in 0..produced.packets {
                let description = self.descriptions[index];
                let start = description.mStartOffset as usize;
                let data = self.buffer[start..start + description.mDataByteSize as usize].to_vec();
                let first_frame = self.emitted_packets * i64::from(self.frames_per_packet);
                let pts = self.base_us
                    + formats::us_for_frames(first_frame - self.leading_frames, self.rate);
                let mut chunk = Chunk::new(data, pts, true);
                let valid = if end {
                    (self.fed_frames + self.leading_frames - first_frame)
                        .clamp(0, i64::from(self.frames_per_packet))
                } else {
                    i64::from(self.frames_per_packet)
                };
                chunk.duration_us = Some(formats::us_for_frames(valid, self.rate));
                chunk.side_data = vec![self.side_data.clone()];
                self.emitted_packets += 1;
                chunks.push(chunk);
            }
            if end && produced.packets < MAX_PACKETS_PER_CALL {
                break;
            }
        }
        Ok(chunks)
    }

    fn close_stream(&mut self) -> Result<Vec<Chunk>> {
        if !self.started {
            return Ok(Vec::new());
        }
        let chunks = self.drain(&[], true)?;
        self.converter.reset();
        self.started = false;
        self.fed_frames = 0;
        self.emitted_packets = 0;
        Ok(chunks)
    }
}

fn leading_of(converter: &Converter) -> i64 {
    converter
        .get_bytes(kAudioConverterPrimeInfo)
        .ok()
        .filter(|b| b.len() >= 8)
        .map_or(0, |b| {
            i64::from(u32::from_ne_bytes([b[0], b[1], b[2], b[3]]))
        })
}

impl Engine for EncoderEngine {
    type Input = AudioData;
    type Output = Chunk;

    fn process(&mut self, data: AudioData) -> Result<Vec<Event<Chunk>>> {
        let mut chunks = Vec::new();
        let expected = self.base_us + formats::us_for_frames(self.fed_frames, self.rate);
        let one_frame = formats::us_for_frames(1, self.rate).max(1);
        if self.started && (data.pts_us - expected).abs() > one_frame * 2 {
            chunks.extend(self.close_stream()?);
        }
        if !self.started {
            self.base_us = data.pts_us;
            self.started = true;
            self.leading_frames = leading_of(&self.converter);
        }
        let interleaved = pcm::interleaved_f32(&data);
        let bytes = match self.kind {
            Kind::F32 => pcm::bytes_of_f32(&interleaved),
            Kind::I16 => {
                let samples: Vec<i16> = match &data.samples {
                    hwmedia_core::Samples::I16(v) if !pcm::is_planar(data.format) => v.clone(),
                    _ => interleaved.iter().copied().map(pcm::f32_to_i16).collect(),
                };
                pcm::bytes_of_i16(&samples)
            }
        };
        self.fed_frames += (interleaved.len() / usize::from(self.channels)) as i64;
        chunks.extend(self.drain(&bytes, false)?);
        Ok(chunks.into_iter().map(Event::Output).collect())
    }

    fn finish(&mut self) -> Result<Vec<Event<Chunk>>> {
        Ok(self
            .close_stream()?
            .into_iter()
            .map(Event::Output)
            .collect())
    }

    fn reset(&mut self) {
        self.converter.reset();
        self.started = false;
        self.fed_frames = 0;
        self.emitted_packets = 0;
    }
}

pub(crate) type AtAudioEncoder = AudioInstance<EncoderEngine>;

pub(crate) fn open_encoder(config: AudioEncoderConfig, hardware: bool) -> Result<AtAudioEncoder> {
    let engine = EncoderEngine::open(&config, hardware)?;
    let channels = config.channels;
    let rate = config.sample_rate;
    Ok(AudioInstance::new(
        engine,
        Box::new(move |data: &AudioData| {
            if data.channels != channels || data.sample_rate != rate {
                Err(Error::invalid_config(
                    "audio data differs from the encoder rate or channel count",
                ))
            } else if data.frames() == 0 {
                Err(Error::invalid_config("audio data had no samples"))
            } else {
                Ok(())
            }
        }),
        "hwmedia-at-encode",
    ))
}
