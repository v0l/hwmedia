use std::fmt;
use std::time::{Duration, Instant};

use crate::backend::Backend;
use crate::caps::{Capabilities, CodecCaps, Implementation, ProfileCaps};
use crate::codec::{Direction, Media, RateControl};
use crate::config::VideoEncoderConfig;
use crate::error::{Error, ErrorKind, Result};
use crate::frame::{FrameData, PixelFormat, Plane, VideoFrame};
use crate::instance::{Event, SubmitError, VideoEncoder, VideoEncoderInput};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RejectionKind {
    NotPresent,
    Unsupported,
    DriverRefuses,
    TooSlow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rejection {
    pub kind: RejectionKind,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EncoderLimits {
    pub min_width: u32,
    pub min_height: u32,
    pub max_width: u32,
    pub max_height: u32,
    pub max_short_side: u32,
    pub max_frame_rate: u32,
    pub profiles: Vec<ProfileCaps>,
    pub rate_control: Vec<RateControl>,
    pub low_latency: bool,
    pub max_instances: u32,
}

impl EncoderLimits {
    pub fn from_entry(entry: &CodecCaps) -> Self {
        Self {
            min_width: entry.min_width,
            min_height: entry.min_height,
            max_width: entry.max_width,
            max_height: entry.max_height,
            max_short_side: entry.max_short_side,
            max_frame_rate: entry.max_frame_rate,
            profiles: entry.profiles.clone(),
            rate_control: entry.rate_control.clone(),
            low_latency: entry.low_latency,
            max_instances: entry.max_instances,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EncodeThroughput {
    pub frames: u32,
    pub elapsed: Duration,
    pub fps: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EncodeProbe {
    pub frames: u32,
    pub budget: Duration,
}

impl EncodeProbe {
    pub fn for_config(config: &VideoEncoderConfig, budget: Duration) -> Self {
        let num = u64::from(config.frame_rate_num.max(1));
        let den = u64::from(config.frame_rate_den.max(1));
        let frames = num.div_ceil(den).max(1) as u32;
        Self { frames, budget }
    }
}

fn over_budget(probe: EncodeProbe, elapsed: Duration) -> Error {
    Error::resource_limit(format!(
        "did not finish {} frames within the {} ms budget the caller gave, took {} ms",
        probe.frames,
        probe.budget.as_millis(),
        elapsed.as_millis()
    ))
}

#[derive(Clone, Debug)]
pub struct EncoderCandidate {
    pub backend: String,
    pub provider: String,
    pub implementation: Option<Implementation>,
    pub limits: Option<EncoderLimits>,
    pub throughput: Option<EncodeThroughput>,
    pub rejection: Option<Rejection>,
}

impl EncoderCandidate {
    pub fn accepted(&self) -> bool {
        self.rejection.is_none()
    }

    pub fn rejected(
        backend: impl Into<String>,
        kind: RejectionKind,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            backend: backend.into(),
            provider: String::new(),
            implementation: None,
            limits: None,
            throughput: None,
            rejection: Some(Rejection {
                kind,
                reason: reason.into(),
            }),
        }
    }

    pub fn from_error(backend: impl Into<String>, error: &Error) -> Self {
        let kind = match error.kind {
            ErrorKind::NoHardware => RejectionKind::NotPresent,
            _ => RejectionKind::Unsupported,
        };
        Self::rejected(backend, kind, error.message.clone())
    }
}

impl fmt::Display for EncoderCandidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = if self.provider.is_empty() {
            &self.backend
        } else {
            &self.provider
        };
        match &self.rejection {
            None => {
                write!(f, "{name}: accepted")?;
                if let Some(t) = &self.throughput {
                    write!(f, ", {:.1} fps over {} frames", t.fps, t.frames)?;
                }
                Ok(())
            }
            Some(r) => write!(f, "{name}: rejected ({:?}): {}", r.kind, r.reason),
        }
    }
}

pub fn first_accepted(candidates: &[EncoderCandidate]) -> Option<&EncoderCandidate> {
    candidates.iter().find(|c| c.accepted())
}

pub fn explain(candidates: &[EncoderCandidate]) -> String {
    candidates
        .iter()
        .map(|c| c.to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn synthetic_frame(config: &VideoEncoderConfig, index: u32) -> VideoFrame {
    let width = config.width;
    let height = config.height;
    let w = width as usize;
    let h = height as usize;
    let shade = (index % 200) as u8;
    let luma = (0..w * h)
        .map(|i| ((i % w) as u8).wrapping_add(shade))
        .collect();
    let chroma = vec![128u8; w * h.div_ceil(2)];
    let (format, sample) = if config.bit_depth > 8 {
        (PixelFormat::P010, 2)
    } else {
        (PixelFormat::Nv12, 1)
    };
    let widen = |plane: Vec<u8>| -> Vec<u8> {
        if sample == 1 {
            plane
        } else {
            plane.into_iter().flat_map(|value| [0, value]).collect()
        }
    };
    let frame_us =
        i64::from(config.frame_rate_den) * 1_000_000 / i64::from(config.frame_rate_num.max(1));
    VideoFrame {
        width,
        height,
        pts_us: i64::from(index) * frame_us,
        duration_us: Some(frame_us),
        color: config.color,
        hdr: None,
        data: FrameData::Cpu {
            format,
            planes: vec![
                Plane {
                    data: widen(luma),
                    stride: w * sample,
                },
                Plane {
                    data: widen(chroma),
                    stride: w * sample,
                },
            ],
        },
    }
}

fn drain(encoder: &mut VideoEncoder, outputs: &mut u32) -> Result<bool> {
    let mut flushed = false;
    while let Some(event) = encoder.poll() {
        match event {
            Event::Output(_) => *outputs += 1,
            Event::Flushed(_) => flushed = true,
            Event::Error(e) => return Err(e),
            _ => {}
        }
    }
    Ok(flushed)
}

pub fn measure_encode(
    encoder: &mut VideoEncoder,
    config: &VideoEncoderConfig,
    probe: EncodeProbe,
) -> Result<EncodeThroughput> {
    let started = Instant::now();
    let mut outputs = 0u32;
    let mut synthesis = Duration::ZERO;
    let expired = |synthesis: Duration| started.elapsed().saturating_sub(synthesis) > probe.budget;
    for index in 0..probe.frames {
        let made = Instant::now();
        let frame = synthetic_frame(config, index);
        synthesis += made.elapsed();
        let mut input = VideoEncoderInput {
            frame,
            key_frame: index == 0,
        };
        loop {
            match encoder.submit(input) {
                Ok(()) => break,
                Err(SubmitError::Failed(error, _)) => return Err(error),
                Err(full) => {
                    input = full.into_input();
                    drain(encoder, &mut outputs)?;
                    if expired(synthesis) {
                        return Err(over_budget(
                            probe,
                            started.elapsed().saturating_sub(synthesis),
                        ));
                    }
                }
            }
        }
        drain(encoder, &mut outputs)?;
    }
    encoder.flush()?;
    while !drain(encoder, &mut outputs)? {
        if expired(synthesis) {
            return Err(over_budget(
                probe,
                started.elapsed().saturating_sub(synthesis),
            ));
        }
    }
    let elapsed = started
        .elapsed()
        .saturating_sub(synthesis)
        .max(Duration::from_nanos(1));
    Ok(EncodeThroughput {
        frames: outputs,
        elapsed,
        fps: f64::from(outputs) / elapsed.as_secs_f64(),
    })
}

pub fn probe_entries<B: Backend + ?Sized>(
    backend: &B,
    caps: &Capabilities,
    config: &VideoEncoderConfig,
    probe: Option<EncodeProbe>,
) -> Vec<EncoderCandidate> {
    let entries = caps.find(Media::Video, Direction::Encode, &config.codec);
    if entries.is_empty() {
        return vec![EncoderCandidate::rejected(
            caps.backend.clone(),
            RejectionKind::NotPresent,
            format!(
                "{} video encode is not offered by the {} backend",
                config.codec, caps.backend
            ),
        )];
    }
    entries
        .into_iter()
        .map(|entry| probe_entry(backend, caps, entry, config, probe))
        .collect()
}

fn probe_entry<B: Backend + ?Sized>(
    backend: &B,
    caps: &Capabilities,
    entry: &CodecCaps,
    config: &VideoEncoderConfig,
    probe: Option<EncodeProbe>,
) -> EncoderCandidate {
    let mut candidate = EncoderCandidate {
        backend: caps.backend.clone(),
        provider: entry.provider.clone(),
        implementation: Some(entry.implementation),
        limits: Some(EncoderLimits::from_entry(entry)),
        throughput: None,
        rejection: None,
    };
    let single = Capabilities {
        backend: caps.backend.clone(),
        entries: vec![entry.clone()],
    };
    if let Err(e) = single.check(Media::Video, Direction::Encode, config) {
        candidate.rejection = Some(Rejection {
            kind: RejectionKind::Unsupported,
            reason: e.message,
        });
        return candidate;
    }
    let Some(probe) = probe else {
        return candidate;
    };
    let mut encoder = match backend.open_video_encoder(config.clone()) {
        Ok(encoder) => encoder,
        Err(e) => {
            let kind = match e.kind {
                ErrorKind::NoHardware => RejectionKind::NotPresent,
                _ => RejectionKind::DriverRefuses,
            };
            candidate.rejection = Some(Rejection {
                kind,
                reason: e.message,
            });
            return candidate;
        }
    };
    let measured = measure_encode(encoder.as_mut(), config, probe);
    encoder.close();
    match measured {
        Err(e) => {
            let kind = match e.kind {
                ErrorKind::ResourceLimit => RejectionKind::TooSlow,
                _ => RejectionKind::DriverRefuses,
            };
            candidate.rejection = Some(Rejection {
                kind,
                reason: e.message,
            });
        }
        Ok(t) => {
            let wanted = f64::from(config.frame_rate_num) / f64::from(config.frame_rate_den);
            if t.fps < wanted {
                candidate.rejection = Some(Rejection {
                    kind: RejectionKind::TooSlow,
                    reason: format!(
                        "measured {:.1} fps at {}x{}, below the requested {:.1} fps",
                        t.fps, config.width, config.height, wanted
                    ),
                });
            }
            candidate.throughput = Some(t);
        }
    }
    candidate
}

#[cfg(test)]
mod depth_tests {
    use super::*;

    #[test]
    fn a_ten_bit_config_gets_p010_frames() {
        for (bit_depth, format, row) in [
            (0, PixelFormat::Nv12, 64),
            (8, PixelFormat::Nv12, 64),
            (10, PixelFormat::P010, 128),
        ] {
            let config = VideoEncoderConfig {
                width: 64,
                height: 32,
                frame_rate_num: 30,
                frame_rate_den: 1,
                bit_depth,
                ..Default::default()
            };
            let FrameData::Cpu {
                format: got,
                planes,
            } = synthetic_frame(&config, 1).data
            else {
                panic!("not a cpu frame");
            };
            assert_eq!(got, format, "{bit_depth} bit");
            assert_eq!((planes[0].stride, planes[0].data.len()), (row, row * 32));
            assert_eq!((planes[1].stride, planes[1].data.len()), (row, row * 16));
        }
    }
}
