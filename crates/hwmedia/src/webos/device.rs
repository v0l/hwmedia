use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::sink::{Bitstream, Eld, OutputKind, Reading, Sink, SinkReading};
use crate::webos::luna_bus;
use crate::{Codec, Error, Layer, Result};

pub const CODEC_FILE: &str = "/etc/umediaserver/device_codec_capability_config.json";
pub const CODEC_FILE_ENV: &str = "HWMEDIA_WEBOS_CODEC_FILE";
pub const LUNA_SEND: &str = "luna-send";
pub const LUNA_SEND_ENV: &str = "HWMEDIA_WEBOS_LUNA_SEND";
pub const LUNA_REPLY_DEADLINE: Duration = Duration::from_secs(2);
const LUNA_POLL: Duration = Duration::from_millis(5);

pub const CONFIGS_URI: &str = "luna://com.webos.service.config/getConfigs";
pub const ARC_STATE_URI: &str = "luna://com.webos.service.arccontroller/getARCState";
pub const SOUND_OUTPUT_URI: &str = "luna://com.webos.service.audio/getSoundOutput";

pub const CONFIG_SUPPORT_HDR: &str = "tv.model.supportHDR";
pub const CONFIG_SUPPORT_DOLBY_VISION: &str = "tv.model.supportDolbyVisionHDR";
pub const CONFIG_DOLBY_HDR_CONTENTS: &str = "tv.config.supportDolbyHDRContents";
pub const CONFIG_DOLBY_ATMOS: &str = "tv.config.supportDolbyTVATMOS";
pub const CONFIG_NAMES: [&str; 4] = [
    CONFIG_SUPPORT_HDR,
    CONFIG_SUPPORT_DOLBY_VISION,
    CONFIG_DOLBY_HDR_CONTENTS,
    CONFIG_DOLBY_ATMOS,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoLimit {
    pub name: String,
    pub codec: Option<Codec>,
    pub max_width: u32,
    pub max_height: u32,
    pub max_frame_rate: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioLimit {
    pub name: String,
    pub channels: u16,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CodecFile {
    pub video: Vec<VideoLimit>,
    pub audio: Vec<AudioLimit>,
}

impl CodecFile {
    pub fn audio(&self, name: &str) -> Option<&AudioLimit> {
        self.audio
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(name))
    }

    pub fn video(&self, codec: &Codec) -> Option<VideoLimit> {
        self.video
            .iter()
            .filter(|v| v.codec.as_ref() == Some(codec))
            .max_by_key(|v| {
                (
                    u64::from(v.max_width) * u64::from(v.max_height),
                    v.max_frame_rate,
                )
            })
            .cloned()
    }
}

pub fn video_codec_of(name: &str) -> Option<Codec> {
    match name.to_ascii_uppercase().as_str() {
        "H.264" | "H264" | "AVC" => Some(Codec::H264),
        "H.265" | "H265" | "HEVC" => Some(Codec::Hevc),
        "VP8" => Some(Codec::Vp8),
        "VP9" => Some(Codec::Vp9),
        "AV1" => Some(Codec::Av1),
        _ => None,
    }
}

fn json(text: &str, source: &str) -> Result<Value> {
    serde_json::from_str(text)
        .map_err(|e| Error::unsupported(Layer::Backend, format!("{source} is not JSON: {e}")))
}

fn uint(v: &Value, key: &str) -> u32 {
    v.get(key)
        .and_then(Value::as_u64)
        .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX))
}

pub fn parse_codec_file(text: &str) -> Result<CodecFile> {
    let root = json(text, CODEC_FILE)?;
    let list = |key: &str| {
        root.get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let name = |v: &Value| v.get("name").and_then(Value::as_str).map(str::to_string);
    let video = list("videoCodecs")
        .iter()
        .filter_map(|v| {
            let name = name(v)?;
            Some(VideoLimit {
                codec: video_codec_of(&name),
                name,
                max_width: uint(v, "maxWidth"),
                max_height: uint(v, "maxHeight"),
                max_frame_rate: uint(v, "maxFrameRate"),
            })
        })
        .collect();
    let audio = list("audioCodecs")
        .iter()
        .filter_map(|v| {
            Some(AudioLimit {
                name: name(v)?,
                channels: u16::try_from(uint(v, "channels")).unwrap_or(u16::MAX),
            })
        })
        .collect();
    let file = CodecFile { video, audio };
    if file.video.is_empty() && file.audio.is_empty() {
        return Err(Error::unsupported(
            Layer::Backend,
            format!("{CODEC_FILE} lists no videoCodecs and no audioCodecs"),
        ));
    }
    Ok(file)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisplayConfig {
    pub hdr: Option<bool>,
    pub dolby_vision: Option<bool>,
    pub dolby_atmos: Option<bool>,
}

fn returned(root: &Value, source: &str) -> Result<()> {
    if root.get("returnValue").and_then(Value::as_bool) == Some(false) {
        let why = root
            .get("errorText")
            .and_then(Value::as_str)
            .unwrap_or("no errorText");
        return Err(Error::unsupported(
            Layer::Backend,
            format!("{source} refused: {why}"),
        ));
    }
    Ok(())
}

pub fn parse_configs(text: &str) -> Result<DisplayConfig> {
    let root = json(text, CONFIGS_URI)?;
    returned(&root, CONFIGS_URI)?;
    let configs = root.get("configs");
    let flag = |key: &str| configs.and_then(|c| c.get(key)).and_then(Value::as_bool);
    let dolby_vision = match (
        flag(CONFIG_SUPPORT_DOLBY_VISION),
        flag(CONFIG_DOLBY_HDR_CONTENTS),
    ) {
        (Some(model), Some(contents)) => Some(model && contents),
        (Some(false), None) | (None, Some(false)) => Some(false),
        _ => None,
    };
    Ok(DisplayConfig {
        hdr: flag(CONFIG_SUPPORT_HDR),
        dolby_vision,
        dolby_atmos: flag(CONFIG_DOLBY_ATMOS),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SoundOutput {
    TvSpeaker,
    Arc,
    Optical,
    Bluetooth,
    Other(String),
}

impl SoundOutput {
    pub fn of(name: &str) -> SoundOutput {
        match name {
            "tv_speaker" | "tv_speaker_headphone" => SoundOutput::TvSpeaker,
            "external_arc" => SoundOutput::Arc,
            "external_optical" => SoundOutput::Optical,
            n if n.starts_with("bt_") || n.contains("bluetooth") => SoundOutput::Bluetooth,
            other => SoundOutput::Other(other.to_string()),
        }
    }
}

pub fn parse_sound_output(text: &str) -> Result<SoundOutput> {
    let root = json(text, SOUND_OUTPUT_URI)?;
    returned(&root, SOUND_OUTPUT_URI)?;
    root.get("soundOutput")
        .and_then(Value::as_str)
        .map(SoundOutput::of)
        .ok_or_else(|| {
            Error::unsupported(
                Layer::Backend,
                format!("{SOUND_OUTPUT_URI} has no soundOutput"),
            )
        })
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArcState {
    pub activation: String,
    pub sads: Vec<[u8; 3]>,
    pub object_audio: Option<bool>,
}

fn sad_of(hex: &str) -> Option<[u8; 3]> {
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

pub fn parse_arc_state(text: &str) -> Result<ArcState> {
    let root = json(text, ARC_STATE_URI)?;
    returned(&root, ARC_STATE_URI)?;
    let sads = root
        .get("advancedEarcCapability")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| e.get("hexSAD").and_then(Value::as_str).and_then(sad_of))
        .collect();
    Ok(ArcState {
        activation: root
            .get("arcActivation")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        sads,
        object_audio: root.get("earcATMOS").and_then(Value::as_bool),
    })
}

#[derive(Clone, Debug)]
pub struct DeviceReading {
    pub codec_file: std::result::Result<CodecFile, String>,
    pub display: std::result::Result<DisplayConfig, String>,
}

#[derive(Clone, Debug)]
pub struct SoundReading {
    pub output: std::result::Result<SoundOutput, String>,
    pub arc: std::result::Result<ArcState, String>,
    pub route: Option<&'static str>,
}

pub fn codec_file_path() -> String {
    std::env::var(CODEC_FILE_ENV).unwrap_or_else(|_| CODEC_FILE.to_string())
}

fn read_codec_file() -> std::result::Result<CodecFile, String> {
    let path = codec_file_path();
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
    parse_codec_file(&text).map_err(|e| e.to_string())
}

pub const ROUTE_BUS: &str = "luna bus (libluna-service2)";
pub const ROUTE_SEND: &str = "luna-send";

pub fn luna_call(uri: &str, body: &str) -> std::result::Result<String, String> {
    luna_call_routed(uri, body).map(|(text, _)| text)
}

pub fn luna_call_routed(
    uri: &str,
    body: &str,
) -> std::result::Result<(String, &'static str), String> {
    match luna_bus::call(uri, body, LUNA_REPLY_DEADLINE, LUNA_POLL) {
        Ok(text) => Ok((text, ROUTE_BUS)),
        Err(bus) => luna_send_call(uri, body)
            .map(|text| (text, ROUTE_SEND))
            .map_err(|send| format!("{bus}; {send}")),
    }
}

fn luna_send_call(uri: &str, body: &str) -> std::result::Result<String, String> {
    let program = std::env::var(LUNA_SEND_ENV).unwrap_or_else(|_| LUNA_SEND.to_string());
    luna_call_with(&program, uri, body)
}

fn luna_call_with(program: &str, uri: &str, body: &str) -> std::result::Result<String, String> {
    let mut child = Command::new(program)
        .args(["-n", "1", uri, body])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{program} {uri}: {e}"))?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() >= LUNA_REPLY_DEADLINE => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "{uri} gave no reply in {} ms",
                    LUNA_REPLY_DEADLINE.as_millis()
                ));
            }
            Ok(None) => std::thread::sleep(LUNA_POLL),
            Err(e) => return Err(format!("{uri}: {e}")),
        }
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("{uri}: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if text.is_empty() {
        return Err(format!("{uri} gave an empty reply"));
    }
    Ok(text)
}

pub fn configs_body() -> String {
    let names: Vec<String> = CONFIG_NAMES.iter().map(|n| format!("\"{n}\"")).collect();
    format!("{{\"configNames\":[{}]}}", names.join(","))
}

pub fn read_device() -> DeviceReading {
    DeviceReading {
        codec_file: read_codec_file(),
        display: luna_call(CONFIGS_URI, &configs_body())
            .and_then(|t| parse_configs(&t).map_err(|e| e.to_string())),
    }
}

pub fn read_sound() -> SoundReading {
    let mut route = None;
    let mut read = |uri: &str| {
        luna_call_routed(uri, "{}").map(|(text, via)| {
            route = Some(via);
            text
        })
    };
    let output =
        read(SOUND_OUTPUT_URI).and_then(|t| parse_sound_output(&t).map_err(|e| e.to_string()));
    let arc = read(ARC_STATE_URI).and_then(|t| parse_arc_state(&t).map_err(|e| e.to_string()));
    SoundReading { output, arc, route }
}

fn source_of(uri: &str, route: Option<&str>) -> String {
    match route {
        Some(route) => format!("{uri} via {route}"),
        None => uri.to_string(),
    }
}

pub fn sink_from(reading: &SoundReading) -> SinkReading {
    let output = match &reading.output {
        Ok(o) => o,
        Err(why) => return Reading::Unread(format!("the sound output was not read: {why}")),
    };
    let sink = |kind: OutputKind, name: &str, bitstream: Bitstream| {
        Reading::Read(Sink {
            name: name.to_string(),
            kind,
            source: source_of(SOUND_OUTPUT_URI, reading.route),
            profile: None,
            bitstream,
        })
    };
    match output {
        SoundOutput::TvSpeaker => sink(
            OutputKind::Speakers,
            "TV speakers",
            Bitstream::Absent("webOS reports the TV speakers as the sound output".into()),
        ),
        SoundOutput::Bluetooth => sink(
            OutputKind::Bluetooth,
            "Bluetooth",
            Bitstream::Absent("webOS reports a Bluetooth sound output".into()),
        ),
        SoundOutput::Optical => sink(
            OutputKind::Spdif,
            "optical",
            Bitstream::Unread("webOS does not say what the optical receiver accepts".into()),
        ),
        SoundOutput::Other(name) => {
            Reading::Unread(format!("webOS sound output {name} is not known"))
        }
        SoundOutput::Arc => match &reading.arc {
            Err(why) => Reading::Unread(format!("the ARC state was not read: {why}")),
            Ok(arc) => arc_sink(arc, reading.route),
        },
    }
}

fn arc_sink(arc: &ArcState, route: Option<&str>) -> SinkReading {
    let name = if arc.activation.is_empty() {
        "ARC"
    } else {
        &arc.activation
    };
    let eld = Eld::from_sad_bytes(name, arc.sads.concat());
    let mut reading = Sink::from_eld(
        OutputKind::Hdmi,
        name,
        &source_of(ARC_STATE_URI, route),
        &eld,
    );
    if let (Reading::Read(sink), Some(false)) = (&mut reading, arc.object_audio) {
        if let Bitstream::Listed(entries) = &mut sink.bitstream {
            for entry in entries {
                if entry.object_audio == Reading::Read(true) {
                    entry.object_audio = Reading::Read(false);
                }
            }
        }
    }
    reading
}

pub fn sink() -> SinkReading {
    sink_from(&read_sound())
}

#[cfg(test)]
mod tests {
    use super::*;

    const C4: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/webos/c4/");

    fn c4(name: &str) -> String {
        std::fs::read_to_string(format!("{C4}{name}")).unwrap()
    }

    #[test]
    fn the_c4_codec_file_lists_its_audio_channels_and_video_limits() {
        let file = parse_codec_file(&c4("device_codec_capability_config.json")).unwrap();
        let ch = |n: &str| file.audio(n).map(|a| a.channels);
        assert_eq!(ch("PCM"), Some(2));
        assert_eq!(ch("AC3"), Some(6));
        assert_eq!(ch("EAC3"), Some(8));
        assert_eq!(ch("DTS"), Some(6));
        assert_eq!(ch("TRUEHD"), None);
        let hevc = file.video(&Codec::Hevc).unwrap();
        assert_eq!(
            (hevc.max_width, hevc.max_height, hevc.max_frame_rate),
            (4096, 2304, 120)
        );
        let av1 = file.video(&Codec::Av1).unwrap();
        assert_eq!((av1.max_width, av1.max_height), (4096, 2304));
        assert!(file.video(&Codec::ProRes).is_none());
    }

    #[test]
    fn a_codec_file_that_is_not_json_or_lists_nothing_is_refused_with_the_reason() {
        assert!(parse_codec_file("not json")
            .unwrap_err()
            .to_string()
            .contains("not JSON"));
        assert!(parse_codec_file("{}")
            .unwrap_err()
            .to_string()
            .contains("lists no"));
    }

    #[test]
    fn the_c4_configs_say_dolby_vision_hdr_and_atmos() {
        let d = parse_configs(&c4("getConfigs.json")).unwrap();
        assert_eq!(d.hdr, Some(true));
        assert_eq!(d.dolby_vision, Some(true));
        assert_eq!(d.dolby_atmos, Some(true));
    }

    #[test]
    fn dolby_vision_needs_both_the_model_and_the_content_flag_and_missing_is_unknown() {
        let body = |c: &str| format!("{{\"returnValue\":true,\"configs\":{{{c}}}}}");
        let dv = |c: &str| parse_configs(&body(c)).unwrap().dolby_vision;
        assert_eq!(dv(""), None);
        assert_eq!(dv("\"tv.model.supportDolbyVisionHDR\":true"), None);
        assert_eq!(dv("\"tv.model.supportDolbyVisionHDR\":false"), Some(false));
        assert_eq!(
            dv("\"tv.model.supportDolbyVisionHDR\":true,\"tv.config.supportDolbyHDRContents\":false"),
            Some(false)
        );
        assert!(
            parse_configs("{\"returnValue\":false,\"errorText\":\"denied\"}")
                .unwrap_err()
                .to_string()
                .contains("denied")
        );
    }

    #[test]
    fn the_c4_sound_goes_to_earc_with_its_receiver_sads() {
        assert_eq!(
            parse_sound_output(&c4("getSoundOutput.json")).unwrap(),
            SoundOutput::Arc
        );
        let arc = parse_arc_state(&c4("getARCState.json")).unwrap();
        assert_eq!(arc.activation, "eARC");
        assert_eq!(arc.object_audio, Some(true));
        assert!(arc.sads.contains(&[0x57, 0x06, 0x03]));
        assert!(arc.sads.contains(&[0x67, 0x7e, 0x03]));
        assert_eq!(arc.sads.len(), 11);
    }

    fn c4_sound() -> SoundReading {
        SoundReading {
            output: parse_sound_output(&c4("getSoundOutput.json")).map_err(|e| e.to_string()),
            arc: parse_arc_state(&c4("getARCState.json")).map_err(|e| e.to_string()),
            route: Some(ROUTE_BUS),
        }
    }

    #[test]
    fn the_c4_neutral_reading_lists_the_receiver_formats_through_the_one_sad_parser() {
        use crate::sink::EldFormat;
        let reading = sink_from(&c4_sound());
        let sink = reading.read().unwrap();
        assert_eq!(sink.kind, OutputKind::Hdmi);
        assert_eq!(sink.name, "eARC");
        let ac3 = sink.entry(EldFormat::Ac3).unwrap();
        assert_eq!(ac3.max_channels, 6);
        assert_eq!(ac3.sample_rates, vec![32_000, 44_100, 48_000]);
        assert_eq!(ac3.object_audio, Reading::Read(false));
        let eac3 = sink.entry(EldFormat::Eac3).unwrap();
        assert_eq!(eac3.max_channels, 8);
        assert_eq!(eac3.object_audio, Reading::Read(true));
        let truehd = sink.entry(EldFormat::TrueHd).unwrap();
        assert_eq!(truehd.max_channels, 8);
        assert_eq!(
            truehd.sample_rates,
            vec![44_100, 48_000, 88_200, 96_000, 176_400, 192_000]
        );
        assert_eq!(truehd.object_audio, Reading::Read(true));
        assert!(sink.entry(EldFormat::DtsHd).unwrap().object_audio == Reading::Read(true));
    }

    #[test]
    fn an_arc_link_that_says_no_object_audio_overrides_the_descriptor_flags() {
        use crate::sink::EldFormat;
        let mut sound = c4_sound();
        sound.arc.as_mut().unwrap().object_audio = Some(false);
        let reading = sink_from(&sound);
        let sink = reading.read().unwrap();
        assert_eq!(
            sink.entry(EldFormat::Eac3).unwrap().object_audio,
            Reading::Read(false)
        );
    }

    #[test]
    fn every_webos_sound_output_maps_to_a_kind_or_a_reason() {
        let arc = Ok(ArcState::default());
        let cases = [
            (SoundOutput::TvSpeaker, Some(OutputKind::Speakers)),
            (SoundOutput::Bluetooth, Some(OutputKind::Bluetooth)),
            (SoundOutput::Optical, Some(OutputKind::Spdif)),
            (SoundOutput::Arc, Some(OutputKind::Hdmi)),
            (SoundOutput::Other("lineout".into()), None),
        ];
        for (output, kind) in cases {
            let reading = sink_from(&SoundReading {
                output: Ok(output.clone()),
                arc: arc.clone(),
                route: None,
            });
            match kind {
                Some(kind) => assert_eq!(reading.read().unwrap().kind, kind, "{output:?}"),
                None => assert!(reading.unread_reason().unwrap().contains("lineout")),
            }
        }
    }

    #[test]
    fn speakers_and_bluetooth_say_there_is_no_bitstream_and_optical_says_it_was_not_read() {
        let of = |output| {
            sink_from(&SoundReading {
                output: Ok(output),
                arc: Err("not asked".into()),
                route: None,
            })
        };
        for output in [SoundOutput::TvSpeaker, SoundOutput::Bluetooth] {
            let reading = of(output);
            assert!(matches!(
                reading.read().unwrap().bitstream,
                Bitstream::Absent(_)
            ));
        }
        let reading = of(SoundOutput::Optical);
        assert!(matches!(
            reading.read().unwrap().bitstream,
            Bitstream::Unread(_)
        ));
    }

    #[test]
    fn an_unread_tv_gives_the_reason_not_a_default() {
        let reading = sink_from(&SoundReading {
            output: Err("no luna-send".into()),
            arc: Err("no luna-send".into()),
            route: None,
        });
        assert!(reading.unread_reason().unwrap().contains("no luna-send"));
        let reading = sink_from(&SoundReading {
            output: Ok(SoundOutput::Arc),
            arc: Err("timeout".into()),
            route: None,
        });
        assert!(reading.unread_reason().unwrap().contains("timeout"));
    }

    #[test]
    fn sound_output_names_map_to_kinds() {
        assert_eq!(SoundOutput::of("tv_speaker"), SoundOutput::TvSpeaker);
        assert_eq!(SoundOutput::of("external_optical"), SoundOutput::Optical);
        assert_eq!(SoundOutput::of("bt_soundbar"), SoundOutput::Bluetooth);
        assert_eq!(
            SoundOutput::of("lineout"),
            SoundOutput::Other("lineout".into())
        );
        assert_eq!(sad_of("57060"), None);
        assert_eq!(sad_of("zz0603"), None);
    }

    #[test]
    fn a_missing_luna_send_is_a_reason_not_a_panic() {
        let why = luna_call_with("/nonexistent/luna-send", CONFIGS_URI, "{}").unwrap_err();
        assert!(why.contains(CONFIGS_URI), "{why}");
        let why = luna_call_with("true", CONFIGS_URI, "{}").unwrap_err();
        assert!(why.contains("empty reply"), "{why}");
    }

    #[test]
    fn a_refused_bus_and_a_missing_luna_send_both_show_in_the_reason() {
        std::env::set_var(LUNA_SEND_ENV, "/nonexistent/luna-send");
        let why = luna_call_routed(SOUND_OUTPUT_URI, "{}").unwrap_err();
        std::env::remove_var(LUNA_SEND_ENV);
        assert!(why.contains("libluna-service2"), "{why}");
        assert!(why.contains("/nonexistent/luna-send"), "{why}");
    }

    #[test]
    fn the_route_that_answered_is_in_the_sink_source() {
        let Reading::Read(sink) = sink_from(&c4_sound()) else {
            panic!("c4 sink unread");
        };
        assert!(sink.source.contains(ROUTE_BUS), "{}", sink.source);
    }
}
