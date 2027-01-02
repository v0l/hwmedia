use crate::caps::CodecCaps;
use crate::codec::{
    ChromaFormat, Codec, ColorSpace, DolbyVision, HdrMetadata, Packaging, RateControl, SideData,
};
use crate::device::DeviceTarget;
use crate::error::{Error, Result};
use crate::frame::{PixelFormat, SampleFormat};
use crate::present::Delivery;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum OutputPreference {
    #[default]
    Any,
    Cpu(PixelFormat),
    Native,
}

#[cfg(all(target_os = "linux", any(feature = "vaapi", feature = "v4l2")))]
impl OutputPreference {
    #[cfg(feature = "vaapi")]
    pub(crate) fn check_depth(self, depth: u8) -> Result<()> {
        self.check_format(crate::vaapi::SurfaceFormat::of_depth(depth)?)
    }

    #[cfg(not(feature = "vaapi"))]
    pub(crate) fn check_depth(self, depth: u8) -> Result<()> {
        let OutputPreference::Cpu(format) = self else {
            return Ok(());
        };
        let want = if depth > 8 {
            PixelFormat::P010
        } else {
            PixelFormat::Nv12
        };
        if format != want {
            return Err(Error::unsupported(
                crate::error::Layer::Backend,
                format!("a {depth} bit stream is delivered as {want:?}, not {format:?}"),
            ));
        }
        Ok(())
    }

    #[cfg(feature = "vaapi")]
    pub(crate) fn check_format(self, format: crate::vaapi::SurfaceFormat) -> Result<()> {
        let OutputPreference::Cpu(want) = self else {
            return Ok(());
        };
        if want != format.pixel {
            return Err(Error::unsupported(
                crate::error::Layer::Backend,
                format!(
                    "this stream is delivered as {:?}, not {want:?}",
                    format.pixel
                ),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default)]
pub struct VideoDecoderConfig {
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    pub profile: Option<u32>,
    pub level: Option<u32>,
    pub bit_depth: u8,
    pub chroma: ChromaFormat,
    pub color: ColorSpace,
    pub hdr: Option<HdrMetadata>,
    pub dolby_vision: Option<DolbyVision>,
    pub packaging: Packaging,
    pub side_data: Vec<SideData>,
    pub low_latency: bool,
    pub output: OutputPreference,
    pub device: Option<DeviceTarget>,
    pub allow_not_hardware: bool,
    pub sync_timeout: Option<std::time::Duration>,
}

#[derive(Clone, Debug, Default)]
pub struct VideoEncoderConfig {
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    pub frame_rate_num: u32,
    pub frame_rate_den: u32,
    pub profile: Option<u32>,
    pub level: Option<u32>,
    pub bit_depth: u8,
    pub chroma: ChromaFormat,
    pub color: ColorSpace,
    pub packaging: Packaging,
    pub bitrate_bps: u32,
    pub rate_control: RateControl,
    pub key_interval: Option<u32>,
    pub temporal_layers: u8,
    pub low_latency: bool,
    pub allow_not_hardware: bool,
}

#[derive(Clone, Debug, Default)]
pub struct AudioDecoderConfig {
    pub codec: Codec,
    pub sample_rate: u32,
    pub channels: u16,
    pub side_data: Vec<SideData>,
    pub sample_format: Option<SampleFormat>,
    pub allow_not_hardware: bool,
    pub object_audio: bool,
}

#[derive(Clone, Debug, Default)]
pub struct AudioEncoderConfig {
    pub codec: Codec,
    pub sample_rate: u32,
    pub channels: u16,
    pub bitrate_bps: u32,
    pub allow_not_hardware: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ImageDecoderConfig {
    pub codec: Codec,
    pub output: OutputPreference,
    pub allow_not_hardware: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ImageEncoderConfig {
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    pub quality: u8,
    pub allow_not_hardware: bool,
}

pub trait ConfigInfo {
    fn codec(&self) -> &Codec;
    fn allow_not_hardware(&self) -> bool;
    fn delivery(&self) -> Delivery {
        Delivery::Frames
    }
    fn device(&self) -> Option<&DeviceTarget> {
        None
    }
    fn validate(&self) -> Result<()>;
    fn fits(&self, entry: &CodecCaps) -> Result<()>;
}

fn nonzero(name: &str, value: u32) -> Result<()> {
    if value == 0 {
        Err(Error::invalid_config(format!("{name} must not be zero")))
    } else {
        Ok(())
    }
}

fn within(name: &str, value: u32, max: u32) -> Result<()> {
    if max != 0 && value > max {
        Err(Error::unsupported(
            crate::error::Layer::Capability,
            format!("{name} {value} is above the largest supported {max}"),
        ))
    } else {
        Ok(())
    }
}

fn size_fits(width: u32, height: u32, entry: &CodecCaps) -> Result<()> {
    within("width", width, entry.max_width)?;
    within("height", height, entry.max_height)?;
    within("short side", width.min(height), entry.max_short_side)
}

fn listed<T: PartialEq + std::fmt::Debug>(name: &str, value: &T, list: &[T]) -> Result<()> {
    if list.is_empty() || list.contains(value) {
        Ok(())
    } else {
        Err(Error::unsupported(
            crate::error::Layer::Capability,
            format!("{name} {value:?} is not in {list:?}"),
        ))
    }
}

fn profile_fits(profile: Option<u32>, level: Option<u32>, entry: &CodecCaps) -> Result<()> {
    let Some(profile) = profile else {
        return Ok(());
    };
    if entry.profiles.is_empty() {
        return Ok(());
    }
    let Some(found) = entry.profiles.iter().find(|p| p.profile == profile) else {
        return Err(Error::unsupported(
            crate::error::Layer::Capability,
            format!("profile {profile} is not supported"),
        ));
    };
    match level {
        Some(level) if level > found.max_level => Err(Error::unsupported(
            crate::error::Layer::Capability,
            format!(
                "level {level} is above {} for profile {profile}",
                found.max_level
            ),
        )),
        _ => Ok(()),
    }
}

fn depth_chroma_fit(bit_depth: u8, chroma: ChromaFormat, entry: &CodecCaps) -> Result<()> {
    let depth = if bit_depth == 0 { 8 } else { bit_depth };
    listed("bit depth", &depth, &entry.bit_depths)?;
    listed("chroma format", &chroma, &entry.chroma_formats)
}

impl ConfigInfo for VideoDecoderConfig {
    fn codec(&self) -> &Codec {
        &self.codec
    }
    fn device(&self) -> Option<&DeviceTarget> {
        self.device.as_ref()
    }
    fn allow_not_hardware(&self) -> bool {
        self.allow_not_hardware
    }
    fn validate(&self) -> Result<()> {
        nonzero("width", self.width)?;
        nonzero("height", self.height)
    }
    fn fits(&self, entry: &CodecCaps) -> Result<()> {
        size_fits(self.width, self.height, entry)?;
        profile_fits(self.profile, self.level, entry)?;
        let chroma = match (&self.codec, self.chroma) {
            (Codec::ProRes, ChromaFormat::Yuv420) => ChromaFormat::Yuv422,
            (_, chroma) => chroma,
        };
        depth_chroma_fit(self.bit_depth, chroma, entry)?;
        if self.low_latency && !entry.low_latency {
            return Err(Error::unsupported(
                crate::error::Layer::Capability,
                "low latency is not supported",
            ));
        }
        Ok(())
    }
}

impl ConfigInfo for VideoEncoderConfig {
    fn codec(&self) -> &Codec {
        &self.codec
    }
    fn allow_not_hardware(&self) -> bool {
        self.allow_not_hardware
    }
    fn validate(&self) -> Result<()> {
        nonzero("width", self.width)?;
        nonzero("height", self.height)?;
        nonzero("frame_rate_num", self.frame_rate_num)?;
        nonzero("frame_rate_den", self.frame_rate_den)?;
        nonzero("bitrate_bps", self.bitrate_bps)
    }
    fn fits(&self, entry: &CodecCaps) -> Result<()> {
        size_fits(self.width, self.height, entry)?;
        if entry.max_frame_rate != 0
            && self.frame_rate_num > entry.max_frame_rate * self.frame_rate_den
        {
            return Err(Error::unsupported(
                crate::error::Layer::Capability,
                "frame rate is above the largest supported",
            ));
        }
        profile_fits(self.profile, self.level, entry)?;
        depth_chroma_fit(self.bit_depth, self.chroma, entry)?;
        listed("rate control", &self.rate_control, &entry.rate_control)?;
        if self.temporal_layers > entry.max_temporal_layers.max(1) {
            return Err(Error::unsupported(
                crate::error::Layer::Capability,
                "temporal layers above the supported count",
            ));
        }
        if self.low_latency && !entry.low_latency {
            return Err(Error::unsupported(
                crate::error::Layer::Capability,
                "low latency is not supported",
            ));
        }
        Ok(())
    }
}

fn audio_fits(sample_rate: u32, channels: u16, entry: &CodecCaps) -> Result<()> {
    listed("sample rate", &sample_rate, &entry.sample_rates)?;
    if entry.max_channels != 0 && channels > entry.max_channels {
        return Err(Error::unsupported(
            crate::error::Layer::Capability,
            format!("{channels} channels is above {}", entry.max_channels),
        ));
    }
    Ok(())
}

impl ConfigInfo for AudioDecoderConfig {
    fn codec(&self) -> &Codec {
        &self.codec
    }
    fn allow_not_hardware(&self) -> bool {
        self.allow_not_hardware
    }
    fn validate(&self) -> Result<()> {
        nonzero("sample_rate", self.sample_rate)?;
        nonzero("channels", u32::from(self.channels))
    }
    fn fits(&self, entry: &CodecCaps) -> Result<()> {
        audio_fits(self.sample_rate, self.channels, entry)
    }
}

impl ConfigInfo for AudioEncoderConfig {
    fn codec(&self) -> &Codec {
        &self.codec
    }
    fn allow_not_hardware(&self) -> bool {
        self.allow_not_hardware
    }
    fn validate(&self) -> Result<()> {
        nonzero("sample_rate", self.sample_rate)?;
        nonzero("channels", u32::from(self.channels))?;
        nonzero("bitrate_bps", self.bitrate_bps)
    }
    fn fits(&self, entry: &CodecCaps) -> Result<()> {
        audio_fits(self.sample_rate, self.channels, entry)
    }
}

impl ConfigInfo for ImageDecoderConfig {
    fn codec(&self) -> &Codec {
        &self.codec
    }
    fn allow_not_hardware(&self) -> bool {
        self.allow_not_hardware
    }
    fn validate(&self) -> Result<()> {
        Ok(())
    }
    fn fits(&self, _entry: &CodecCaps) -> Result<()> {
        Ok(())
    }
}

impl ConfigInfo for ImageEncoderConfig {
    fn codec(&self) -> &Codec {
        &self.codec
    }
    fn allow_not_hardware(&self) -> bool {
        self.allow_not_hardware
    }
    fn validate(&self) -> Result<()> {
        nonzero("width", self.width)?;
        nonzero("height", self.height)
    }
    fn fits(&self, entry: &CodecCaps) -> Result<()> {
        size_fits(self.width, self.height, entry)
    }
}
