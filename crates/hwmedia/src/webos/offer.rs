use crate::webos::device::{CodecFile, DeviceReading, DisplayConfig, CODEC_FILE};
use crate::webos::starfish::AudioFormat;
use crate::{
    ClockOwner, Codec, CodecCaps, Direction, HdrFormat, Implementation, Media, OutputModes,
    PresentCaps, PresentTargetKind,
};

pub const STARFISH_VIDEO_CODECS: [Codec; 4] = [Codec::H264, Codec::Hevc, Codec::Vp9, Codec::Av1];
pub const DOLBY_VISION_CODECS: [Codec; 1] = [Codec::Hevc];
pub const HDR10_CODECS: [Codec; 3] = [Codec::Hevc, Codec::Vp9, Codec::Av1];

pub fn video_entry(codec: Codec, width: u32, height: u32) -> CodecCaps {
    let mut entry = CodecCaps::new(
        Media::Video,
        Direction::Decode,
        codec,
        Implementation::Hardware,
    );
    entry.max_width = width;
    entry.max_height = height;
    entry.max_instances = 1;
    entry.output = OutputModes::present_only(PresentCaps {
        targets: vec![PresentTargetKind::Layer],
        clocks: vec![ClockOwner::Platform],
    });
    entry
}

pub fn audio_entry(codec: Codec, rates: &[u32], channels: u16) -> CodecCaps {
    let mut entry = CodecCaps::new(
        Media::Audio,
        Direction::Decode,
        codec,
        Implementation::Hardware,
    );
    entry.sample_rates = rates.to_vec();
    entry.max_channels = channels;
    entry.max_instances = 1;
    entry.output = OutputModes::present_only(PresentCaps {
        targets: vec![PresentTargetKind::Default],
        clocks: vec![ClockOwner::Platform],
    });
    entry
}

fn hdr_formats(
    codec: &Codec,
    display: &Result<DisplayConfig, String>,
) -> (Vec<HdrFormat>, Option<String>) {
    let Ok(display) = display else {
        return (
            Vec::new(),
            Some(format!(
                "HDR and Dolby Vision support were not read: {}",
                display
                    .as_ref()
                    .err()
                    .map(String::as_str)
                    .unwrap_or_default()
            )),
        );
    };
    let mut out = Vec::new();
    if display.hdr == Some(true) && HDR10_CODECS.contains(codec) {
        out.push(HdrFormat::Hdr10);
    }
    if display.dolby_vision == Some(true) && DOLBY_VISION_CODECS.contains(codec) {
        out.push(HdrFormat::DolbyVision);
    }
    (out, None)
}

pub fn starfish_video_entries(reading: &DeviceReading) -> Vec<CodecCaps> {
    STARFISH_VIDEO_CODECS
        .iter()
        .map(|codec| {
            let (limit, why) = match &reading.codec_file {
                Ok(file) => match file.video(codec) {
                    Some(v) => (Some((v.max_width, v.max_height, v.max_frame_rate)), None),
                    None => (None, Some(format!("{CODEC_FILE} does not list {codec}"))),
                },
                Err(e) => (None, Some(format!("the TV's codec list was not read: {e}"))),
            };
            let (w, h, fps) = limit.unwrap_or_default();
            let mut entry = video_entry(codec.clone(), w, h);
            entry.max_frame_rate = fps;
            let (hdr, hdr_why) = hdr_formats(codec, &reading.display);
            entry.hdr = hdr;
            entry.unverified = match (why, hdr_why) {
                (Some(a), Some(b)) => Some(format!("{a}; {b}")),
                (a, b) => a.or(b),
            };
            entry
        })
        .filter(|e| !matches!(&reading.codec_file, Ok(file) if file.video(&e.codec).is_none()))
        .collect()
}

pub fn starfish_audio_entries(reading: &DeviceReading) -> Vec<CodecCaps> {
    AudioFormat::ALL
        .into_iter()
        .filter_map(|format| {
            let (channels, why) = match &reading.codec_file {
                Ok(file) => (file.audio(format.file_name())?.channels, None),
                Err(e) => (0, Some(format!("the TV's codec list was not read: {e}"))),
            };
            let mut entry = audio_entry(format.codec(), format.sample_rates(), channels);
            entry.unverified = why;
            if format.carries_object_audio() {
                entry.object_audio = reading.display.as_ref().ok().and_then(|d| d.dolby_atmos);
            }
            Some(entry)
        })
        .collect()
}

pub fn pcm_channel_limit(file: &CodecFile) -> Option<u16> {
    file.audio(AudioFormat::Pcm.file_name()).map(|a| a.channels)
}

pub fn summary(reading: &DeviceReading) -> String {
    let file = match &reading.codec_file {
        Ok(f) => format!(
            "codec list: {} video, audio {}",
            f.video.len(),
            f.audio
                .iter()
                .map(|a| format!("{} {}", a.name, a.channels))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Err(e) => format!("codec list not read: {e}"),
    };
    let display = match &reading.display {
        Ok(d) => format!(
            "hdr {:?}, dolby vision {:?}, dolby atmos {:?}",
            d.hdr, d.dolby_vision, d.dolby_atmos
        ),
        Err(e) => format!("display config not read: {e}"),
    };
    format!("{file}; {display}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::webos::device::{parse_codec_file, parse_configs};

    fn c4() -> DeviceReading {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/webos/c4/");
        let read = |n: &str| std::fs::read_to_string(format!("{dir}{n}")).unwrap();
        DeviceReading {
            codec_file: parse_codec_file(&read("device_codec_capability_config.json"))
                .map_err(|e| e.to_string()),
            display: parse_configs(&read("getConfigs.json")).map_err(|e| e.to_string()),
        }
    }

    fn unread() -> DeviceReading {
        DeviceReading {
            codec_file: Err("no such file".into()),
            display: Err("no luna-send".into()),
        }
    }

    fn audio(entries: &[CodecCaps], format: AudioFormat) -> Option<&CodecCaps> {
        entries.iter().find(|e| e.codec == format.codec())
    }

    #[test]
    fn the_c4_offers_the_audio_its_codec_list_names_with_its_channels() {
        let entries = starfish_audio_entries(&c4());
        let ch = |f| audio(&entries, f).map(|e| e.max_channels);
        assert_eq!(ch(AudioFormat::Pcm), Some(2));
        assert_eq!(ch(AudioFormat::Ac3), Some(6));
        assert_eq!(ch(AudioFormat::Eac3), Some(8));
        assert_eq!(ch(AudioFormat::Dts), Some(6));
        assert!(entries.iter().all(|e| e.unverified.is_none()));
        assert_eq!(
            audio(&entries, AudioFormat::Eac3).unwrap().object_audio,
            Some(true)
        );
        assert_eq!(
            audio(&entries, AudioFormat::Ac3).unwrap().object_audio,
            None
        );
    }

    #[test]
    fn a_format_the_codec_list_leaves_out_is_not_offered() {
        let mut reading = c4();
        if let Ok(file) = &mut reading.codec_file {
            file.audio.retain(|a| a.name != "DTS");
        }
        assert!(audio(&starfish_audio_entries(&reading), AudioFormat::Dts).is_none());
    }

    #[test]
    fn an_unread_tv_offers_every_format_as_unverified_with_the_reason() {
        let entries = starfish_audio_entries(&unread());
        assert_eq!(entries.len(), AudioFormat::ALL.len());
        for e in &entries {
            assert_eq!(e.max_channels, 0);
            assert!(e.unverified.as_deref().unwrap().contains("no such file"));
            assert_eq!(e.object_audio, None);
        }
        let video = starfish_video_entries(&unread());
        assert_eq!(video.len(), STARFISH_VIDEO_CODECS.len());
        for e in &video {
            assert_eq!((e.max_width, e.max_height), (0, 0));
            assert!(e.hdr.is_empty());
            let why = e.unverified.as_deref().unwrap();
            assert!(
                why.contains("no such file") && why.contains("no luna-send"),
                "{why}"
            );
        }
    }

    #[test]
    fn the_c4_video_limits_and_dolby_vision_come_from_the_tv() {
        let video = starfish_video_entries(&c4());
        let hevc = video.iter().find(|e| e.codec == Codec::Hevc).unwrap();
        assert_eq!(
            (hevc.max_width, hevc.max_height, hevc.max_frame_rate),
            (4096, 2304, 120)
        );
        assert_eq!(hevc.hdr, vec![HdrFormat::Hdr10, HdrFormat::DolbyVision]);
        let h264 = video.iter().find(|e| e.codec == Codec::H264).unwrap();
        assert!(h264.hdr.is_empty());
        assert!(video.iter().all(|e| e.unverified.is_none()));
    }

    #[test]
    fn a_tv_without_dolby_vision_lists_none_and_a_missing_flag_lists_none() {
        let mut reading = c4();
        reading.display = Ok(DisplayConfig {
            hdr: Some(true),
            dolby_vision: Some(false),
            dolby_atmos: None,
        });
        let video = starfish_video_entries(&reading);
        let hevc = video.iter().find(|e| e.codec == Codec::Hevc).unwrap();
        assert_eq!(hevc.hdr, vec![HdrFormat::Hdr10]);
        reading.display = Ok(DisplayConfig::default());
        let video = starfish_video_entries(&reading);
        assert!(video.iter().all(|e| e.hdr.is_empty()));
        assert_eq!(
            audio(&starfish_audio_entries(&reading), AudioFormat::Eac3)
                .unwrap()
                .object_audio,
            None
        );
    }

    #[test]
    fn the_summary_names_what_was_read_and_what_was_not() {
        assert!(summary(&c4()).contains("EAC3 8"));
        assert!(summary(&unread()).contains("codec list not read: no such file"));
    }
}
