use crate::caps::CodecCaps;
use crate::codec::Codec;
use crate::config::{AudioDecoderConfig, ConfigInfo, OutputPreference, VideoDecoderConfig};
use crate::error::{Error, Layer, Result};
use crate::frame::Chunk;
use crate::instance::Instance;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Delivery {
    Frames,
    Present,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PresentTargetKind {
    Default,
    Layer,
    HtmlElement,
    GlTexture,
    Tunnel,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PresentTarget {
    Default,
    Layer {
        window: Option<String>,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    },
    HtmlElement(String),
    GlTexture(u32),
    Tunnel {
        audio_session_id: i32,
        window: usize,
    },
}

impl PresentTarget {
    pub fn kind(&self) -> PresentTargetKind {
        match self {
            PresentTarget::Default => PresentTargetKind::Default,
            PresentTarget::Layer { .. } => PresentTargetKind::Layer,
            PresentTarget::HtmlElement(_) => PresentTargetKind::HtmlElement,
            PresentTarget::GlTexture(_) => PresentTargetKind::GlTexture,
            PresentTarget::Tunnel { .. } => PresentTargetKind::Tunnel,
        }
    }

    pub fn validate(&self) -> Result<()> {
        match self {
            PresentTarget::Layer { width, height, .. } if *width == 0 || *height == 0 => Err(
                Error::invalid_config("a layer rectangle must not have a zero size"),
            ),
            PresentTarget::HtmlElement(id) if id.is_empty() => Err(Error::invalid_config(
                "an html element id must not be empty",
            )),
            PresentTarget::GlTexture(0) => {
                Err(Error::invalid_config("a gl texture id must not be zero"))
            }
            PresentTarget::Tunnel {
                audio_session_id, ..
            } if *audio_session_id <= 0 => Err(Error::invalid_config(
                "a tunnel needs a positive audio session id",
            )),
            PresentTarget::Tunnel { window: 0, .. } => Err(Error::invalid_config(
                "a tunnel needs a video surface, the window must not be zero",
            )),
            _ => Ok(()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum ClockOwner {
    #[default]
    Platform,
    Application,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresentCaps {
    pub targets: Vec<PresentTargetKind>,
    pub clocks: Vec<ClockOwner>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputModes {
    pub frames: bool,
    pub present: Option<PresentCaps>,
}

impl OutputModes {
    pub fn frames_only() -> Self {
        Self {
            frames: true,
            present: None,
        }
    }

    pub fn present_only(caps: PresentCaps) -> Self {
        Self {
            frames: false,
            present: Some(caps),
        }
    }

    pub fn both(caps: PresentCaps) -> Self {
        Self {
            frames: true,
            present: Some(caps),
        }
    }

    pub fn allows(&self, delivery: Delivery) -> bool {
        match delivery {
            Delivery::Frames => self.frames,
            Delivery::Present => self.present.is_some(),
        }
    }

    pub fn label(&self) -> &'static str {
        match (self.frames, self.present.is_some()) {
            (true, true) => "both",
            (true, false) => "frames",
            (false, true) => "present",
            (false, false) => "none",
        }
    }
}

impl Default for OutputModes {
    fn default() -> Self {
        Self::frames_only()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentEvent {
    Started,
    FirstFramePresented { pts_us: i64 },
    Ended,
}

impl crate::instance::Timed for PresentEvent {
    fn pts_us(&self) -> i64 {
        match self {
            PresentEvent::FirstFramePresented { pts_us } => *pts_us,
            _ => 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PresentedVideoDecoderConfig {
    pub decoder: VideoDecoderConfig,
    pub target: PresentTarget,
    pub clock: ClockOwner,
}

#[derive(Clone, Debug)]
pub struct PresentedAudioDecoderConfig {
    pub decoder: AudioDecoderConfig,
    pub target: PresentTarget,
    pub clock: ClockOwner,
}

pub trait PresentedInstance: Instance<Input = Chunk, Output = PresentEvent> {
    fn target(&self) -> &PresentTarget;
    fn set_target(&mut self, target: PresentTarget) -> Result<()>;
    fn displayed_pts_us(&self) -> Option<i64> {
        None
    }
    fn set_paused(&mut self, _paused: bool) -> Result<()> {
        Ok(())
    }
}

pub type PresentedVideoDecoder = dyn PresentedInstance;
pub type PresentedAudioDecoder = dyn PresentedInstance;

fn present_fits(entry: &CodecCaps, target: &PresentTarget, clock: ClockOwner) -> Result<()> {
    let Some(caps) = &entry.output.present else {
        return Err(Error::unsupported(
            Layer::Capability,
            "this entry does not present",
        ));
    };
    if target.kind() == PresentTargetKind::Tunnel && !entry.tunneled {
        return Err(Error::unsupported(
            Layer::Capability,
            "no decoder for this codec offers tunneled playback",
        ));
    }
    if !caps.targets.contains(&target.kind()) {
        return Err(Error::unsupported(
            Layer::Capability,
            format!(
                "present target {:?} is not in {:?}",
                target.kind(),
                caps.targets
            ),
        ));
    }
    if !caps.clocks.contains(&clock) {
        return Err(Error::unsupported(
            Layer::Capability,
            format!("clock owner {clock:?} is not in {:?}", caps.clocks),
        ));
    }
    Ok(())
}

impl ConfigInfo for PresentedVideoDecoderConfig {
    fn codec(&self) -> &Codec {
        &self.decoder.codec
    }
    fn allow_not_hardware(&self) -> bool {
        self.decoder.allow_not_hardware
    }
    fn delivery(&self) -> Delivery {
        Delivery::Present
    }
    fn device(&self) -> Option<&crate::DeviceTarget> {
        self.decoder.device.as_ref()
    }
    fn validate(&self) -> Result<()> {
        if self.decoder.output != OutputPreference::Any {
            return Err(Error::invalid_config(
                "a presented decoder has no frame output to choose",
            ));
        }
        self.decoder.validate()?;
        self.target.validate()
    }
    fn fits(&self, entry: &CodecCaps) -> Result<()> {
        self.decoder.fits(entry)?;
        present_fits(entry, &self.target, self.clock)
    }
}

impl ConfigInfo for PresentedAudioDecoderConfig {
    fn codec(&self) -> &Codec {
        &self.decoder.codec
    }
    fn allow_not_hardware(&self) -> bool {
        self.decoder.allow_not_hardware
    }
    fn delivery(&self) -> Delivery {
        Delivery::Present
    }
    fn validate(&self) -> Result<()> {
        if self.decoder.sample_format.is_some() {
            return Err(Error::invalid_config(
                "a presented audio decoder has no sample format to choose",
            ));
        }
        self.decoder.validate()?;
        self.target.validate()
    }
    fn fits(&self, entry: &CodecCaps) -> Result<()> {
        self.decoder.fits(entry)?;
        present_fits(entry, &self.target, self.clock)
    }
}
