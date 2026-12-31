use crate::{
    AudioData, AudioDecoderConfig, AudioEncoderConfig, Chunk, Error, Event, SampleFormat, Samples,
    SideData,
};
use windows::core::GUID;
use windows::Win32::Media::MediaFoundation::{
    IMFMediaType, IMFSample, MFAudioFormat_AAC, MFAudioFormat_PCM, MFMediaType_Audio,
    MFT_CATEGORY_AUDIO_DECODER, MFT_CATEGORY_AUDIO_ENCODER, MFT_ENUM_FLAG,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_SUBTYPE, MF_MT_USER_DATA,
};

use crate::windows::com::os;
use crate::windows::drive::{unsupported, Step};
use crate::windows::mft::{activate, audio_type, enumerate, Activated};
use crate::windows::mftrun::Transform;
use crate::windows::samples::{make_sample, sample_bytes};

const AAC_FRAME: i64 = 1024;
const HEAAC_INFO_LEN: usize = 12;

fn sample_rate_index(rate: u32) -> Option<u16> {
    [
        96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
    ]
    .iter()
    .position(|r| *r == rate)
    .map(|i| i as u16)
}

pub(crate) fn default_asc(rate: u32, channels: u16) -> Option<Vec<u8>> {
    let sfi = sample_rate_index(rate)?;
    let layout = match channels {
        1..=6 => channels,
        8 => 7,
        _ => return None,
    };
    let value: u16 = (2 << 11) | (sfi << 7) | (layout << 3);
    Some(value.to_be_bytes().to_vec())
}

fn first_transform(
    category: GUID,
    input: Option<GUID>,
    output: Option<GUID>,
) -> Result<Activated, Error> {
    let flags = MFT_ENUM_FLAG(MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_SORTANDFILTER.0);
    let list = enumerate(
        category,
        flags,
        input.map(|s| (MFMediaType_Audio, s)),
        output.map(|s| (MFMediaType_Audio, s)),
    )?;
    let mut last = Error::no_hardware("no AAC transform");
    for candidate in list {
        match activate(&candidate) {
            Ok(t) => return Ok(t),
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn to_i16(data: &AudioData) -> Vec<i16> {
    let interleaved: Vec<i16> = match &data.samples {
        Samples::I16(v) => v.clone(),
        Samples::F32(v) => v
            .iter()
            .map(|s| (s.clamp(-1.0, 1.0) * 32767.0).round() as i16)
            .collect(),
    };
    let planar = matches!(
        data.format,
        SampleFormat::F32Planar | SampleFormat::I16Planar
    );
    if !planar {
        return interleaved;
    }
    let channels = usize::from(data.channels.max(1));
    let frames = interleaved.len() / channels;
    let mut out = vec![0i16; interleaved.len()];
    for c in 0..channels {
        for f in 0..frames {
            out[f * channels + c] = interleaved[c * frames + f];
        }
    }
    out
}

pub(crate) struct AacEncodeStep {
    transform: Transform,
    sample_rate: u32,
    channels: u16,
    asc: Vec<u8>,
    base_pts: Option<i64>,
    frames_out: i64,
    pending: Vec<u8>,
}

unsafe impl Send for AacEncodeStep {}

impl AacEncodeStep {
    pub(crate) fn open(config: &AudioEncoderConfig) -> Result<Self, Error> {
        let t = first_transform(MFT_CATEGORY_AUDIO_ENCODER, None, Some(MFAudioFormat_AAC))?;
        let wanted_bytes = config.bitrate_bps / 8;
        let mut best: Option<(u32, IMFMediaType)> = None;
        let mut index = 0;
        while let Ok(ty) = unsafe { t.GetOutputAvailableType(0, index) } {
            index += 1;
            let rate = unsafe { ty.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) }.unwrap_or(0);
            let ch = unsafe { ty.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) }.unwrap_or(0);
            if rate != config.sample_rate || ch != u32::from(config.channels) {
                continue;
            }
            let bytes = unsafe { ty.GetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND) }.unwrap_or(0);
            let distance = bytes.abs_diff(wanted_bytes);
            if best.as_ref().is_none_or(|(d, _)| distance < *d) {
                best = Some((distance, ty));
            }
        }
        let (_, output) = best.ok_or_else(|| {
            unsupported(format!(
                "the AAC encoder has no {} Hz {} channel output",
                config.sample_rate, config.channels
            ))
        })?;
        unsafe { t.SetOutputType(0, &output, 0) }.map_err(|e| os("SetOutputType", e))?;
        let input = audio_type(&MFAudioFormat_PCM, config.sample_rate, config.channels, 0)?;
        unsafe { t.SetInputType(0, &input, 0) }.map_err(|e| os("SetInputType", e))?;
        let current =
            unsafe { t.GetOutputCurrentType(0) }.map_err(|e| os("GetOutputCurrentType", e))?;
        let asc = user_data_asc(&current)
            .or_else(|| default_asc(config.sample_rate, config.channels))
            .unwrap_or_default();
        let mut transform = Transform::new(t, false)?;
        transform.start()?;
        Ok(Self {
            transform,
            sample_rate: config.sample_rate,
            channels: config.channels,
            asc,
            base_pts: None,
            frames_out: 0,
            pending: Vec::new(),
        })
    }

    fn pts_of(&self, frames: i64) -> i64 {
        self.base_pts.unwrap_or(0) + frames * 1_000_000 / i64::from(self.sample_rate)
    }

    fn emit(&mut self, samples: Vec<IMFSample>, out: &mut Vec<Event<Chunk>>) -> Result<(), Error> {
        for sample in samples {
            let data = sample_bytes(&sample)?;
            let mut chunk = Chunk::new(data, self.pts_of(self.frames_out * AAC_FRAME), true);
            chunk.duration_us = Some(AAC_FRAME * 1_000_000 / i64::from(self.sample_rate));
            chunk.side_data = vec![SideData::AudioSpecificConfig(self.asc.clone())];
            self.frames_out += 1;
            out.push(Event::Output(chunk));
        }
        Ok(())
    }
}

pub(crate) fn decoder_input_type(
    rate: u32,
    channels: u16,
    asc: &[u8],
) -> Result<IMFMediaType, Error> {
    let input = audio_type(&MFAudioFormat_AAC, rate, channels, 0)?;
    let mut user = vec![0u8; HEAAC_INFO_LEN];
    user.extend_from_slice(asc);
    unsafe { input.SetBlob(&MF_MT_USER_DATA, &user) }.map_err(|e| os("user data", e))?;
    Ok(input)
}

fn user_data_asc(ty: &IMFMediaType) -> Option<Vec<u8>> {
    let size = unsafe { ty.GetBlobSize(&MF_MT_USER_DATA) }.ok()? as usize;
    if size <= HEAAC_INFO_LEN {
        return None;
    }
    let mut blob = vec![0u8; size];
    unsafe { ty.GetBlob(&MF_MT_USER_DATA, &mut blob, None) }.ok()?;
    Some(blob[HEAAC_INFO_LEN..].to_vec())
}

impl Step<AudioData, Chunk> for AacEncodeStep {
    fn process(&mut self, input: AudioData, out: &mut Vec<Event<Chunk>>) -> Result<(), Error> {
        if input.sample_rate != self.sample_rate || input.channels != self.channels {
            return Err(Error::invalid_config(
                "audio format differs from the encoder",
            ));
        }
        if self.base_pts.is_none() {
            self.base_pts = Some(input.pts_us);
        }
        let pcm = to_i16(&input);
        for s in &pcm {
            self.pending.extend_from_slice(&s.to_le_bytes());
        }
        let sample = make_sample(&self.pending, 0, 0)?;
        self.pending.clear();
        let mut samples = Vec::new();
        let pushed = self.transform.push(&sample, &mut samples);
        self.emit(samples, out)?;
        pushed?;
        let mut more = Vec::new();
        self.transform.collect(&mut more)?;
        self.emit(more, out)
    }

    fn drain(&mut self, out: &mut Vec<Event<Chunk>>) -> Result<(), Error> {
        let mut samples = Vec::new();
        self.transform.drain(&mut samples)?;
        self.emit(samples, out)
    }

    fn reset(&mut self) -> Result<(), Error> {
        self.transform.flush()?;
        self.base_pts = None;
        self.frames_out = 0;
        self.pending.clear();
        Ok(())
    }
}

pub(crate) struct AacDecodeStep {
    transform: Transform,
    sample_rate: u32,
    channels: u16,
    base_pts: Option<i64>,
    frames_out: i64,
    float_output: bool,
}

unsafe impl Send for AacDecodeStep {}

impl AacDecodeStep {
    pub(crate) fn open(config: &AudioDecoderConfig) -> Result<Self, Error> {
        let float_output = match config.sample_format {
            None | Some(SampleFormat::I16Interleaved) => false,
            Some(SampleFormat::F32Interleaved) => true,
            Some(other) => {
                return Err(unsupported(format!(
                    "AAC decode gives interleaved i16 or f32, not {other:?}"
                )))
            }
        };
        let t = first_transform(MFT_CATEGORY_AUDIO_DECODER, Some(MFAudioFormat_AAC), None)?;
        let asc = config
            .side_data
            .iter()
            .find_map(|s| match s {
                SideData::AudioSpecificConfig(a) => Some(a.clone()),
                _ => None,
            })
            .or_else(|| default_asc(config.sample_rate, config.channels))
            .ok_or_else(|| {
                Error::invalid_config("no AudioSpecificConfig and no known sample rate")
            })?;
        let input = decoder_input_type(config.sample_rate, config.channels, &asc)?;
        unsafe { t.SetInputType(0, &input, 0) }.map_err(|e| os("SetInputType", e))?;
        let mut me = Self {
            transform: Transform::new(t, false)?,
            sample_rate: config.sample_rate,
            channels: config.channels,
            base_pts: None,
            frames_out: 0,
            float_output,
        };
        me.choose_output_type()?;
        me.transform.start()?;
        Ok(me)
    }

    fn choose_output_type(&mut self) -> Result<(), Error> {
        let t = &self.transform.t;
        let mut index = 0;
        let ty = loop {
            let ty = unsafe { t.GetOutputAvailableType(0, index) }
                .map_err(|_| unsupported("the AAC decoder offers no 16 bit PCM output"))?;
            index += 1;
            if unsafe { ty.GetGUID(&MF_MT_SUBTYPE) }.ok() == Some(MFAudioFormat_PCM) {
                break ty;
            }
        };
        unsafe { t.SetOutputType(0, &ty, 0) }.map_err(|e| os("SetOutputType", e))?;
        let number = |key| unsafe { ty.GetUINT32(key) }.ok().filter(|v| *v != 0);
        if let Some(rate) = number(&MF_MT_AUDIO_SAMPLES_PER_SECOND) {
            self.sample_rate = rate;
        }
        if let Some(channels) = number(&MF_MT_AUDIO_NUM_CHANNELS) {
            self.channels = channels as u16;
        }
        self.transform.refresh_stream_info()
    }

    fn pull(&mut self, out: &mut Vec<Event<AudioData>>) -> Result<(), Error> {
        loop {
            let mut samples = Vec::new();
            let changed = self.transform.collect(&mut samples)?;
            self.emit(samples, out)?;
            if !changed {
                return Ok(());
            }
            self.choose_output_type()?;
        }
    }

    fn emit(
        &mut self,
        samples: Vec<IMFSample>,
        out: &mut Vec<Event<AudioData>>,
    ) -> Result<(), Error> {
        for sample in samples {
            let bytes = sample_bytes(&sample)?;
            let pcm: Vec<i16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| i16::from_le_bytes(*b))
                .collect();
            let frames = (pcm.len() / usize::from(self.channels.max(1))) as i64;
            let pts = self.base_pts.unwrap_or(0)
                + self.frames_out * 1_000_000 / i64::from(self.sample_rate);
            self.frames_out += frames;
            out.push(Event::Output(AudioData {
                sample_rate: self.sample_rate,
                channels: self.channels,
                format: if self.float_output {
                    SampleFormat::F32Interleaved
                } else {
                    SampleFormat::I16Interleaved
                },
                pts_us: pts,
                samples: if self.float_output {
                    Samples::F32(pcm.iter().map(|s| f32::from(*s) / 32768.0).collect())
                } else {
                    Samples::I16(pcm)
                },
            }));
        }
        Ok(())
    }
}

impl Step<Chunk, AudioData> for AacDecodeStep {
    fn process(&mut self, input: Chunk, out: &mut Vec<Event<AudioData>>) -> Result<(), Error> {
        if self.base_pts.is_none() {
            self.base_pts = Some(input.pts_us);
        }
        let sample = make_sample(&input.data, input.pts_us.saturating_mul(10), 0)?;
        let mut samples = Vec::new();
        let pushed = self.transform.push(&sample, &mut samples);
        self.emit(samples, out)?;
        pushed?;
        self.pull(out)
    }

    fn drain(&mut self, out: &mut Vec<Event<AudioData>>) -> Result<(), Error> {
        loop {
            let mut samples = Vec::new();
            let changed = self.transform.drain(&mut samples)?;
            self.emit(samples, out)?;
            if !changed {
                return Ok(());
            }
            self.choose_output_type()?;
        }
    }

    fn reset(&mut self) -> Result<(), Error> {
        self.transform.flush()?;
        self.base_pts = None;
        self.frames_out = 0;
        Ok(())
    }
}
