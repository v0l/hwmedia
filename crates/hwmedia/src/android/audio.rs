use crate::{
    AudioData, AudioDecoderConfig, AudioEncoderConfig, Chunk, Codec as MediaCodec, Error, Layer,
    OutputFormat, SampleFormat, Samples, SideData,
};

use crate::android::engine::{Adapter, Piece, Split};
use crate::android::ffi::{Format, OutputInfo, FLAG_CONFIG};
use crate::android::formats::{
    aac_asc, interleave, mime, opus_head, opus_pre_skip_ns, pcm_from_i16, pcm_to_i16,
    OPUS_PREROLL_NS, PCM_16,
};

const OPUS_FRAME_US: i64 = 20_000;

fn head_of(side_data: &[SideData], codec: &MediaCodec) -> Option<Vec<u8>> {
    side_data.iter().find_map(|s| match (codec, s) {
        (MediaCodec::Aac, SideData::AudioSpecificConfig(b)) => Some(b.clone()),
        (MediaCodec::Opus | MediaCodec::Flac, SideData::Raw(b)) => Some(b.clone()),
        _ => None,
    })
}

pub(crate) fn decoder_format(config: &AudioDecoderConfig) -> crate::Result<Format> {
    let mime = mime(&config.codec)
        .ok_or_else(|| Error::unsupported(Layer::Backend, "codec has no MediaCodec type"))?;
    let mut f = Format::new()?;
    f.set_str("mime", mime);
    f.set_i32("sample-rate", config.sample_rate as i32);
    f.set_i32("channel-count", i32::from(config.channels));
    f.set_i32("pcm-encoding", PCM_16);
    let head = head_of(&config.side_data, &config.codec);
    match config.codec {
        MediaCodec::Aac => f.set_buffer(
            "csd-0",
            &head.unwrap_or_else(|| aac_asc(config.sample_rate, config.channels)),
        ),
        MediaCodec::Opus => {
            let head = head.unwrap_or_else(|| opus_head(config.sample_rate, config.channels));
            f.set_buffer("csd-0", &head);
            f.set_buffer("csd-1", &opus_pre_skip_ns(&head).to_le_bytes());
            f.set_buffer("csd-2", &OPUS_PREROLL_NS.to_le_bytes());
        }
        MediaCodec::Flac => {
            let head = head.ok_or_else(|| {
                Error::invalid_config("FLAC needs the stream header as raw side data")
            })?;
            f.set_buffer("csd-0", &head);
        }
        _ => {}
    }
    Ok(f)
}

pub(crate) struct AudioDecoderAdapter {
    sample_rate: u32,
    channels: u16,
    format: SampleFormat,
}

impl AudioDecoderAdapter {
    pub(crate) fn new(config: &AudioDecoderConfig) -> Self {
        Self {
            sample_rate: config.sample_rate,
            channels: config.channels,
            format: config.sample_format.unwrap_or(SampleFormat::F32Interleaved),
        }
    }
}

impl Adapter for AudioDecoderAdapter {
    type In = Chunk;
    type Out = AudioData;

    fn pieces(&mut self, input: Chunk) -> crate::Result<Vec<Piece>> {
        Ok(vec![Piece {
            data: input.data,
            pts_us: input.pts_us,
            flags: 0,
            key_request: false,
            split: None,
        }])
    }

    fn take_output(
        &mut self,
        data: &[u8],
        info: &OutputInfo,
        format: &Format,
    ) -> crate::Result<Option<AudioData>> {
        let rate = format
            .i32("sample-rate")
            .map_or(self.sample_rate, |r| r as u32);
        let channels = format
            .i32("channel-count")
            .map_or(self.channels, |c| c as u16);
        Ok(Some(AudioData {
            sample_rate: rate,
            channels,
            format: self.format,
            pts_us: info.pts_us,
            samples: pcm_from_i16(data, usize::from(channels), self.format),
        }))
    }

    fn format_event(&mut self, format: &Format) -> Option<OutputFormat> {
        Some(OutputFormat::Audio {
            sample_rate: format
                .i32("sample-rate")
                .map_or(self.sample_rate, |r| r as u32),
            channels: format
                .i32("channel-count")
                .map_or(self.channels, |c| c as u16),
        })
    }
}

pub(crate) fn encoder_format(config: &AudioEncoderConfig) -> crate::Result<Format> {
    let mime = mime(&config.codec)
        .ok_or_else(|| Error::unsupported(Layer::Backend, "codec has no MediaCodec type"))?;
    let mut f = Format::new()?;
    f.set_str("mime", mime);
    f.set_i32("sample-rate", config.sample_rate as i32);
    f.set_i32("channel-count", i32::from(config.channels));
    f.set_i32("bitrate", config.bitrate_bps.min(i32::MAX as u32) as i32);
    f.set_i32("pcm-encoding", PCM_16);
    if config.codec == MediaCodec::Aac {
        f.set_i32("aac-profile", 2);
    }
    Ok(f)
}

pub(crate) struct AudioEncoderAdapter {
    codec: MediaCodec,
    sample_rate: u32,
    channels: u16,
    head: Option<Vec<u8>>,
    first_pts: Option<i64>,
    emitted: i64,
}

impl AudioEncoderAdapter {
    pub(crate) fn new(config: &AudioEncoderConfig) -> Self {
        let head = match config.codec {
            MediaCodec::Aac => Some(aac_asc(config.sample_rate, config.channels)),
            MediaCodec::Opus => Some(opus_head(config.sample_rate, config.channels)),
            _ => None,
        };
        Self {
            codec: config.codec.clone(),
            sample_rate: config.sample_rate,
            channels: config.channels,
            head,
            first_pts: None,
            emitted: 0,
        }
    }
}

impl Adapter for AudioEncoderAdapter {
    type In = AudioData;
    type Out = Chunk;

    fn started(&mut self, _codec: &mut crate::android::ffi::Codec) {
        self.first_pts = None;
        self.emitted = 0;
    }

    fn pieces(&mut self, input: AudioData) -> crate::Result<Vec<Piece>> {
        if input.sample_rate != self.sample_rate || input.channels != self.channels {
            return Err(Error::invalid_config(
                "audio block differs from the encoder rate or channel count",
            ));
        }
        if self.first_pts.is_none() {
            self.first_pts = Some(input.pts_us);
        }
        let channels = usize::from(self.channels);
        let planar = matches!(
            input.format,
            SampleFormat::F32Planar | SampleFormat::I16Planar
        );
        let pcm = pcm_to_i16(&input.samples);
        let pcm = if planar {
            interleave(&pcm, channels)
        } else {
            pcm
        };
        let mut data = Vec::with_capacity(pcm.len() * 2);
        for s in pcm {
            data.extend_from_slice(&s.to_le_bytes());
        }
        let _ = Samples::I16(Vec::new());
        Ok(vec![Piece {
            data,
            pts_us: input.pts_us,
            flags: 0,
            key_request: false,
            split: Some(Split {
                align: channels * 2,
                rate: self.sample_rate,
            }),
        }])
    }

    fn take_output(
        &mut self,
        data: &[u8],
        info: &OutputInfo,
        _format: &Format,
    ) -> crate::Result<Option<Chunk>> {
        if info.flags & FLAG_CONFIG != 0 {
            if self.codec == MediaCodec::Aac {
                self.head = Some(data.to_vec());
            }
            return Ok(None);
        }
        let mut pts = info.pts_us;
        if self.codec == MediaCodec::Opus {
            let base = self.first_pts.unwrap_or(pts);
            pts = base + self.emitted * OPUS_FRAME_US;
            self.emitted += 1;
        }
        let mut chunk = Chunk::new(data.to_vec(), pts, true);
        if let Some(head) = &self.head {
            chunk.side_data.push(match self.codec {
                MediaCodec::Aac => SideData::AudioSpecificConfig(head.clone()),
                _ => SideData::Raw(head.clone()),
            });
        }
        Ok(Some(chunk))
    }
}
