use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Media {
    Video,
    Audio,
    Image,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    Decode,
    Encode,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Codec {
    H264,
    Hevc,
    Av1,
    Vp8,
    Vp9,
    ProRes,
    Aac,
    Opus,
    Alac,
    Flac,
    Mp3,
    Jpeg,
    Png,
    Heic,
    Avif,
    Webp,
    Other(String),
}

impl Codec {
    pub fn media(&self) -> Option<Media> {
        match self {
            Codec::H264 | Codec::Hevc | Codec::Av1 | Codec::Vp8 | Codec::Vp9 | Codec::ProRes => {
                Some(Media::Video)
            }
            Codec::Aac | Codec::Opus | Codec::Alac | Codec::Flac | Codec::Mp3 => Some(Media::Audio),
            Codec::Jpeg | Codec::Png | Codec::Heic | Codec::Avif | Codec::Webp => {
                Some(Media::Image)
            }
            Codec::Other(_) => None,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Codec::H264 => "h264",
            Codec::Hevc => "hevc",
            Codec::Av1 => "av1",
            Codec::Vp8 => "vp8",
            Codec::Vp9 => "vp9",
            Codec::ProRes => "prores",
            Codec::Aac => "aac",
            Codec::Opus => "opus",
            Codec::Alac => "alac",
            Codec::Flac => "flac",
            Codec::Mp3 => "mp3",
            Codec::Jpeg => "jpeg",
            Codec::Png => "png",
            Codec::Heic => "heic",
            Codec::Avif => "avif",
            Codec::Webp => "webp",
            Codec::Other(name) => name,
        }
    }
}

impl Default for Codec {
    fn default() -> Self {
        Codec::Other(String::new())
    }
}

impl fmt::Display for Codec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum ChromaFormat {
    #[default]
    Yuv420,
    Yuv422,
    Yuv444,
    Mono,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum RateControl {
    #[default]
    Vbr,
    Cbr,
    ConstantQuality,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Packaging {
    #[default]
    AnnexB,
    LengthPrefixed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SideData {
    ParameterSets(Vec<Vec<u8>>),
    SequenceHeader(Vec<u8>),
    AudioSpecificConfig(Vec<u8>),
    Raw(Vec<u8>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Primaries {
    #[default]
    Unspecified,
    Bt709,
    Bt2020,
    DisplayP3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Transfer {
    #[default]
    Unspecified,
    Bt709,
    Srgb,
    Pq,
    Hlg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Matrix {
    #[default]
    Unspecified,
    Bt601,
    Bt709,
    Bt2020,
    Identity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Range {
    #[default]
    Unspecified,
    Limited,
    Full,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct ColorSpace {
    pub primaries: Primaries,
    pub transfer: Transfer,
    pub matrix: Matrix,
    pub range: Range,
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct MasteringDisplay {
    pub red: [f32; 2],
    pub green: [f32; 2],
    pub blue: [f32; 2],
    pub white: [f32; 2],
    pub max_luminance: f32,
    pub min_luminance: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct HdrMetadata {
    pub mastering: Option<MasteringDisplay>,
    pub max_content_light_level: Option<u32>,
    pub max_frame_average_light_level: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DolbyVision {
    pub profile: u8,
    pub level: u8,
    pub enhancement_layer: bool,
    pub base_compatibility: u8,
}

impl DolbyVision {
    pub fn track_type(&self) -> &'static str {
        if self.enhancement_layer {
            "dual"
        } else {
            "single"
        }
    }
}
