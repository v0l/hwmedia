use hwmedia_core::{
    AudioData, AudioDecoderConfig, Chunk, Codec, Error, Event, Layer, OutputFormat, Result,
    SampleFormat, SideData,
};
use objc2_audio_toolbox::kAudioConverterDecompressionMagicCookie;

use super::converter::{Converter, Feed};
use super::cookie::{alac_config_from_cookie, alac_cookie_from_config, esds_from_asc};
use super::formats::{self, Kind};
use super::pcm;
use super::pipe::{AudioInstance, Engine};

const OUTPUT_FRAMES: usize = 8192;

pub(crate) struct DecoderEngine {
    codec: Codec,
    rate: u32,
    channels: u16,
    format: SampleFormat,
    class: objc2_core_audio_types::AudioClassDescription,
    converter: Converter,
    has_cookie: bool,
    announced: bool,
    buffer: Vec<u8>,
}

fn cookie_from(codec: &Codec, side_data: &[SideData]) -> Option<Vec<u8>> {
    match codec {
        Codec::Aac => side_data.iter().find_map(|s| match s {
            SideData::AudioSpecificConfig(asc) => Some(asc.clone()),
            _ => None,
        }),
        Codec::Alac => side_data.iter().find_map(|s| match s {
            SideData::Raw(raw) => alac_config_from_cookie(raw),
            _ => None,
        }),
        _ => None,
    }
}

fn build(
    codec: &Codec,
    rate: u32,
    channels: u16,
    class: objc2_core_audio_types::AudioClassDescription,
    kind: Kind,
    cookie: Option<Vec<u8>>,
) -> Result<Converter> {
    let source = formats::compressed(codec, rate, u32::from(channels)).ok_or_else(|| {
        Error::unsupported(Layer::Backend, format!("{codec} is not decodable here"))
    })?;
    let destination = formats::pcm(rate, u32::from(channels), kind);
    let converter = Converter::new(&source, &destination, Some(class))?;
    let cookie = cookie.or_else(|| match codec {
        Codec::Aac => formats::synthesized_asc(rate, channels),
        Codec::Alac => Some(formats::synthesized_alac_config(rate, channels)),
        _ => None,
    });
    if let Some(cookie) = cookie {
        match codec {
            Codec::Aac => {
                if converter
                    .set_decoder_cookie(&esds_from_asc(&cookie))
                    .is_err()
                {
                    converter.set_bytes(kAudioConverterDecompressionMagicCookie, &cookie)?;
                }
            }
            Codec::Alac => converter.set_decoder_cookie(&alac_cookie_from_config(&cookie))?,
            _ => {}
        }
    }
    Ok(converter)
}

impl DecoderEngine {
    fn open(config: &AudioDecoderConfig, hardware: bool) -> Result<Self> {
        let format = config.sample_format.unwrap_or(SampleFormat::F32Interleaved);
        let id = formats::format_id(&config.codec).ok_or_else(|| {
            Error::unsupported(
                Layer::Backend,
                format!("{} is not decodable here", config.codec),
            )
        })?;
        let class = formats::class_description(
            hwmedia_core::Direction::Decode,
            id,
            if hardware {
                formats::MANUFACTURER_HARDWARE
            } else {
                formats::MANUFACTURER_SOFTWARE
            },
        );
        let cookie = cookie_from(&config.codec, &config.side_data);
        let has_cookie = cookie.is_some();
        let converter = build(
            &config.codec,
            config.sample_rate,
            config.channels,
            class,
            Kind::of(format),
            cookie,
        )?;
        Ok(Self {
            codec: config.codec.clone(),
            rate: config.sample_rate,
            channels: config.channels,
            format,
            class,
            converter,
            has_cookie,
            announced: false,
            buffer: vec![
                0;
                OUTPUT_FRAMES
                    * Kind::of(format).sample_bytes() as usize
                    * usize::from(config.channels)
            ],
        })
    }

    fn decode(&mut self, data: &[u8]) -> Result<Vec<u8>> {
        let channels = u32::from(self.channels);
        let frame_bytes = (Kind::of(self.format).sample_bytes() * channels) as usize;
        let mut feed = Feed::packet(data);
        let mut out = Vec::new();
        loop {
            let produced =
                self.converter
                    .fill(&mut feed, OUTPUT_FRAMES, &mut self.buffer, channels, None)?;
            if produced.packets == 0 {
                break;
            }
            out.extend_from_slice(&self.buffer[..produced.packets * frame_bytes]);
        }
        Ok(out)
    }
}

impl Engine for DecoderEngine {
    type Input = Chunk;
    type Output = AudioData;

    fn process(&mut self, chunk: Chunk) -> Result<Vec<Event<AudioData>>> {
        if !self.has_cookie {
            if let Some(cookie) = cookie_from(&self.codec, &chunk.side_data) {
                self.converter = build(
                    &self.codec,
                    self.rate,
                    self.channels,
                    self.class,
                    Kind::of(self.format),
                    Some(cookie),
                )?;
                self.has_cookie = true;
            }
        }
        let mut bytes = self.decode(&chunk.data)?;
        let channels = usize::from(self.channels);
        let frame_bytes = Kind::of(self.format).sample_bytes() as usize * channels;
        let mut pts_us = chunk.pts_us;
        if let Some(duration) = chunk.duration_us {
            let wanted = formats::frames_for_us(duration, self.rate).max(0) as usize;
            if wanted * frame_bytes < bytes.len() {
                bytes.truncate(wanted * frame_bytes);
            } else if !self.announced && wanted * frame_bytes > bytes.len() && !bytes.is_empty() {
                let skipped = (wanted - bytes.len() / frame_bytes) as i64;
                pts_us += formats::us_for_frames(skipped, self.rate);
            }
        }
        let mut events = Vec::new();
        if bytes.is_empty() {
            return Ok(events);
        }
        if !self.announced {
            self.announced = true;
            events.push(Event::FormatChanged(OutputFormat::Audio {
                sample_rate: self.rate,
                channels: self.channels,
            }));
        }
        events.push(Event::Output(AudioData {
            sample_rate: self.rate,
            channels: self.channels,
            format: self.format,
            pts_us,
            samples: pcm::samples_from_bytes(&bytes, self.format, channels),
        }));
        Ok(events)
    }

    fn finish(&mut self) -> Result<Vec<Event<AudioData>>> {
        Ok(Vec::new())
    }

    fn reset(&mut self) {
        self.converter.reset();
        self.announced = false;
    }
}

pub(crate) type VtAudioDecoder = AudioInstance<DecoderEngine>;

pub(crate) fn open_decoder(config: AudioDecoderConfig, hardware: bool) -> Result<VtAudioDecoder> {
    let engine = DecoderEngine::open(&config, hardware)?;
    Ok(AudioInstance::new(
        engine,
        Box::new(|chunk: &Chunk| {
            if chunk.data.is_empty() {
                Err(Error::invalid_config("an audio chunk had no data"))
            } else {
                Ok(())
            }
        }),
        "hwmedia-at-decode",
    ))
}
