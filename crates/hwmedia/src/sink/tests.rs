use std::path::Path;

use super::platform::{Platform, read_on};

use super::*;

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/sink")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn sad(coding: u8, channels: u8, rates: u8, detail: u8) -> [u8; 3] {
    [(coding << 3) | (channels - 1), rates, detail]
}

fn marantz() -> Eld {
    Eld::parse_proc_text(&fixture("linux_marantz_avr_2019.eld"))
}

#[test]
fn a_stereo_monitor_eld_from_proc_lists_stereo_pcm_only() {
    let eld = Eld::parse_proc_text(&fixture("linux_stereo_monitor.eld"));
    assert!(eld.connected);
    assert_eq!(eld.monitor_name, "DP MONITOR");
    assert_eq!(eld.sads, vec![(1 << 3) | 1, 0x07, 0]);
    assert!(eld.bitstreams().is_empty());
    assert_eq!(eld.layout(), EldLayout::Stereo);
}

#[test]
fn a_receiver_eld_from_proc_lists_every_bitstream() {
    let eld = marantz();
    assert_eq!(eld.monitor_name, "Marantz AVR");
    assert_eq!(
        eld.bitstreams(),
        vec![
            EldFormat::Dts,
            EldFormat::Ac3,
            EldFormat::DtsHd,
            EldFormat::Eac3,
            EldFormat::TrueHd
        ]
    );
    assert_eq!(eld.layout(), EldLayout::Surround71);
    assert_eq!(eld.detail, DescriptorDetail::Dropped);
}

#[test]
fn an_unplugged_port_is_not_connected_and_the_flags_are_readable() {
    let text = fixture("linux_unplugged.eld");
    let eld = Eld::parse_proc_text(&text);
    assert!(!eld.connected);
    assert_eq!(Eld::parse_proc(&text), None);
    assert_eq!(Eld::proc_monitor_present(&text), Some(false));
    assert_eq!(
        Eld::proc_monitor_present(&fixture("linux_marantz_avr_2019.eld")),
        Some(true)
    );
    assert!(Eld::parse_proc(&fixture("linux_marantz_avr_2019.eld")).is_some());
    assert_eq!(Eld::parse_proc(""), None);
}

#[test]
fn a_binary_eld_gives_its_name_and_descriptors() {
    let name = b"AVR";
    let sads = [sad(1, 8, 0x7f, 0), sad(10, 8, 0x06, 0)].concat();
    let mut baseline = vec![0u8; 16];
    baseline[0] = name.len() as u8;
    baseline[1] = ((sads.len() / 3) as u8) << 4;
    baseline.extend_from_slice(name);
    baseline.extend_from_slice(&sads);
    while !baseline.len().is_multiple_of(4) {
        baseline.push(0);
    }
    let mut eld = vec![2 << 3, 0, (baseline.len() / 4) as u8, 0];
    eld.extend_from_slice(&baseline);
    let parsed = Eld::parse_binary(&eld).unwrap();
    assert_eq!(parsed.monitor_name, "AVR");
    assert_eq!(parsed.sads, sads);
    assert_eq!(parsed.bitstreams(), vec![EldFormat::Eac3]);
    assert_eq!(Eld::parse_binary(&eld[..10]), None);
    assert_eq!(Eld::parse_binary(&[0u8; 20]), None);
}

#[test]
fn descriptors_are_typed_with_channels_and_rates() {
    let sads = marantz().descriptors();
    assert_eq!(sads[0].format, EldFormat::Lpcm);
    assert_eq!(sads[0].max_channels, 8);
    assert_eq!(sads[0].rates_hz.len(), 7);
    assert_eq!(sads[1].format, EldFormat::Dts);
    assert_eq!(sads[5].format, EldFormat::TrueHd);
    assert!(marantz().accepts(EldFormat::TrueHd));
    assert!(!marantz().accepts(EldFormat::Mp3));
}

#[test]
fn speakers_and_sync_delay_come_from_the_proc_text() {
    let text = "monitor_present\t\t1\neld_valid\t\t1\nmonitor_name\t\tAVR\naudio_sync_delay\t40\nspeakers\t\t[0x4f] FL/FR LFE FC RL/RR RLC/RRC\nsad_count\t\t1\nsad0_coding_type\t[0x1] LPCM\nsad0_channels\t\t8\nsad0_rates\t\t[0xe0] 32000 44100 48000\n";
    let eld = Eld::parse_proc_text(text);
    assert_eq!(eld.audio_sync_delay_ms, 40);
    assert_eq!(eld.speakers, 0x4f);
    assert_eq!(eld.speaker_channels(), 8);
    assert_eq!(eld.layout(), EldLayout::Surround71);
}

#[test]
fn the_pcm_channel_limit_caps_the_layout_and_labels_read_like_the_screen() {
    let descriptor = |format, max_channels| EldSad {
        format,
        max_channels,
        rates_hz: vec![48_000],
        detail: 0,
    };
    let eld = Eld::from_descriptors(
        "AVR",
        true,
        0x4f,
        0,
        &[
            descriptor(EldFormat::Lpcm, 6),
            descriptor(EldFormat::Eac3, 8),
            descriptor(EldFormat::TrueHd, 8),
        ],
    );
    assert_eq!(eld.layout(), EldLayout::Surround51);
    assert_eq!(eld.accepts_summary(), "PCM 5.1, DD+, TrueHD");
    assert_eq!(eld.accepts_compact(), "PCM 5.1, DD+, TrueHD");
    assert_eq!(EldFormat::Eac3.label(), "Dolby Digital Plus");
    assert_eq!(EldLayout::from_channels(7), EldLayout::Surround51);
    assert_eq!(EldLayout::Surround71.channels(), 8);
    assert_eq!(EldLayout::Surround71.label(), "7.1");
}

#[test]
fn an_edid_audio_block_gives_the_name_speakers_and_descriptors() {
    let sads: Vec<u8> = [sad(1, 8, 0x7f, 7), sad(10, 8, 0x06, 1)].concat();
    let mut base = vec![0u8; 128];
    base[54..58].copy_from_slice(&[0, 0, 0, 0xfc]);
    let mut text = b"AV RECEIVER\n".to_vec();
    text.resize(13, b' ');
    base[59..72].copy_from_slice(&text);
    base[126] = 1;
    let mut cta = vec![0x02, 0x03, 0, 0x40, (1 << 5) | sads.len() as u8];
    cta.extend(&sads);
    cta.extend([(4 << 5) | 3, 0x4f, 0, 0]);
    cta[2] = cta.len() as u8;
    cta.resize(128, 0);
    base.extend(cta);
    let eld = Eld::from_edid(&base).expect("audio block");
    assert_eq!(eld.monitor_name, "AV RECEIVER");
    assert_eq!(eld.speaker_channels(), 8);
    assert_eq!(eld.detail, DescriptorDetail::Read);
    assert!(eld.descriptors()[1].object_audio());
    assert_eq!(Eld::from_edid(&[0u8; 128]), None);
}

#[test]
fn a_linux_receiver_reading_carries_channels_and_rates_as_the_platform_listed_them() {
    let reading = Sink::from_eld(OutputKind::Hdmi, "hdmi 0", "ELD", &marantz());
    let sink = reading.read().unwrap();
    let trueh = sink.entry(EldFormat::TrueHd).unwrap();
    assert_eq!(trueh.max_channels, 8);
    assert_eq!(
        trueh.sample_rates,
        vec![44_100, 48_000, 88_200, 96_000, 176_400, 192_000]
    );
    let ac3 = sink.entry(EldFormat::Ac3).unwrap();
    assert_eq!(ac3.max_channels, 6);
    assert_eq!(ac3.object_audio, Reading::Read(false));
}

#[test]
fn a_dropped_descriptor_byte_makes_object_audio_unread_with_the_reason() {
    let reading = Sink::from_eld(OutputKind::Hdmi, "hdmi 0", "ELD", &marantz());
    let sink = reading.read().unwrap();
    for format in [EldFormat::Eac3, EldFormat::DtsHd, EldFormat::TrueHd] {
        let why = sink.entry(format).unwrap().object_audio.unread_reason();
        assert!(
            why.unwrap().contains("drops the descriptor byte"),
            "{format:?}"
        );
    }
}

#[test]
fn an_unplugged_port_is_an_unread_sink_with_the_reason() {
    let eld = Eld::parse_proc_text(&fixture("linux_unplugged.eld"));
    let reading = Sink::from_eld(OutputKind::Hdmi, "hdmi 1", "ELD", &eld);
    assert!(
        reading
            .unread_reason()
            .unwrap()
            .contains("no connected sink")
    );
}

#[test]
fn repeated_descriptors_of_one_format_merge_to_the_widest() {
    let reading = Sink::from_eld(OutputKind::Hdmi, "hdmi 0", "ELD", &marantz());
    let sink = reading.read().unwrap();
    let dts_hd: Vec<_> = sink
        .entries()
        .iter()
        .filter(|e| e.format == EldFormat::DtsHd)
        .collect();
    assert_eq!(dts_hd.len(), 1);
}

#[test]
fn the_browser_has_no_bitstream_route_and_says_why() {
    let reading = browser_reading();
    let sink = reading.read().unwrap();
    assert_eq!(sink.kind, OutputKind::Browser);
    assert!(matches!(&sink.bitstream, Bitstream::Absent(why) if why.contains("no route")));
    assert!(fully_read(&reading));
}

#[test]
fn every_platform_reader_answers_with_a_sink_or_a_reason_never_a_guess() {
    for platform in Platform::ALL {
        let name = platform.name();
        match read_on(platform) {
            Reading::Unread(why) => assert!(!why.is_empty(), "{name}"),
            Reading::Read(sink) => {
                assert!(!sink.name.is_empty(), "{name}");
                assert!(!sink.source.is_empty(), "{name}");
                if let Bitstream::Listed(entries) = &sink.bitstream {
                    assert!(!entries.is_empty(), "{name}");
                }
            }
        }
    }
}

#[test]
fn every_eld_format_code_round_trips_and_has_a_label() {
    for code in 0u8..16 {
        let format = EldFormat::from_code(code);
        assert_eq!(format.code(), code);
        assert!(!format.label().is_empty());
    }
}

#[test]
fn text_and_json_name_every_unread_value() {
    let reading = Sink::from_eld(OutputKind::Hdmi, "hdmi 0", "ELD", &marantz());
    let text = text(&reading);
    assert!(
        text.contains("Dolby TrueHD (code 12): 8 channels"),
        "{text}"
    );
    assert!(
        text.contains("object audio unread (this reading drops"),
        "{text}"
    );
    let json = json(&reading);
    assert!(json.contains("\"object_audio\":{\"unread\":"), "{json}");
    assert!(json.starts_with("{\"name\":\"hdmi 0\""), "{json}");
}

const NAMED_FACTS: [(&str, &str); 14] = [
    (
        "SAD_EAC3_JOINT_OBJECT_CODING",
        "CTA-861 SAD byte 3 bit for E-AC-3 JOC",
    ),
    (
        "SAD_DTS_HD_DTS_X",
        "CTA-861 SAD byte 3 bit for DTS:X in DTS-HD",
    ),
    (
        "SAD_MAT_OBJECT_AUDIO",
        "CTA-861 SAD byte 3 bit for MAT object audio",
    ),
    (
        "SPEAKER_CHANNELS",
        "CTA-861 speaker allocation bits to channel counts",
    ),
    (
        "SAD_RATES_HZ",
        "CTA-861 SAD sample rate bits, a format fact",
    ),
    ("ELD_HEADER", "HDA ELD header length"),
    ("ELD_BASELINE_FIXED", "HDA ELD baseline fixed part length"),
    ("EDID_BLOCK", "EDID block size"),
    ("CTA_EXTENSION", "EDID CTA-861 extension tag"),
    ("CTA_BASIC_AUDIO", "CTA-861 basic audio flag"),
    ("CTA_FIRST_DATA_BLOCK", "CTA-861 first data block offset"),
    ("CTA_TAG_AUDIO", "CTA-861 audio data block tag"),
    ("CTA_TAG_SPEAKERS", "CTA-861 speaker data block tag"),
    ("EDID_DESCRIPTORS", "EDID descriptor offsets, EDID layout"),
];

const MORE_NAMED_FACTS: [(&str, &str); 20] = [
    (
        "CONTAINER_BITS",
        "IEC 61937 carries its frames in 16 bit stereo words on the link, IEC 60958",
    ),
    (
        "CHANNEL_MASKS",
        "WAVEFORMATEXTENSIBLE speaker masks for 2, 4, 6 and 8 channel carriers, ksmedia.h",
    ),
    (
        "FORM_FACTORS",
        "EndpointFormFactor values, mmdeviceapi.h, checked against the windows crate",
    ),
    (
        "OUTPUT_KINDS",
        "the one registry of output kinds each platform reader produces or refuses, with the reason",
    ),
    (
        "CODEC_PCM_ONLY",
        "HDA codec widget format names that mean linear PCM",
    ),
    (
        "SPDIF_NAME_MARKS",
        "ALSA PCM names that mark an S/PDIF device",
    ),
    (
        "NOT_RECORDED",
        "status a recorded reading returns for a property it never captured",
    ),
    (
        "FOURCC_LINEAR_PCM",
        "CoreAudio kAudioFormatLinearPCM four character code",
    ),
    (
        "AC3_IDS",
        "CoreAudio AC-3 physical format ids, 48 kHz IEC 60958",
    ),
    (
        "EAC3_IDS",
        "CoreAudio E-AC-3 physical format ids at 192 kHz, mpv issue 18783",
    ),
    (
        "TRUEHD_IDS",
        "CoreAudio MAT physical format ids at 768 kHz, mpv issue 18783",
    ),
    (
        "OBJECT_AUDIO_IDS",
        "CoreAudio ids that name Atmos, mpv issue 18783",
    ),
    ("ALL", "the platform list, shape only"),
    (
        "PROC_BITS",
        "ALSA hda_eld proc text bit positions of the SAD rates",
    ),
    ("EDID_DESCRIPTOR_LEN", "EDID descriptor length"),
    ("EDID_MONITOR_NAME", "EDID monitor name descriptor tag"),
    (
        "BASIC_AUDIO_SAD",
        "CTA-861 basic audio implies 2 channel PCM 32 44.1 48 kHz",
    ),
    (
        "DIRECT_PROFILES_API",
        "AudioManager.getDirectProfilesForAttributes was added in API 33",
    ),
    (
        "DEVICE_PROFILES_API",
        "AudioDeviceInfo.getAudioProfiles was added in API 31",
    ),
    (
        "DIRECT_PLAYBACK_API",
        "AudioTrack.isDirectPlaybackSupported was added in API 29",
    ),
];

#[test]
fn every_sink_literal_is_a_named_format_fact() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/sink");
    let mut found = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "rs") || path.ends_with("tests.rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let body = text.split("#[cfg(test)]").next().unwrap_or_default();
        for line in body.lines() {
            let line = line.trim_start();
            let line = line.strip_prefix("pub ").unwrap_or(line);
            if let Some((name, ty)) = line.strip_prefix("const ").and_then(|l| l.split_once(':')) {
                if !ty.trim_start().starts_with('&') {
                    found.push(name.trim().to_string());
                }
            }
        }
    }
    let known: Vec<&str> = NAMED_FACTS
        .iter()
        .chain(MORE_NAMED_FACTS.iter())
        .map(|(n, _)| *n)
        .collect();
    let unnamed: Vec<_> = found
        .iter()
        .filter(|n| !known.contains(&n.as_str()))
        .collect();
    assert!(
        unnamed.is_empty(),
        "literals without a named reason: {unnamed:?}"
    );
    for name in known {
        assert!(
            found.iter().any(|n| n == name),
            "{name} is gone, drop it from the list"
        );
    }
}

fn asound(name: &str) -> Vec<SinkReading> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sink/asound");
    let missing = root.join("no-drm");
    let dir = root.join(name);
    crate::sink::read_asound(&LinuxPaths {
        asound: &dir,
        drm: &missing,
    })
}

fn sinks(readings: &[SinkReading]) -> Vec<&Sink> {
    readings.iter().filter_map(|r| r.read()).collect()
}

fn unread(readings: &[SinkReading]) -> Vec<&str> {
    readings.iter().filter_map(|r| r.unread_reason()).collect()
}

#[test]
fn a_monitor_with_a_valid_eld_is_an_hdmi_sink_with_its_name_and_pcm() {
    let readings = asound("monitor");
    let sinks = sinks(&readings);
    assert_eq!(sinks.len(), 1);
    assert_eq!(sinks[0].kind, OutputKind::Hdmi);
    assert!(sinks[0].name.contains("DP MONITOR"), "{}", sinks[0].name);
    assert!(sinks[0].source.contains("eld#0.0"));
    assert_eq!(sinks[0].entry(EldFormat::Lpcm).unwrap().max_channels, 2);
    assert!(sinks[0].entry(EldFormat::Ac3).is_none());
}

#[test]
fn a_receiver_with_object_audio_lists_every_bitstream() {
    let readings = asound("receiver");
    let sinks = sinks(&readings);
    assert_eq!(sinks.len(), 1);
    let sink = sinks[0];
    assert_eq!(sink.kind, OutputKind::Hdmi);
    assert!(sink.entry(EldFormat::Ac3).is_some());
    assert!(sink.entry(EldFormat::Dts).is_some());
    assert_eq!(sink.entry(EldFormat::Eac3).unwrap().max_channels, 8);
    assert!(matches!(
        sink.entry(EldFormat::TrueHd).unwrap().object_audio,
        Reading::Unread(_)
    ));
}

#[test]
fn ports_without_a_monitor_are_one_unread_with_the_count() {
    let readings = asound("no_monitor");
    assert!(sinks(&readings).is_empty());
    let why = unread(&readings);
    assert_eq!(why.len(), 1);
    assert!(
        why[0].contains("2 of 2 HDMI ports have no monitor"),
        "{why:?}"
    );
}

#[test]
fn a_missing_asound_dir_is_unread_with_the_reason() {
    let readings = asound("does_not_exist");
    assert_eq!(readings.len(), 1);
    assert!(
        readings[0]
            .unread_reason()
            .unwrap()
            .contains("no ALSA here")
    );
}

#[test]
fn a_card_with_only_an_spdif_pcm_is_spdif_with_the_receiver_unread() {
    let readings = asound("spdif_only");
    let sinks = sinks(&readings);
    assert_eq!(sinks.len(), 1);
    assert_eq!(sinks[0].kind, OutputKind::Spdif);
    assert!(matches!(&sinks[0].bitstream, Bitstream::Unread(_)));
    assert!(!fully_read(&readings[0]));
}

#[test]
fn a_usb_card_is_usb_with_pcm_formats_only() {
    let readings = asound("usb_dac");
    let sinks = sinks(&readings);
    assert_eq!(sinks.len(), 1);
    assert_eq!(sinks[0].kind, OutputKind::Usb);
    assert!(sinks[0].name.contains("1235:8202"));
    assert!(matches!(&sinks[0].bitstream, Bitstream::Absent(why) if why.contains("linear PCM")));
}

#[test]
fn the_recorded_workstation_reads_usb_analogue_spdif_and_idle_hdmi() {
    let readings = asound("usb_audio_interface");
    let kinds: Vec<&OutputKind> = sinks(&readings).iter().map(|s| &s.kind).collect();
    assert!(kinds.contains(&&OutputKind::Usb));
    assert!(kinds.contains(&&OutputKind::Speakers));
    assert!(kinds.contains(&&OutputKind::Spdif));
    assert!(!kinds.contains(&&OutputKind::Hdmi));
    assert!(
        unread(&readings)
            .iter()
            .any(|w| w.contains("no monitor with audio"))
    );
}

#[test]
fn a_drm_edid_gives_the_hdmi_sink_the_descriptor_bytes() {
    let dir = std::env::temp_dir().join(format!("hwmedia-sink-drm-{}", std::process::id()));
    let connector = dir.join("card0-HDMI-A-1");
    std::fs::create_dir_all(&connector).unwrap();
    let sads: Vec<u8> = sad(10, 8, 0x06, 1).to_vec();
    let mut base = vec![0u8; 128];
    base[54..58].copy_from_slice(&[0, 0, 0, 0xfc]);
    let mut text = b"AV RECEIVER\n".to_vec();
    text.resize(13, b' ');
    base[59..72].copy_from_slice(&text);
    base[126] = 1;
    let mut cta = vec![0x02, 0x03, 0, 0x40, (1 << 5) | sads.len() as u8];
    cta.extend(&sads);
    cta[2] = cta.len() as u8;
    cta.resize(128, 0);
    base.extend(cta);
    std::fs::write(connector.join("edid"), &base).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sink/asound/receiver");
    let readings = crate::sink::read_asound(&LinuxPaths {
        asound: &root,
        drm: &dir,
    });
    std::fs::remove_dir_all(&dir).unwrap();
    let sink = sinks(&readings)[0];
    assert!(sink.source.contains("edid"), "{}", sink.source);
    assert_eq!(
        sink.entry(EldFormat::Eac3).unwrap().object_audio,
        Reading::Read(true)
    );
}

fn kind_name(kind: &OutputKind) -> &'static str {
    match kind {
        OutputKind::Speakers => "Speakers",
        OutputKind::Hdmi => "Hdmi",
        OutputKind::Spdif => "Spdif",
        OutputKind::Usb => "Usb",
        OutputKind::Bluetooth => "Bluetooth",
        OutputKind::Browser => "Browser",
        OutputKind::Other(_) => "Other",
    }
}

fn linux_fixture_readings() -> Vec<SinkReading> {
    let readings = ["monitor", "receiver", "spdif_only", "usb_dac", "usb_audio_interface"]
        .iter()
        .flat_map(|d| asound(d));
    #[cfg(feature = "pipewire")]
    let readings = readings.chain(super::pipewire_tests::bluetooth_readings());
    readings.collect()
}

#[test]
fn every_output_kind_is_produced_or_refused_by_every_platform_reader_in_one_registry() {
    let source =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/sink/mod.rs"))
            .unwrap();
    let body = source
        .split("pub enum OutputKind {")
        .nth(1)
        .unwrap()
        .split('}')
        .next()
        .unwrap();
    let variants: Vec<&str> = body
        .lines()
        .map(|l| l.trim().trim_end_matches(','))
        .filter(|l| !l.is_empty())
        .map(|l| l.split('(').next().unwrap())
        .collect();
    assert!(variants.len() >= 7, "{variants:?}");
    let platforms = ["linux", "apple", "web", "webos", "android", "windows"];
    for platform in platforms {
        for variant in &variants {
            let rows = OUTPUT_KINDS
                .iter()
                .filter(|(p, k, _)| *p == platform && k == variant)
                .count();
            assert_eq!(
                rows, 1,
                "{variant} needs exactly one row for {platform} in OUTPUT_KINDS"
            );
        }
    }
    for (platform, kind, route) in OUTPUT_KINDS {
        assert!(platforms.contains(&platform), "{platform}");
        assert!(variants.contains(&kind), "{kind}");
        if let Route::Refused(why) = route {
            assert!(!why.is_empty(), "{platform} {kind}");
        }
    }
    for (platform, kind, route) in OUTPUT_KINDS {
        if platform == "android" && route == Route::Produced {
            let seen = super::android_tests::all_fixture_readings()
                .iter()
                .filter_map(|r| r.read().map(|s| kind_name(&s.kind)))
                .any(|k| k == kind);
            assert!(seen, "no fixture makes the Android reader produce {kind}");
        }
    }
    for (platform, kind, route) in OUTPUT_KINDS {
        if platform == "windows" && route == Route::Produced {
            let seen = super::wasapi_tests::all_fixture_readings()
                .iter()
                .filter_map(|r| r.read().map(|s| kind_name(&s.kind)))
                .any(|k| k == kind);
            assert!(seen, "no fixture makes the Windows reader produce {kind}");
        }
    }
    for (platform, kind, route) in OUTPUT_KINDS {
        if platform == "linux" && route == Route::Produced {
            let readings = linux_fixture_readings();
            let seen = readings
                .iter()
                .filter_map(|r| r.read().map(|s| kind_name(&s.kind)))
                .any(|k| k == kind);
            assert!(seen, "no fixture makes the Linux reader produce {kind}");
        }
    }
}
