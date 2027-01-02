use crate::{
    Chunk, Codec, Error, ErrorKind, Event, FrameData, Packaging, PixelFormat, RateControl,
    SideData, VideoEncoderConfig, VideoEncoderInput,
};
use windows::core::Interface;
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonQuality,
    CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVDefaultBPictureCount,
    CODECAPI_AVEncMPVGOPSize, CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode,
    ICodecAPI, IMFSample, MFCreateMemoryBuffer, MFCreateSample, MF_E_UNSUPPORTED_D3D_TYPE,
};

use crate::windows::codec_api::{rate_control_value, set_u32, try_u32};
use crate::windows::com::os;
use crate::windows::drive::{unsupported, Step};
use crate::windows::mfprobe::{
    encoder_input_subtype, encoder_largest, encoder_output_type, encoder_takes, hardware_encoders,
    unlock_async,
};
use crate::windows::mft::{activate, video_type, wait_for_retired};
use crate::windows::mftrun::Transform;
use crate::windows::samples::{is_clean_point, sample_bytes, sample_duration_us, sample_time_us};

const DEFAULT_GOP: u32 = 60;
const TARGET_QUALITY: u32 = 70;
const SIZE_REFUSAL_SIGHTINGS: usize = 4;

fn refuses_only_the_size(
    mut takes: impl FnMut((u32, u32)) -> bool,
    asked: (u32, u32),
    largest: (u32, u32),
) -> bool {
    (0..SIZE_REFUSAL_SIGHTINGS).all(|_| !takes(asked) && takes(largest))
}

pub(crate) struct VideoEncodeStep {
    transform: Transform,
    api: Option<ICodecAPI>,
    width: u32,
    height: u32,
    bit_depth: u8,
    packaging: Packaging,
    parameter_sets: Vec<Vec<u8>>,
    family: crate::windows::nal::Family,
    frame_duration_100ns: i64,
}

unsafe impl Send for VideoEncodeStep {}

impl VideoEncodeStep {
    pub(crate) fn open(config: &VideoEncoderConfig) -> Result<Self, Error> {
        if !matches!(config.codec, Codec::H264 | Codec::Hevc) {
            return Err(unsupported("only H.264 and HEVC are encoded"));
        }
        if config.bit_depth > 8 && config.codec != Codec::Hevc {
            return Err(unsupported("only HEVC encodes above 8 bit"));
        }
        let opened = match Self::try_open(config) {
            Err(e) if e.kind != ErrorKind::Unsupported && wait_for_retired() => {
                Self::try_open(config)
            }
            opened => opened,
        };
        opened.map_err(|e| match e.kind {
            ErrorKind::Platform(code) if code == i64::from(MF_E_UNSUPPORTED_D3D_TYPE.0) => {
                Self::size_or_limit_refusal(config, e)
            }
            _ => e,
        })
    }

    fn try_open(config: &VideoEncoderConfig) -> Result<Self, Error> {
        let mut last = Error::no_hardware(format!("no hardware {} encoder", config.codec));
        for candidate in hardware_encoders(&config.codec) {
            let transform = match activate(&candidate.activate) {
                Ok(t) => t,
                Err(e) => {
                    last = e;
                    continue;
                }
            };
            match Self::configure(config, transform) {
                Ok(me) => return Ok(me),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    fn size_or_limit_refusal(config: &VideoEncoderConfig, cause: Error) -> Error {
        let asked = (config.width, config.height);
        let fresh = || {
            hardware_encoders(&config.codec)
                .iter()
                .find_map(|candidate| activate(&candidate.activate).ok())
        };
        let fresh_takes = |size| fresh().is_some_and(|t| encoder_takes(&config.codec, &t, size));
        let only_other_size = fresh()
            .and_then(|t| encoder_largest(&config.codec, &t))
            .filter(|&largest| refuses_only_the_size(fresh_takes, asked, largest));
        match only_other_size {
            Some((w, h)) => unsupported(format!(
                "the {} encoder takes {w}x{h} but not {}x{}: {cause}",
                config.codec, config.width, config.height
            )),
            None => Error::resource_limit(format!(
                "the driver has no free {} encoder session: {cause}",
                config.codec
            )),
        }
    }

    fn configure(
        config: &VideoEncoderConfig,
        transform: crate::windows::mft::Activated,
    ) -> Result<Self, Error> {
        let asynchronous = unlock_async(&transform);
        let fps = (config.frame_rate_num, config.frame_rate_den);
        let output = encoder_output_type(
            &config.codec,
            config.width,
            config.height,
            fps,
            config.bitrate_bps,
            config.bit_depth,
        )
        .ok_or_else(|| unsupported("codec"))?;
        let api: Option<ICodecAPI> = transform.cast().ok();
        if let Some(api) = &api {
            set_u32(
                api,
                &CODECAPI_AVEncCommonRateControlMode,
                rate_control_value(config.rate_control),
            )?;
            match config.rate_control {
                RateControl::ConstantQuality => {
                    let _ = try_u32(api, &CODECAPI_AVEncCommonQuality, TARGET_QUALITY);
                }
                _ => {
                    set_u32(api, &CODECAPI_AVEncCommonMeanBitRate, config.bitrate_bps)?;
                }
            }
        }
        unsafe { transform.SetOutputType(0, &output, 0) }.map_err(|e| os("SetOutputType", e))?;
        if let Some(api) = &api {
            let gop = config.key_interval.unwrap_or(DEFAULT_GOP);
            let _ = try_u32(api, &CODECAPI_AVEncMPVGOPSize, gop);
            let _ = try_u32(api, &CODECAPI_AVEncMPVDefaultBPictureCount, 0);
            if config.low_latency {
                let _ = try_u32(api, &CODECAPI_AVLowLatencyMode, 1);
            }
        }
        let input = video_type(
            encoder_input_subtype(config.bit_depth),
            config.width,
            config.height,
            fps,
            0,
        )?;
        unsafe { transform.SetInputType(0, &input, 0) }.map_err(|e| os("SetInputType", e))?;
        let mut transform = Transform::new(transform, asynchronous)?;
        transform.start()?;
        let frame_duration_100ns =
            10_000_000 * i64::from(config.frame_rate_den) / i64::from(config.frame_rate_num.max(1));
        Ok(Self {
            transform,
            api,
            width: config.width,
            height: config.height,
            bit_depth: if config.bit_depth == 0 {
                8
            } else {
                config.bit_depth
            },
            packaging: config.packaging,
            parameter_sets: Vec::new(),
            family: if config.codec == Codec::Hevc {
                crate::windows::nal::Family::Hevc
            } else {
                crate::windows::nal::Family::H264
            },
            frame_duration_100ns,
        })
    }

    fn cpu_sample(&self, input: &VideoEncoderInput) -> Result<IMFSample, Error> {
        let FrameData::Cpu { format, planes } = &input.frame.data else {
            return Err(unsupported(
                "native frames are not accepted by this encoder",
            ));
        };
        let bytes = if self.bit_depth > 8 { 2usize } else { 1 };
        let wanted = if self.bit_depth > 8 {
            PixelFormat::P010
        } else {
            PixelFormat::Nv12
        };
        if *format != wanted {
            return Err(unsupported(format!(
                "encoder wants {wanted:?} frames, got {format:?}"
            )));
        }
        let (w, h) = (self.width as usize, self.height as usize);
        let row = w * bytes;
        let chroma_rows = h.div_ceil(2);
        let (luma, luma_stride, chroma, chroma_stride) = match planes.as_slice() {
            [single] => {
                let luma_len = single.stride * h;
                let total = luma_len + single.stride * chroma_rows;
                if single.stride < row || single.data.len() < total {
                    return Err(Error::invalid_config("frame planes are too small"));
                }
                (
                    &single.data[..luma_len],
                    single.stride,
                    &single.data[luma_len..total],
                    single.stride,
                )
            }
            [l, c] => {
                if l.stride < row
                    || c.stride < row
                    || l.data.len() < l.stride * h
                    || c.data.len() < c.stride * chroma_rows
                {
                    return Err(Error::invalid_config("frame planes are too small"));
                }
                (&l.data[..], l.stride, &c.data[..], c.stride)
            }
            _ => {
                return Err(Error::invalid_config(
                    "Nv12 and P010 frames carry one or two planes",
                ))
            }
        };
        let total = row * (h + chroma_rows);
        unsafe {
            let buffer =
                MFCreateMemoryBuffer(total as u32).map_err(|e| os("MFCreateMemoryBuffer", e))?;
            let mut target = std::ptr::null_mut();
            buffer
                .Lock(&mut target, None, None)
                .map_err(|e| os("buffer Lock", e))?;
            for y in 0..h {
                std::ptr::copy_nonoverlapping(
                    luma.as_ptr().add(y * luma_stride),
                    target.add(y * row),
                    row,
                );
            }
            for y in 0..chroma_rows {
                std::ptr::copy_nonoverlapping(
                    chroma.as_ptr().add(y * chroma_stride),
                    target.add((h + y) * row),
                    row,
                );
            }
            buffer.Unlock().map_err(|e| os("buffer Unlock", e))?;
            buffer
                .SetCurrentLength(total as u32)
                .map_err(|e| os("SetCurrentLength", e))?;
            let sample = MFCreateSample().map_err(|e| os("MFCreateSample", e))?;
            sample.AddBuffer(&buffer).map_err(|e| os("AddBuffer", e))?;
            sample
                .SetSampleTime(input.frame.pts_us.saturating_mul(10))
                .map_err(|e| os("SetSampleTime", e))?;
            let duration = input
                .frame
                .duration_us
                .map(|d| d.saturating_mul(10))
                .unwrap_or(self.frame_duration_100ns);
            sample
                .SetSampleDuration(duration)
                .map_err(|e| os("SetSampleDuration", e))?;
            Ok(sample)
        }
    }

    fn chunk_of(&mut self, sample: &IMFSample) -> Result<Chunk, Error> {
        let bytes = sample_bytes(sample)?;
        let data = match self.packaging {
            Packaging::AnnexB => bytes,
            Packaging::LengthPrefixed => crate::windows::nal::annex_b_to_length_prefixed(&bytes),
        };
        let key = is_clean_point(sample);
        let mut chunk = Chunk::new(data, sample_time_us(sample), key);
        chunk.duration_us = sample_duration_us(sample);
        if key {
            let sets = crate::windows::nal::parameter_sets(self.family, &sample_bytes(sample)?);
            if !sets.is_empty() {
                self.parameter_sets = sets;
            }
        }
        if !self.parameter_sets.is_empty() {
            chunk.side_data = vec![SideData::ParameterSets(self.parameter_sets.clone())];
        }
        Ok(chunk)
    }

    fn emit(&mut self, samples: Vec<IMFSample>, out: &mut Vec<Event<Chunk>>) -> Result<(), Error> {
        for sample in samples {
            let chunk = self.chunk_of(&sample)?;
            out.push(Event::Output(chunk));
        }
        Ok(())
    }
}

impl Step<VideoEncoderInput, Chunk> for VideoEncodeStep {
    fn process(
        &mut self,
        input: VideoEncoderInput,
        out: &mut Vec<Event<Chunk>>,
    ) -> Result<(), Error> {
        let sample = self.cpu_sample(&input)?;
        if input.key_frame {
            if let Some(api) = &self.api {
                let _ = try_u32(api, &CODECAPI_AVEncVideoForceKeyFrame, 1);
            }
        }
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
        if let Some(api) = &self.api {
            let _ = try_u32(api, &CODECAPI_AVEncVideoForceKeyFrame, 1);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASKED: (u32, u32) = (640, 360);
    const LARGEST: (u32, u32) = (4096, 4096);

    #[test]
    fn a_session_freed_between_two_checks_is_not_a_size_refusal() {
        let mut answers = [false, true, true].into_iter();
        let takes = |_| answers.next().unwrap_or(true);
        assert!(!refuses_only_the_size(takes, ASKED, LARGEST));
    }

    #[test]
    fn a_full_driver_is_not_a_size_refusal() {
        assert!(!refuses_only_the_size(|_| false, ASKED, LARGEST));
    }

    #[test]
    fn a_size_that_never_opens_beside_one_that_does_is_a_size_refusal() {
        assert!(refuses_only_the_size(
            |size| size == LARGEST,
            ASKED,
            LARGEST
        ));
    }
}
