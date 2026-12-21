use std::path::Path;

use super::android::{self, read_all, read_with};
use super::android_recorded::Recorded;
use super::android_table::{ENCODINGS, SDK_CONSTANTS, encoding, output_kind};
use super::{Bitstream, EldFormat, OutputKind, Reading, SinkReading};

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/sink")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn recorded(name: &str) -> Recorded {
    Recorded::parse(&fixture(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

pub(super) fn all_fixture_readings() -> Vec<SinkReading> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sink");
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.starts_with("android_") && n != "android_36_constants.txt")
        .collect();
    names.sort();
    names.iter().flat_map(|n| read_all(&recorded(n))).collect()
}

fn first(name: &str) -> SinkReading {
    read_with(&recorded(name))
}

fn sink(name: &str) -> super::Sink {
    match first(name) {
        Reading::Read(sink) => sink,
        Reading::Unread(why) => panic!("{name} unread: {why}"),
    }
}

#[test]
fn the_android_table_matches_the_constants_read_from_android_jar() {
    let dump = fixture("android_36_constants.txt");
    let sdk: std::collections::BTreeMap<String, i32> = dump
        .lines()
        .filter_map(|l| l.split_once(' '))
        .map(|(k, v)| (k.to_string(), v.parse().unwrap()))
        .collect();
    for (class, name, value) in SDK_CONSTANTS {
        let key = format!("{class}.{name}");
        assert_eq!(sdk.get(&key), Some(&value), "{key}");
    }
}

#[test]
fn every_mapped_encoding_is_in_the_sdk_constants_table() {
    for e in ENCODINGS {
        assert!(
            SDK_CONSTANTS
                .iter()
                .any(|(c, n, v)| *c == "AudioFormat" && n.starts_with("ENCODING_") && *v == e.code),
            "encoding {}",
            e.code
        );
    }
}

#[test]
fn hdmi_arc_with_atmos_lists_joc_as_object_audio_from_the_direct_profiles() {
    let sink = sink("android_hdmi_arc_atmos.txt");
    assert_eq!(sink.kind, OutputKind::Hdmi);
    assert!(sink.name.contains("TYPE_HDMI_ARC"));
    assert!(sink.source.contains("getDirectProfilesForAttributes"));
    let eac3 = sink.entry(EldFormat::Eac3).unwrap();
    assert_eq!(eac3.max_channels, 8);
    assert_eq!(eac3.object_audio, Reading::Read(true));
    assert_eq!(
        sink.entry(EldFormat::Ac3).unwrap().sample_rates,
        vec![32000, 44100, 48000]
    );
    assert_eq!(sink.entry(EldFormat::Ac3).unwrap().max_channels, 6);
    assert!(sink.entry(EldFormat::TrueHd).is_none());
}

#[test]
fn earc_lists_truehd_and_dts_hd_with_object_audio_unread() {
    let sink = sink("android_hdmi_earc.txt");
    assert_eq!(sink.kind, OutputKind::Hdmi);
    assert!(sink.name.contains("TYPE_HDMI_EARC"));
    let truehd = sink.entry(EldFormat::TrueHd).unwrap();
    assert_eq!(truehd.sample_rates, vec![48000, 96000, 192000]);
    assert!(truehd.object_audio.unread_reason().is_some());
    assert!(sink.entry(EldFormat::DtsHd).is_some());
}

#[test]
fn a_usb_dac_with_only_pcm_profiles_has_no_bitstream() {
    let sink = sink("android_usb_dac.txt");
    assert_eq!(sink.kind, OutputKind::Usb);
    assert!(matches!(sink.bitstream, Bitstream::Absent(_)));
}

#[test]
fn bluetooth_a2dp_is_the_routed_output_and_has_no_bitstream() {
    let readings = read_all(&recorded("android_bluetooth_a2dp.txt"));
    assert_eq!(readings.len(), 2);
    let routed = readings[0].read().unwrap();
    assert_eq!(routed.kind, OutputKind::Bluetooth);
    assert!(matches!(routed.bitstream, Bitstream::Absent(_)));
    assert_eq!(readings[1].read().unwrap().kind, OutputKind::Speakers);
}

#[test]
fn the_emulator_speaker_reading_matches_what_the_emulator_dump_said() {
    let sink = sink("android_emulator_speaker.txt");
    assert_eq!(sink.kind, OutputKind::Speakers);
    assert!(matches!(sink.bitstream, Bitstream::Absent(_)));
}

#[test]
fn an_api_below_31_asks_isdirectplaybacksupported_for_each_format() {
    let sink = sink("android_api30_probe.txt");
    assert!(sink.source.contains("isDirectPlaybackSupported"));
    let ac3 = sink.entry(EldFormat::Ac3).unwrap();
    assert_eq!(ac3.sample_rates, vec![48000]);
    assert_eq!(ac3.max_channels, 6);
    assert!(sink.entry(EldFormat::Eac3).is_some());
    assert!(sink.entry(EldFormat::Dts).is_none());
}

#[test]
fn an_api_below_29_is_unread_with_the_level_named() {
    let why = first("android_api_too_low.txt")
        .unread_reason()
        .unwrap()
        .to_string();
    assert!(why.contains("28") && why.contains("29"), "{why}");
}

#[test]
fn no_java_vm_is_unread_with_the_reason() {
    let why = first("android_no_java_vm.txt")
        .unread_reason()
        .unwrap()
        .to_string();
    assert!(why.contains("JavaVM"), "{why}");
    let why = android::NoJavaVm(android::no_java_vm_reason());
    assert!(
        read_with(&why)
            .unread_reason()
            .unwrap()
            .contains("ndk_context")
    );
}

#[test]
fn an_unmapped_encoding_is_dropped_and_a_mapped_one_resolves() {
    assert!(encoding(31).is_none());
    assert_eq!(encoding(18).unwrap().format, EldFormat::Eac3);
}

#[test]
fn every_hdmi_device_type_maps_to_hdmi() {
    for (_, name, value) in SDK_CONSTANTS {
        if name.starts_with("TYPE_HDMI") {
            assert_eq!(output_kind(value), OutputKind::Hdmi, "{name}");
        }
    }
}
