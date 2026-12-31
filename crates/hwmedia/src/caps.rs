use std::fmt::Write;

use crate::codec::{ChromaFormat, Codec, Direction, Media, RateControl};
use crate::config::ConfigInfo;
use crate::device::DeviceIdentity;
use crate::error::{Error, Layer, Result};
use crate::frame::NativeKind;
use crate::present::OutputModes;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Implementation {
    Hardware,
    NotHardware,
    Unverified,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HdrFormat {
    Hdr10,
    Hdr10Plus,
    DolbyVision,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProfileCaps {
    pub profile: u32,
    pub max_level: u32,
}

#[derive(Clone, Debug)]
pub struct CodecCaps {
    pub media: Media,
    pub direction: Direction,
    pub codec: Codec,
    pub implementation: Implementation,
    pub provider: String,
    pub min_width: u32,
    pub min_height: u32,
    pub max_width: u32,
    pub max_height: u32,
    pub max_short_side: u32,
    pub max_frame_rate: u32,
    pub profiles: Vec<ProfileCaps>,
    pub bit_depths: Vec<u8>,
    pub chroma_formats: Vec<ChromaFormat>,
    pub max_instances: u32,
    pub low_latency: bool,
    pub rate_control: Vec<RateControl>,
    pub max_temporal_layers: u8,
    pub sample_rates: Vec<u32>,
    pub max_channels: u16,
    pub output: OutputModes,
    pub native: Vec<NativeKind>,
    pub tunneled: bool,
    pub secure: bool,
    pub hdr: Vec<HdrFormat>,
    pub device: Option<DeviceIdentity>,
    pub unverified: Option<String>,
    pub object_audio: Option<bool>,
}

impl CodecCaps {
    pub fn new(
        media: Media,
        direction: Direction,
        codec: Codec,
        implementation: Implementation,
    ) -> Self {
        Self {
            media,
            direction,
            codec,
            implementation,
            provider: String::new(),
            min_width: 0,
            min_height: 0,
            max_width: 0,
            max_height: 0,
            max_short_side: 0,
            max_frame_rate: 0,
            profiles: Vec::new(),
            bit_depths: Vec::new(),
            chroma_formats: Vec::new(),
            max_instances: 0,
            low_latency: false,
            rate_control: Vec::new(),
            max_temporal_layers: 0,
            sample_rates: Vec::new(),
            max_channels: 0,
            output: OutputModes::frames_only(),
            native: Vec::new(),
            tunneled: false,
            secure: false,
            hdr: Vec::new(),
            device: None,
            unverified: None,
            object_audio: None,
        }
    }

    #[allow(dead_code)]
    pub(crate) fn include_minimum(&mut self, first: bool, (width, height): (u32, u32)) {
        (self.min_width, self.min_height) = if first {
            (width, height)
        } else {
            (self.min_width.min(width), self.min_height.min(height))
        };
    }
}

#[derive(Clone, Debug, Default)]
pub struct Capabilities {
    pub backend: String,
    pub entries: Vec<CodecCaps>,
}

impl Capabilities {
    pub fn empty(backend: impl Into<String>) -> Self {
        Self {
            backend: backend.into(),
            entries: Vec::new(),
        }
    }

    pub fn find(&self, media: Media, direction: Direction, codec: &Codec) -> Vec<&CodecCaps> {
        self.entries
            .iter()
            .filter(|e| e.media == media && e.direction == direction && &e.codec == codec)
            .collect()
    }

    pub fn max_instances(&self, media: Media, direction: Direction, codec: &Codec) -> Option<u32> {
        let limit = self
            .find(media, direction, codec)
            .iter()
            .map(|e| e.max_instances)
            .max()?;
        (limit != 0).then_some(limit)
    }

    pub fn can_deliver_frames(&self, media: Media, codec: &Codec) -> bool {
        self.find(media, Direction::Decode, codec)
            .iter()
            .any(|e| e.output.frames)
    }

    pub fn can_present(&self, media: Media, codec: &Codec) -> bool {
        self.find(media, Direction::Decode, codec)
            .iter()
            .any(|e| e.output.present.is_some())
    }

    pub fn check<C: ConfigInfo>(
        &self,
        media: Media,
        direction: Direction,
        config: &C,
    ) -> Result<()> {
        config.validate()?;
        let entries = self.find(media, direction, config.codec());
        if entries.is_empty() {
            return Err(Error::unsupported(
                Layer::Capability,
                format!(
                    "{} {:?} {:?} is not offered by the {} backend",
                    config.codec(),
                    media,
                    direction,
                    self.backend
                ),
            ));
        }
        let delivery = config.delivery();
        let mut last = None;
        for entry in entries {
            if !entry.output.allows(delivery) {
                last = Some(Error::unsupported(
                    Layer::Capability,
                    format!(
                        "{} {:?} on the {} backend is {} only, {:?} was asked for",
                        config.codec(),
                        media,
                        self.backend,
                        entry.output.label(),
                        delivery
                    ),
                ));
                continue;
            }
            if let (Some(target), Some(device)) = (config.device(), entry.device.as_ref()) {
                if !target.names(device) {
                    last = Some(Error::unsupported(
                        Layer::Capability,
                        format!(
                            "{} {:?} {:?} was asked on {target} but this entry is on {device}",
                            config.codec(),
                            media,
                            direction
                        ),
                    ));
                    continue;
                }
            }
            if entry.implementation != Implementation::Hardware && !config.allow_not_hardware() {
                last = Some(Error::no_hardware(match entry.implementation {
                    Implementation::Unverified => format!(
                        "{} has a {} path that is not yet verified as hardware and the config did not allow it",
                        config.codec(),
                        entry.provider
                    ),
                    _ => format!(
                        "{} has only a non hardware path and the config did not allow it",
                        config.codec()
                    ),
                }));
                continue;
            }
            match config.fits(entry) {
                Ok(()) => return Ok(()),
                Err(e) => last = Some(e),
            }
        }
        Err(last.expect("entries is not empty"))
    }

    pub fn table(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "backend: {}", self.backend);
        if self.entries.is_empty() {
            let _ = writeln!(out, "no codec is supported in hardware or otherwise");
            return out;
        }
        let _ = writeln!(
            out,
            "{:<6} {:<7} {:<8} {:<13} {:<8} {:>11} {:>11} {:>4} {:>9} {:<7} {:<6} {:<6} hdr",
            "media",
            "dir",
            "codec",
            "implementation",
            "provider",
            "min size",
            "max size",
            "fps",
            "instances",
            "output",
            "tunnel",
            "secure"
        );
        for e in &self.entries {
            let hdr: Vec<&str> = e
                .hdr
                .iter()
                .map(|h| match h {
                    HdrFormat::Hdr10 => "hdr10",
                    HdrFormat::Hdr10Plus => "hdr10plus",
                    HdrFormat::DolbyVision => "dv",
                })
                .collect();
            let short_side = match e.max_short_side {
                0 => String::new(),
                side => format!(" short side <= {side}"),
            };
            let _ = writeln!(
                out,
                "{:<6} {:<7} {:<8} {:<13} {:<8} {:>5}x{:<5} {:>5}x{:<5} {:>4} {:>9} {:<7} {:<6} {:<6} {}{short_side}",
                format!("{:?}", e.media),
                format!("{:?}", e.direction),
                e.codec.name(),
                format!("{:?}", e.implementation),
                if e.provider.is_empty() {
                    "-"
                } else {
                    &e.provider
                },
                e.min_width,
                e.min_height,
                e.max_width,
                e.max_height,
                e.max_frame_rate,
                e.max_instances,
                e.output.label(),
                if e.tunneled { "yes" } else { "no" },
                if e.secure { "yes" } else { "no" },
                if hdr.is_empty() {
                    "-".to_string()
                } else {
                    hdr.join(",")
                }
            );
        }
        out
    }
}
