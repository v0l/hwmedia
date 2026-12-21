use std::path::Path;

use super::platform::{Platform, read_on};
use super::*;

fn coreaudio_fixture(name: &str) -> RecordedApi {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/sink")
        .join(name);
    RecordedApi::parse(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn the_mac_speakers_recorded_on_the_mac_list_pcm_only_and_say_no_bitstream() {
    let api = coreaudio_fixture("mac_builtin_speakers.coreaudio");
    let reading = coreaudio_read_default(&api);
    let sink = reading.read().unwrap();
    assert_eq!(sink.name, "MacBook Pro Speakers");
    assert_eq!(sink.kind, OutputKind::Speakers);
    assert!(
        matches!(&sink.bitstream, Bitstream::Absent(why) if why.contains("no encoded physical format"))
    );
    assert!(fully_read(&reading));
}

#[test]
fn an_hdmi_earc_reading_carries_truehd_as_two_channels_at_768000_hz() {
    let api = coreaudio_fixture("mpv_18783_hdmi_earc.coreaudio");
    let reading = coreaudio_read_default(&api);
    let sink = reading.read().unwrap();
    assert_eq!(sink.kind, OutputKind::Hdmi);
    let truehd = sink.entry(EldFormat::TrueHd).unwrap();
    assert_eq!(truehd.max_channels, 2);
    assert_eq!(truehd.sample_rates, vec![768000]);
    assert_eq!(truehd.object_audio, Reading::Read(true));
    assert!(
        truehd
            .native
            .iter()
            .any(|n| n.starts_with("mtct 2 channels 768000 Hz"))
    );
    let eac3 = sink.entry(EldFormat::Eac3).unwrap();
    assert_eq!(eac3.sample_rates, vec![192000]);
    assert_eq!(eac3.object_audio, Reading::Read(true));
    let ac3 = sink.entry(EldFormat::Ac3).unwrap();
    assert_eq!(ac3.max_channels, 2);
    assert_eq!(ac3.sample_rates, vec![48000]);
    assert_eq!(ac3.object_audio, Reading::Read(false));
    let text = text(&reading);
    assert!(
        text.contains("Dolby TrueHD (code 12): 2 channels, rates [768000] Hz"),
        "{text}"
    );
    assert!(json(&reading).contains("\"native\":[\"mtct 2 channels 768000 Hz 16 bit\""));
}

#[test]
fn a_plain_truehd_id_leaves_object_audio_unread_with_the_reason() {
    let api = RecordedApi::parse(
        "default 1\ndevices 1\nname 1 x\ntransport 1 1751412073\nstreams 1 2\nformat 2 6d746374 768000 768000 768000 2 16\nformats-end 2\n",
    )
    .unwrap();
    let reading = coreaudio_read_default(&api);
    let entry = reading
        .read()
        .unwrap()
        .entry(EldFormat::TrueHd)
        .unwrap()
        .clone();
    assert!(entry.object_audio.unread_reason().unwrap().contains("mtct"));
    assert!(!fully_read(&reading));
}

#[test]
fn failed_properties_become_unread_with_the_osstatus() {
    let api = RecordedApi::parse("default error-10851\ndevices error-50\n").unwrap();
    let why = coreaudio_read_default(&api)
        .unread_reason()
        .unwrap()
        .to_string();
    assert!(why.contains("-10851"), "{why}");
    let all = coreaudio_read_all(&api);
    assert!(all[0].unread_reason().unwrap().contains("-50"));
    let api = RecordedApi::parse(
        "default 1\ndevices 1\nname 1 x\ntransport 1 error-1\nstreams 1 2\nformats 2 error2003332927\n",
    )
    .unwrap();
    let sink = coreaudio_read_default(&api).read().unwrap().clone();
    assert!(matches!(&sink.bitstream, Bitstream::Unread(why) if why.contains("2003332927")));
    assert!(sink.kind.label().contains("OSStatus -1"));
}

#[test]
fn every_core_audio_transport_maps_to_a_kind() {
    let cases: [(&[u8; 4], &str); 8] = [
        (b"bltn", "speakers"),
        (b"hdmi", "hdmi"),
        (b"dprt", "hdmi"),
        (b"blue", "bluetooth"),
        (b"blea", "bluetooth"),
        (b"usb ", "usb"),
        (b"airp", "airplay"),
        (b"virt", "virtual"),
    ];
    for (id, label) in cases {
        assert_eq!(
            super::apple::output_kind(u32::from_be_bytes(*id)).label(),
            label
        );
    }
    assert_eq!(super::apple::output_kind(0).label(), "unknown transport");
    assert!(
        super::apple::output_kind(u32::from_be_bytes(*b"zzzz"))
            .label()
            .contains("zzzz")
    );
}

#[test]
fn only_output_devices_are_listed() {
    let api = coreaudio_fixture("mac_builtin_speakers.coreaudio");
    let all = coreaudio_read_all(&api);
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].read().unwrap().name, "MacBook Pro Speakers");
}

#[test]
fn ios_and_tvos_say_why_no_bitstream_is_read() {
    let reading = read_on(Platform::Apple);
    if cfg!(target_os = "ios") {
        assert!(reading.unread_reason().unwrap().contains("AVAudioSession"));
    }
}
