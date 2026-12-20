#![cfg(target_os = "linux")]

use std::fmt::Write as _;

use crate::{
    Codec, ColorSpace, DolbyVision, Error, HdrMetadata, Layer, Matrix, Primaries, Range, Result,
    Transfer,
};

pub const LIBRARY_ENV: &str = "HWMEDIA_WEBOS_STARFISH";
pub const LIBRARY_NAMES: [&str; 2] = ["libplayerAPIs.so.1", "libplayerAPIs.so"];

const SOURCE_BUFFER_AUDIO_MAX: u32 = 32_768;
const SOURCE_BUFFER_FRAMES: u64 = 2;
const RAW_420_BYTES_PER_PIXEL_X2: u64 = 3;

pub fn source_buffer_video_max(width: u32, height: u32) -> u32 {
    let raw_frame = u64::from(width) * u64::from(height) * RAW_420_BYTES_PER_PIXEL_X2 / 2;
    (raw_frame * SOURCE_BUFFER_FRAMES).clamp(1, u64::from(u32::MAX)) as u32
}

pub fn codec_name(codec: &Codec) -> Result<&'static str> {
    match codec {
        Codec::H264 => Ok("H264"),
        Codec::Hevc => Ok("H265"),
        Codec::Av1 => Ok("AV1"),
        Codec::Vp9 => Ok("VP9"),
        other => Err(Error::unsupported(
            Layer::Backend,
            format!("the Starfish media pipeline has no {other} video type"),
        )),
    }
}

pub const PCM_CODEC: &str = "pcm_s16le";
pub const PCM_BYTES_PER_SAMPLE: usize = 2;
pub const AC3_CODEC: &str = "ac3";
pub const EAC3_CODEC: &str = "eac3";
pub const DTS_CODEC: &str = "dts";
pub const DOLBY_SAMPLE_RATES: [u32; 3] = [32_000, 44_100, 48_000];
pub const DTS_SAMPLE_RATES: [u32; 3] = [32_000, 44_100, 48_000];
pub const ATMOS_IMMERSIVE: &str = "ATMOS";
pub const ATMOS_EXTRA_CHANNELS: u16 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioFormat {
    Pcm,
    Ac3,
    Eac3,
    Dts,
}

impl AudioFormat {
    pub const ALL: [AudioFormat; 4] = [
        AudioFormat::Pcm,
        AudioFormat::Ac3,
        AudioFormat::Eac3,
        AudioFormat::Dts,
    ];

    pub fn codec(self) -> Codec {
        Codec::Other(
            match self {
                AudioFormat::Pcm => PCM_CODEC,
                AudioFormat::Ac3 => AC3_CODEC,
                AudioFormat::Eac3 => EAC3_CODEC,
                AudioFormat::Dts => DTS_CODEC,
            }
            .into(),
        )
    }

    pub fn of(codec: &Codec) -> Option<AudioFormat> {
        AudioFormat::ALL.into_iter().find(|f| f.codec() == *codec)
    }

    pub fn is_bitstream(self) -> bool {
        self != AudioFormat::Pcm
    }

    pub fn sample_rates(self) -> &'static [u32] {
        match self {
            AudioFormat::Pcm => &[],
            AudioFormat::Ac3 | AudioFormat::Eac3 => &DOLBY_SAMPLE_RATES,
            AudioFormat::Dts => &DTS_SAMPLE_RATES,
        }
    }

    pub fn file_name(self) -> &'static str {
        match self {
            AudioFormat::Pcm => "PCM",
            AudioFormat::Ac3 => "AC3",
            AudioFormat::Eac3 => "EAC3",
            AudioFormat::Dts => "DTS",
        }
    }

    pub fn carries_object_audio(self) -> bool {
        self == AudioFormat::Eac3
    }

    pub fn pipeline_name(self) -> &'static str {
        match self {
            AudioFormat::Pcm => "PCM",
            AudioFormat::Ac3 => "AC3",
            AudioFormat::Eac3 => "AC3 PLUS",
            AudioFormat::Dts => "DTS",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamAudio {
    pub format: AudioFormat,
    pub sample_rate: u32,
    pub channels: u16,
    pub max_channels: Option<u16>,
    pub object_audio: bool,
}

impl StreamAudio {
    pub fn new(format: AudioFormat, sample_rate: u32, channels: u16) -> StreamAudio {
        StreamAudio {
            format,
            sample_rate,
            channels,
            max_channels: None,
            object_audio: false,
        }
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(max) = self.max_channels.filter(|max| self.channels > *max) {
            return Err(Error::unsupported(
                Layer::Backend,
                format!(
                    "{} carries up to {max} channels by the TV's codec list and the stream has {}",
                    self.format.pipeline_name(),
                    self.channels
                ),
            ));
        }
        if self.object_audio && !self.format.carries_object_audio() {
            return Err(Error::unsupported(
                Layer::Backend,
                format!(
                    "the Starfish media pipeline has no object audio flag for {}",
                    self.format.pipeline_name()
                ),
            ));
        }
        if self.format == AudioFormat::Pcm {
            pcm_channel_mode(self.channels)?;
        }
        Ok(())
    }

    fn signalled_channels(&self) -> u16 {
        if self.object_audio {
            self.channels + ATMOS_EXTRA_CHANNELS
        } else {
            self.channels
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stream {
    Video,
    Audio,
}

impl Stream {
    pub fn es_data(self) -> u8 {
        match self {
            Stream::Video => 1,
            Stream::Audio => 2,
        }
    }
}

pub fn pcm_channel_mode(channels: u16) -> Result<&'static str> {
    match channels {
        1 => Ok("mono"),
        2 => Ok("stereo"),
        6 => Ok("6-channel"),
        other => Err(Error::unsupported(
            Layer::Backend,
            format!("the Starfish media pipeline has no {other} channel PCM mode"),
        )),
    }
}

fn audio_part(audio: Option<&StreamAudio>) -> Result<(String, String)> {
    let Some(audio) = audio else {
        return Ok((String::new(), String::new()));
    };
    audio.validate()?;
    let codec = format!(",\"audio\":\"{}\"", audio.format.pipeline_name());
    let khz = f64::from(audio.sample_rate) / 1000.0;
    let info = match audio.format {
        AudioFormat::Pcm => format!(
            concat!(
                "\"pcmInfo\":{{\"channelMode\":\"{mode}\",\"format\":\"S16LE\",",
                "\"sampleRate\":{khz},\"bitsPerSample\":16,\"layout\":\"interleaved\"}},"
            ),
            mode = pcm_channel_mode(audio.channels)?,
            khz = khz,
        ),
        AudioFormat::Ac3 => String::new(),
        AudioFormat::Eac3 => format!(
            "\"ac3PlusInfo\":{{\"channels\":{},\"frequency\":{khz}}},",
            audio.signalled_channels()
        ),
        AudioFormat::Dts => format!(
            "\"dtsInfo\":{{\"channels\":{},\"frequency\":{khz}}},",
            audio.channels
        ),
    };
    let immersive = if audio.object_audio {
        format!("\"immersive\":\"{ATMOS_IMMERSIVE}\",")
    } else {
        String::new()
    };
    Ok((codec, info + &immersive))
}

pub const DOLBY_VISION_ENCRYPTION: &str = "clear";

fn dolby_vision_part(dv: Option<&DolbyVision>) -> String {
    dv.map(|dv| {
        format!(
            "\"DolbyHdrInfo\":{{\"encryptionType\":\"{DOLBY_VISION_ENCRYPTION}\",\"profileId\":{},\"trackType\":\"{}\"}},",
            dv.profile,
            dv.track_type()
        )
    })
    .unwrap_or_default()
}

#[derive(Clone, Debug, PartialEq)]
pub struct LoadSetup {
    pub app_id: String,
    pub window: String,
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    pub audio: Option<StreamAudio>,
    pub dolby_vision: Option<DolbyVision>,
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

pub fn load_payload(setup: &LoadSetup) -> Result<String> {
    let codec = codec_name(&setup.codec)?;
    let (audio_codec, audio_info) = audio_part(setup.audio.as_ref())?;
    let dolby_vision = dolby_vision_part(setup.dolby_vision.as_ref());
    Ok(format!(
        concat!(
            "{{\"args\":[{{\"mediaTransportType\":\"BUFFERSTREAM\",\"option\":{{",
            "\"appId\":\"{app}\",\"windowId\":\"{window}\",",
            "\"externalStreamingInfo\":{{\"contents\":{{",
            "\"codec\":{{\"video\":\"{codec}\"{audio_codec}}},{audio_info}{dolby_vision}",
            "\"esInfo\":{{\"pauseAtDecodeTime\":true,\"ptsToDecode\":0,\"seperatedPTS\":true}},",
            "\"format\":\"RAW\",\"provider\":\"Chrome\"}},",
            "\"streamQualityInfo\":true,\"audioSync\":{audio_sync},",
            "\"bufferingCtrInfo\":{{\"bufferMaxLevel\":0,\"bufferMinLevel\":0,\"preBufferByte\":0,",
            "\"qBufferLevelAudio\":0,\"qBufferLevelVideo\":0,",
            "\"srcBufferLevelAudio\":{{\"minimum\":1,\"maximum\":{audio_max}}},",
            "\"srcBufferLevelVideo\":{{\"minimum\":1,\"maximum\":{video_max}}}}}}},",
            "\"needAudio\":false,\"queryPosition\":false,\"lowDelayMode\":false,",
            "\"adaptiveStreaming\":{{\"audioOnly\":false,\"maxWidth\":{width},\"maxHeight\":{height}}}}}}}]}}"
        ),
        app = escape(&setup.app_id),
        window = escape(&setup.window),
        codec = codec,
        audio_codec = audio_codec,
        audio_info = audio_info,
        dolby_vision = dolby_vision,
        audio_sync = setup.audio.is_some(),
        audio_max = SOURCE_BUFFER_AUDIO_MAX,
        video_max = source_buffer_video_max(setup.width, setup.height),
        width = setup.width,
        height = setup.height,
    ))
}

pub fn feed_payload(addr: usize, size: usize, pts_ns: u64, stream: Stream) -> String {
    format!(
        "{{\"bufferAddr\":\"{addr:#x}\",\"bufferSize\":{size},\"pts\":{pts_ns},\"esData\":{}}}",
        stream.es_data()
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedReply {
    Accepted,
    BufferFull,
    Refused(String),
}

pub fn parse_feed_reply(text: &str) -> FeedReply {
    if text.contains("BufferFull") {
        FeedReply::BufferFull
    } else if text.contains("Ok") {
        FeedReply::Accepted
    } else {
        FeedReply::Refused(text.chars().take(200).collect())
    }
}

const CHROMATICITY_UNIT: f32 = 50_000.0;
const LUMINANCE_UNIT: f32 = 10_000.0;

fn chromaticity(value: f32) -> i64 {
    (value * CHROMATICITY_UNIT).round() as i64
}

fn luminance_units(nits: f32) -> i64 {
    (nits * LUMINANCE_UNIT).round() as i64
}

pub fn hdr_payload(hdr: &HdrMetadata, color: &ColorSpace) -> Option<String> {
    if !matches!(color.transfer, Transfer::Pq | Transfer::Hlg) {
        return None;
    }
    let kind = if color.transfer == Transfer::Hlg {
        "HLG"
    } else {
        "HDR10"
    };
    let m = hdr.mastering.unwrap_or_default();
    Some(format!(
        concat!(
            "{{\"hdrType\":\"{kind}\",\"sei\":{{",
            "\"displayPrimariesX0\":{gx},\"displayPrimariesY0\":{gy},",
            "\"displayPrimariesX1\":{bx},\"displayPrimariesY1\":{by},",
            "\"displayPrimariesX2\":{rx},\"displayPrimariesY2\":{ry},",
            "\"whitePointX\":{wx},\"whitePointY\":{wy},",
            "\"minDisplayMasteringLuminance\":{min},\"maxDisplayMasteringLuminance\":{max},",
            "\"maxContentLightLevel\":{cll},\"maxPicAverageLightLevel\":{fall}}},",
            "\"vui\":{{\"transferCharacteristics\":{trc},\"colorPrimaries\":{prim},",
            "\"matrixCoeffs\":{matrix},\"videoFullRangeFlag\":{full}}}}}"
        ),
        kind = kind,
        gx = chromaticity(m.green[0]),
        gy = chromaticity(m.green[1]),
        bx = chromaticity(m.blue[0]),
        by = chromaticity(m.blue[1]),
        rx = chromaticity(m.red[0]),
        ry = chromaticity(m.red[1]),
        wx = chromaticity(m.white[0]),
        wy = chromaticity(m.white[1]),
        min = luminance_units(m.min_luminance),
        max = m.max_luminance.round() as i64,
        cll = hdr.max_content_light_level.unwrap_or(0),
        fall = hdr.max_frame_average_light_level.unwrap_or(0),
        trc = if color.transfer == Transfer::Hlg {
            18
        } else {
            16
        },
        prim = if color.primaries == Primaries::Bt2020 {
            9
        } else {
            1
        },
        matrix = if color.matrix == Matrix::Bt2020 { 9 } else { 1 },
        full = color.range == Range::Full,
    ))
}

pub const NS_PER_US: i64 = 1000;

pub fn pts_ns(pts_us: i64, base_us: i64) -> u64 {
    let relative = pts_us.saturating_sub(base_us).max(0) as u64;
    relative.saturating_mul(NS_PER_US as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(codec: Codec) -> LoadSetup {
        LoadSetup {
            app_id: "org.tvbench.app".into(),
            window: "_Window_Id_1".into(),
            codec,
            width: 1280,
            height: 720,
            audio: None,
            dolby_vision: None,
        }
    }

    #[test]
    fn a_load_with_audio_names_pcm_and_asks_the_platform_to_sync_it() {
        let mut s = setup(Codec::Hevc);
        s.audio = Some(StreamAudio::new(AudioFormat::Pcm, 48_000, 2));
        let text = load_payload(&s).unwrap();
        assert!(text.contains("\"codec\":{\"video\":\"H265\",\"audio\":\"PCM\"}"));
        assert!(text.contains(concat!(
            "\"pcmInfo\":{\"channelMode\":\"stereo\",\"format\":\"S16LE\",",
            "\"sampleRate\":48,\"bitsPerSample\":16,\"layout\":\"interleaved\"}"
        )));
        assert!(text.contains("\"audioSync\":true"));
    }

    #[test]
    fn a_video_only_load_has_no_audio_and_no_audio_sync() {
        let text = load_payload(&setup(Codec::Hevc)).unwrap();
        assert!(text.contains("\"codec\":{\"video\":\"H265\"}"));
        assert!(!text.contains("pcmInfo"));
        assert!(text.contains("\"audioSync\":false"));
    }

    #[test]
    fn pcm_channel_counts_the_platform_cannot_name_are_refused() {
        assert_eq!(pcm_channel_mode(6).unwrap(), "6-channel");
        assert!(pcm_channel_mode(8).is_err());
        let mut s = setup(Codec::Hevc);
        s.audio = Some(StreamAudio::new(AudioFormat::Pcm, 48_000, 8));
        assert!(load_payload(&s).is_err());
    }

    #[test]
    fn a_dolby_bitstream_is_loaded_under_the_pipeline_name_with_its_channels_and_rate() {
        let mut s = setup(Codec::Hevc);
        s.audio = Some(StreamAudio::new(AudioFormat::Eac3, 48_000, 6));
        let text = load_payload(&s).unwrap();
        assert!(text.contains("\"codec\":{\"video\":\"H265\",\"audio\":\"AC3 PLUS\"}"));
        assert!(text.contains("\"ac3PlusInfo\":{\"channels\":6,\"frequency\":48},\"esInfo\""));
        assert!(text.contains("\"audioSync\":true"));
        assert!(!text.contains("pcmInfo"));
        assert!(!text.contains("immersive"));
        s.audio = Some(StreamAudio::new(AudioFormat::Ac3, 44_100, 6));
        let text = load_payload(&s).unwrap();
        assert!(text.contains("\"codec\":{\"video\":\"H265\",\"audio\":\"AC3\"},\"esInfo\""));
    }

    #[test]
    fn atmos_in_dd_plus_is_flagged_immersive_with_two_more_channels() {
        let mut s = setup(Codec::Hevc);
        s.audio = Some(StreamAudio {
            object_audio: true,
            ..StreamAudio::new(AudioFormat::Eac3, 48_000, 6)
        });
        let text = load_payload(&s).unwrap();
        assert!(text.contains(
            "\"ac3PlusInfo\":{\"channels\":8,\"frequency\":48},\"immersive\":\"ATMOS\",\"esInfo\""
        ));
        s.audio = Some(StreamAudio {
            object_audio: true,
            ..StreamAudio::new(AudioFormat::Ac3, 48_000, 6)
        });
        assert!(load_payload(&s)
            .unwrap_err()
            .to_string()
            .contains("no object audio flag for AC3"));
    }

    #[test]
    fn dts_is_loaded_with_its_channels_and_rate() {
        let mut s = setup(Codec::Hevc);
        s.audio = Some(StreamAudio::new(AudioFormat::Dts, 48_000, 6));
        let text = load_payload(&s).unwrap();
        assert!(text.contains("\"audio\":\"DTS\"}"));
        assert!(text.contains("\"dtsInfo\":{\"channels\":6,\"frequency\":48},\"esInfo\""));
    }

    #[test]
    fn dolby_vision_goes_to_the_pipeline_with_profile_and_layers() {
        let mut s = setup(Codec::Hevc);
        s.dolby_vision = Some(DolbyVision {
            profile: 8,
            level: 6,
            enhancement_layer: false,
            base_compatibility: 1,
        });
        let text = load_payload(&s).unwrap();
        assert!(text.contains(
            "\"DolbyHdrInfo\":{\"encryptionType\":\"clear\",\"profileId\":8,\"trackType\":\"single\"},\"esInfo\""
        ));
        s.dolby_vision = Some(DolbyVision {
            profile: 7,
            level: 6,
            enhancement_layer: true,
            base_compatibility: 6,
        });
        assert!(load_payload(&s)
            .unwrap()
            .contains("\"profileId\":7,\"trackType\":\"dual\""));
        assert!(!load_payload(&setup(Codec::Hevc))
            .unwrap()
            .contains("DolbyHdrInfo"));
    }

    #[test]
    fn every_audio_format_maps_to_one_codec_and_back_and_refuses_more_channels_than_the_tv_lists() {
        for format in AudioFormat::ALL {
            assert_eq!(AudioFormat::of(&format.codec()), Some(format));
            assert_eq!(format.is_bitstream(), !format.sample_rates().is_empty());
            let max = 2;
            {
                let over = StreamAudio {
                    max_channels: Some(max),
                    ..StreamAudio::new(format, 48_000, max + 1)
                };
                let why = over.validate().unwrap_err().to_string();
                assert!(why.contains(&format!("up to {max} channels")), "{why}");
                assert!(StreamAudio {
                    channels: max,
                    ..over
                }
                .validate()
                .is_ok());
            }
        }
        assert_eq!(AudioFormat::of(&Codec::Aac), None);
    }

    #[test]
    fn audio_chunks_are_fed_as_the_second_elementary_stream() {
        assert!(feed_payload(0x10, 4, 0, Stream::Audio).ends_with("\"esData\":2}"));
        assert!(feed_payload(0x10, 4, 0, Stream::Video).ends_with("\"esData\":1}"));
    }

    #[test]
    fn the_load_payload_leaves_low_delay_off_and_names_the_buffer_stream() {
        let text = load_payload(&setup(Codec::Hevc)).unwrap();
        assert!(text.contains("\"mediaTransportType\":\"BUFFERSTREAM\""));
        assert!(text.contains("\"lowDelayMode\":false"));
        assert!(text.contains("\"seperatedPTS\":true"));
        assert!(text.contains("\"video\":\"H265\""));
        assert!(text.contains("\"windowId\":\"_Window_Id_1\""));
        assert!(text.contains("\"appId\":\"org.tvbench.app\""));
    }

    #[test]
    fn the_load_payload_tells_the_pipeline_the_stream_size_so_it_can_size_its_resources() {
        let text = load_payload(&setup(Codec::Hevc)).unwrap();
        assert!(text.contains(
            "\"adaptiveStreaming\":{\"audioOnly\":false,\"maxWidth\":1280,\"maxHeight\":720}"
        ));
    }

    #[test]
    fn the_video_source_buffer_holds_two_raw_frames_of_the_stream_size() {
        assert_eq!(source_buffer_video_max(1280, 720), 2_764_800);
        assert_eq!(source_buffer_video_max(3840, 2160), 24_883_200);
        assert!(source_buffer_video_max(3840, 2160) > 1_048_576);
        assert_eq!(source_buffer_video_max(0, 0), 1);
    }

    #[test]
    fn the_load_payload_sizes_the_source_buffer_from_the_stream() {
        let mut s = setup(Codec::Hevc);
        s.width = 3840;
        s.height = 2160;
        let text = load_payload(&s).unwrap();
        assert!(text.contains("\"srcBufferLevelVideo\":{\"minimum\":1,\"maximum\":24883200}"));
    }

    #[test]
    fn hdr10_metadata_goes_to_the_pipeline_with_its_units() {
        let hdr = HdrMetadata {
            mastering: Some(crate::MasteringDisplay {
                red: [0.708, 0.292],
                green: [0.170, 0.797],
                blue: [0.131, 0.046],
                white: [0.3127, 0.3290],
                max_luminance: 1000.0,
                min_luminance: 0.005,
            }),
            max_content_light_level: Some(1000),
            max_frame_average_light_level: Some(400),
        };
        let color = ColorSpace {
            primaries: Primaries::Bt2020,
            transfer: Transfer::Pq,
            matrix: Matrix::Bt2020,
            range: Range::Limited,
        };
        let text = hdr_payload(&hdr, &color).unwrap();
        assert!(text.contains("\"hdrType\":\"HDR10\""));
        assert!(text.contains("\"displayPrimariesX2\":35400,\"displayPrimariesY2\":14600"));
        assert!(text.contains("\"whitePointX\":15635,\"whitePointY\":16450"));
        assert!(text
            .contains("\"minDisplayMasteringLuminance\":50,\"maxDisplayMasteringLuminance\":1000"));
        assert!(text.contains("\"maxContentLightLevel\":1000,\"maxPicAverageLightLevel\":400"));
        assert!(text.contains("\"transferCharacteristics\":16,\"colorPrimaries\":9,\"matrixCoeffs\":9,\"videoFullRangeFlag\":false"));
    }

    #[test]
    fn hlg_is_named_and_sdr_has_no_hdr_payload() {
        let hlg = ColorSpace {
            transfer: Transfer::Hlg,
            ..ColorSpace::default()
        };
        let text = hdr_payload(&HdrMetadata::default(), &hlg).unwrap();
        assert!(text.contains("\"hdrType\":\"HLG\""));
        assert!(text.contains("\"transferCharacteristics\":18"));
        let sdr = ColorSpace {
            transfer: Transfer::Bt709,
            ..ColorSpace::default()
        };
        assert_eq!(hdr_payload(&HdrMetadata::default(), &sdr), None);
    }

    #[test]
    fn the_load_payload_is_json() {
        let text = load_payload(&setup(Codec::H264)).unwrap();
        let mut depth = 0i32;
        let mut quoted = false;
        let mut previous = ' ';
        for c in text.chars() {
            match c {
                '"' if previous != '\\' => quoted = !quoted,
                '{' | '[' if !quoted => depth += 1,
                '}' | ']' if !quoted => depth -= 1,
                _ => {}
            }
            assert!(depth >= 0);
            previous = c;
        }
        assert_eq!((depth, quoted), (0, false));
    }

    #[test]
    fn quotes_in_an_id_cannot_break_the_payload() {
        let mut s = setup(Codec::Hevc);
        s.window = "a\"b\\c".into();
        let text = load_payload(&s).unwrap();
        assert!(text.contains("\"windowId\":\"a\\\"b\\\\c\""));
    }

    #[test]
    fn every_video_codec_the_pipeline_names_has_a_type_and_others_are_refused() {
        assert_eq!(codec_name(&Codec::H264).unwrap(), "H264");
        assert_eq!(codec_name(&Codec::Hevc).unwrap(), "H265");
        assert_eq!(codec_name(&Codec::Av1).unwrap(), "AV1");
        assert_eq!(codec_name(&Codec::Vp9).unwrap(), "VP9");
        assert!(codec_name(&Codec::Opus).is_err());
        assert!(load_payload(&setup(Codec::Opus)).is_err());
    }

    #[test]
    fn the_feed_payload_carries_address_size_and_nanosecond_pts() {
        assert_eq!(
            feed_payload(0x1000, 27180, 5_005_000, Stream::Video),
            "{\"bufferAddr\":\"0x1000\",\"bufferSize\":27180,\"pts\":5005000,\"esData\":1}"
        );
    }

    #[test]
    fn display_order_timestamps_go_to_the_pipeline_in_nanoseconds_from_the_first_chunk() {
        assert_eq!(pts_ns(5005, 0), 5_005_000);
        assert_eq!(pts_ns(1_000_000 + 1001, 1_000_000), 1_001_000);
        assert_eq!(pts_ns(-2002, -2002), 0);
        assert_eq!(pts_ns(0, 2002), 0);
    }

    #[test]
    fn feed_replies_are_told_apart() {
        assert_eq!(
            parse_feed_reply("{\"returnValue\":\"Ok\"}"),
            FeedReply::Accepted
        );
        assert_eq!(
            parse_feed_reply("{\"returnValue\":\"BufferFull\"}"),
            FeedReply::BufferFull
        );
        assert_eq!(
            parse_feed_reply("{\"returnValue\":\"Fail\"}"),
            FeedReply::Refused("{\"returnValue\":\"Fail\"}".into())
        );
        assert_eq!(parse_feed_reply(""), FeedReply::Refused(String::new()));
    }
}
