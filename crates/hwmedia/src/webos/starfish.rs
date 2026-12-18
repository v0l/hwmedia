#![cfg(target_os = "linux")]

use std::fmt::Write as _;

use crate::{Codec, Error, Layer, Result};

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

#[derive(Clone, Debug, PartialEq)]
pub struct LoadSetup {
    pub app_id: String,
    pub window: String,
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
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
    Ok(format!(
        concat!(
            "{{\"args\":[{{\"mediaTransportType\":\"BUFFERSTREAM\",\"option\":{{",
            "\"appId\":\"{app}\",\"windowId\":\"{window}\",",
            "\"externalStreamingInfo\":{{\"contents\":{{",
            "\"codec\":{{\"video\":\"{codec}\"}},",
            "\"esInfo\":{{\"pauseAtDecodeTime\":true,\"ptsToDecode\":0,\"seperatedPTS\":true}},",
            "\"format\":\"RAW\",\"provider\":\"Chrome\"}},",
            "\"streamQualityInfo\":true,",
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
        audio_max = SOURCE_BUFFER_AUDIO_MAX,
        video_max = source_buffer_video_max(setup.width, setup.height),
        width = setup.width,
        height = setup.height,
    ))
}

pub fn feed_payload(addr: usize, size: usize, pts_ns: u64) -> String {
    format!("{{\"bufferAddr\":\"{addr:#x}\",\"bufferSize\":{size},\"pts\":{pts_ns},\"esData\":1}}")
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

pub fn pts_ns(pts_us: i64, base_us: i64) -> u64 {
    let relative = pts_us.saturating_sub(base_us).max(0) as u64;
    relative.saturating_mul(1000)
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
        }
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
            feed_payload(0x1000, 27180, 5_005_000),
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
