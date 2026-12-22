use std::path::Path;

use super::wasapi::{
    DeviceFormat, Iec61937, Probe, RecordedWasapi, SUBTYPES, WasapiApi, channel_mask,
    form_factor_name, output_kind, read_all, read_default, record,
};
use super::{Bitstream, EldFormat, OutputKind, Reading, SinkReading, json, text};

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/sink")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn recorded(name: &str) -> RecordedWasapi {
    RecordedWasapi::parse(&fixture(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

pub(super) fn all_fixture_readings() -> Vec<SinkReading> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sink");
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.starts_with("windows_"))
        .collect();
    names.sort();
    names.iter().flat_map(|n| read_all(&recorded(n))).collect()
}

fn sink(name: &str) -> super::Sink {
    match read_default(&recorded(name)) {
        Reading::Read(sink) => sink,
        Reading::Unread(why) => panic!("{name} unread: {why}"),
    }
}

#[test]
fn an_hdmi_receiver_with_atmos_lists_every_bitstream_and_object_audio() {
    let sink = sink("windows_hdmi_avr_atmos.wasapi");
    assert_eq!(sink.kind, OutputKind::Hdmi);
    assert!(sink.name.contains("Denon"));
    let eac3 = sink.entry(EldFormat::Eac3).unwrap();
    assert_eq!(eac3.max_channels, 8);
    assert!(eac3.sample_rates.contains(&192000));
    assert_eq!(eac3.object_audio, Reading::Read(true));
    assert!(
        eac3.native
            .iter()
            .any(|n| n.contains("DOLBY_DIGITAL_PLUS_ATMOS"))
    );
    let ac3 = sink.entry(EldFormat::Ac3).unwrap();
    assert_eq!(ac3.max_channels, 2);
    assert_eq!(ac3.object_audio, Reading::Read(false));
    assert!(matches!(
        sink.entry(EldFormat::TrueHd).unwrap().object_audio,
        Reading::Unread(_)
    ));
    assert!(sink.entry(EldFormat::DtsHd).is_some());
}

#[test]
fn a_tv_over_hdmi_lists_only_what_it_accepted() {
    let sink = sink("windows_tv_hdmi.wasapi");
    assert_eq!(sink.kind, OutputKind::Hdmi);
    assert!(sink.entry(EldFormat::Ac3).is_some());
    assert!(sink.entry(EldFormat::Dts).is_some());
    assert!(sink.entry(EldFormat::TrueHd).is_none());
    assert_eq!(
        sink.entry(EldFormat::Eac3).unwrap().object_audio,
        Reading::Read(false)
    );
}

#[test]
fn an_spdif_endpoint_is_spdif_with_two_channel_compressed_formats() {
    let sink = sink("windows_spdif.wasapi");
    assert_eq!(sink.kind, OutputKind::Spdif);
    assert!(sink.entries().iter().all(|e| e.max_channels == 2));
    assert_eq!(sink.entries().len(), 2);
}

#[test]
fn the_recorded_realtek_digital_output_reads_like_the_spdif_case() {
    let sink = sink("windows_realtek_digital_output_recorded.wasapi");
    assert_eq!(sink.kind, OutputKind::Spdif);
    assert_eq!(sink.entries().len(), 2);
    assert!(sink.entries().iter().all(|e| e.max_channels == 2));
}

#[test]
fn a_usb_dac_is_usb_by_its_enumerator_and_refuses_every_subtype() {
    let sink = sink("windows_usb_dac.wasapi");
    assert_eq!(sink.kind, OutputKind::Usb);
    assert!(matches!(sink.bitstream, Bitstream::Absent(_)));
}

#[test]
fn a_speakers_only_endpoint_has_no_bitstream_route_and_says_so() {
    let sink = sink("windows_speakers_only.wasapi");
    assert_eq!(sink.kind, OutputKind::Speakers);
    assert!(matches!(&sink.bitstream, Bitstream::Absent(why) if why.contains("refused")));
}

#[test]
fn bluetooth_and_headphones_map_by_enumerator_and_form_factor() {
    let readings = read_all(&recorded("windows_headphones.wasapi"));
    let kinds: Vec<OutputKind> = readings
        .iter()
        .filter_map(|r| r.read().map(|s| s.kind.clone()))
        .collect();
    assert_eq!(
        kinds,
        vec![
            OutputKind::Bluetooth,
            OutputKind::Other("headphones".into())
        ]
    );
}

#[test]
fn exclusive_mode_refused_is_unread_with_the_hresult_never_absent() {
    let readings = read_all(&recorded("windows_exclusive_refused.wasapi"));
    assert_eq!(readings.len(), 2);
    let avr = readings[0].read().unwrap();
    match &avr.bitstream {
        Bitstream::Unread(why) => {
            assert!(why.contains("0x8889000e"), "{why}");
            assert!(why.contains("IsFormatSupported"), "{why}");
        }
        other => panic!("{other:?}"),
    }
    let speakers = readings[1].read().unwrap();
    assert!(matches!(&speakers.kind, OutputKind::Other(k) if k.contains("0x88890004")));
}

#[test]
fn a_partial_answer_is_listed_with_the_unanswered_queries_named() {
    let text = "default a\nendpoints a\nname a X\nform-factor a 9\nenumerator a HDAUDIO\ndevice-format a 2 48000 16\nsupported a ac3 2 48000 yes\nsupported a dts 2 48000 err:88890004\nrest a no\n";
    let api = RecordedWasapi::parse(text).unwrap();
    let sink = read_default(&api).read().unwrap().clone();
    let ac3 = sink.entry(EldFormat::Ac3).unwrap();
    assert!(ac3.native.iter().any(|n| n.starts_with("unanswered")));
    assert!(sink.entry(EldFormat::Dts).is_none());
}

#[test]
fn an_unrecorded_property_is_an_error_never_a_guess() {
    let api = RecordedWasapi::parse("endpoints a\n").unwrap();
    let readings = read_all(&api);
    let sink = readings[0].read().unwrap();
    assert!(matches!(&sink.bitstream, Bitstream::Unread(_)));
    assert!(matches!(sink.kind, OutputKind::Other(_)));
    assert!(read_default(&api).unread_reason().is_some());
    assert!(RecordedWasapi::parse("supported a nope 2 48000 yes\n").is_err());
}

#[test]
fn a_failed_endpoint_list_is_one_unread_with_the_hresult() {
    let api = RecordedWasapi::parse("endpoints err:88890010\n").unwrap();
    let readings = read_all(&api);
    assert_eq!(readings.len(), 1);
    assert!(readings[0].unread_reason().unwrap().contains("0x88890010"));
}

#[test]
fn no_active_endpoint_is_unread_with_the_reason() {
    let api = RecordedWasapi::parse("endpoints\n").unwrap();
    assert!(
        read_all(&api)[0]
            .unread_reason()
            .unwrap()
            .contains("no active render endpoint")
    );
}

#[test]
fn text_and_json_carry_the_windows_reading() {
    let reading = read_default(&recorded("windows_hdmi_avr_atmos.wasapi"));
    let text = text(&reading);
    assert!(
        text.contains("Dolby Digital Plus (code 10): 8 channels"),
        "{text}"
    );
    assert!(
        text.contains("KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_DIGITAL_PLUS_ATMOS"),
        "{text}"
    );
    let json = json(&reading);
    assert!(json.contains("\"kind\":\"hdmi\""), "{json}");
}

#[test]
fn a_recording_round_trips_through_record_and_parse() {
    for name in [
        "windows_hdmi_avr_atmos.wasapi",
        "windows_tv_hdmi.wasapi",
        "windows_spdif.wasapi",
        "windows_realtek_digital_output_recorded.wasapi",
        "windows_exclusive_refused.wasapi",
    ] {
        let first = recorded(name);
        let again = RecordedWasapi::parse(&record(&first)).unwrap();
        assert_eq!(
            super::text(&read_default(&first)),
            super::text(&read_default(&again)),
            "{name}"
        );
        assert_eq!(
            read_all(&first).iter().map(super::text).collect::<Vec<_>>(),
            read_all(&again).iter().map(super::text).collect::<Vec<_>>(),
            "{name}"
        );
    }
}

#[test]
fn every_format_the_neutral_reading_names_has_a_subtype_and_every_subtype_a_format() {
    let neutral = [
        EldFormat::Ac3,
        EldFormat::Eac3,
        EldFormat::Dts,
        EldFormat::DtsHd,
        EldFormat::TrueHd,
    ];
    for format in neutral {
        assert!(
            SUBTYPES.iter().any(|s| s.format == format),
            "{} has no IEC 61937 subtype",
            format.label()
        );
        assert!(format.is_bitstream());
    }
    let named: Vec<EldFormat> = (0u8..16)
        .map(EldFormat::from_code)
        .filter(|f| f.is_bitstream())
        .collect();
    assert_eq!(named.len(), neutral.len());
    for subtype in &SUBTYPES {
        assert!(named.contains(&subtype.format), "{}", subtype.name);
    }
    let keys: std::collections::BTreeSet<_> = SUBTYPES.iter().map(|s| s.key).collect();
    assert_eq!(keys.len(), SUBTYPES.len());
}

#[test]
fn every_channel_count_probed_has_a_speaker_mask() {
    for (channels, mask) in super::wasapi::probe_channel_masks().iter().copied() {
        assert_eq!(mask.count_ones() as u16, channels);
        assert_eq!(channel_mask(channels), Some(mask));
    }
    assert_eq!(channel_mask(3), None);
}

#[test]
fn a_recording_never_carries_the_real_endpoint_ids() {
    struct Two;
    impl WasapiApi for Two {
        fn default_endpoint(&self) -> Result<Option<String>, i32> {
            Ok(Some(
                "{0.0.0.00000000}.{b2222222-2222-4222-8222-222222222222}".into(),
            ))
        }
        fn endpoints(&self) -> Result<Vec<String>, i32> {
            Ok(vec![
                "{0.0.0.00000000}.{a1111111-1111-4111-8111-111111111111}".into(),
                "{0.0.0.00000000}.{b2222222-2222-4222-8222-222222222222}".into(),
            ])
        }
        fn name(&self, _: &str) -> Result<String, i32> {
            Ok("dev".into())
        }
        fn form_factor(&self, _: &str) -> Result<u32, i32> {
            Ok(8)
        }
        fn enumerator(&self, _: &str) -> Result<String, i32> {
            Ok("HDAUDIO".into())
        }
        fn device_format(&self, _: &str) -> Result<DeviceFormat, i32> {
            Ok(DeviceFormat {
                channels: 2,
                rate: 48000,
                bits: 16,
            })
        }
        fn exclusive_supports(&self, id: &str, p: Probe) -> Result<bool, i32> {
            Ok(id.contains("a1111111") && p.channels == 2 && p.rate == 48000)
        }
    }
    let text = record(&Two);
    assert!(
        !text.contains("1111111") && !text.contains("2222222"),
        "{text}"
    );
    assert!(text.contains("default {ENDPOINT-2}"), "{text}");
    assert!(
        text.contains("endpoints {ENDPOINT-1} {ENDPOINT-2}"),
        "{text}"
    );
    let again = RecordedWasapi::parse(&text).unwrap();
    assert_eq!(read_all(&again).len(), 2);
}

#[test]
fn the_probe_asks_the_device_own_rate_as_well_as_the_format_rates() {
    struct Spy(std::cell::RefCell<Vec<u32>>);
    impl WasapiApi for Spy {
        fn default_endpoint(&self) -> Result<Option<String>, i32> {
            Ok(Some("a".into()))
        }
        fn endpoints(&self) -> Result<Vec<String>, i32> {
            Ok(vec!["a".into()])
        }
        fn name(&self, _: &str) -> Result<String, i32> {
            Ok("spy".into())
        }
        fn form_factor(&self, _: &str) -> Result<u32, i32> {
            Ok(9)
        }
        fn enumerator(&self, _: &str) -> Result<String, i32> {
            Ok("HDAUDIO".into())
        }
        fn device_format(&self, _: &str) -> Result<DeviceFormat, i32> {
            Ok(DeviceFormat {
                channels: 2,
                rate: 384000,
                bits: 32,
            })
        }
        fn exclusive_supports(&self, _: &str, p: Probe) -> Result<bool, i32> {
            self.0.borrow_mut().push(p.rate);
            Ok(false)
        }
    }
    let spy = Spy(Default::default());
    read_default(&spy);
    assert!(spy.0.borrow().contains(&384000));
    assert!(spy.0.borrow().contains(&48000));
}

#[test]
fn a_waveformatex_blob_gives_channels_rate_and_bits() {
    let mut blob = vec![0xfe, 0xff, 6, 0];
    blob.extend_from_slice(&96000u32.to_le_bytes());
    blob.extend_from_slice(&[0; 6]);
    blob.extend_from_slice(&24u16.to_le_bytes());
    assert_eq!(
        DeviceFormat::parse_waveformatex(&blob),
        Some(DeviceFormat {
            channels: 6,
            rate: 96000,
            bits: 24
        })
    );
    assert_eq!(DeviceFormat::parse_waveformatex(&blob[..8]), None);
}

#[test]
fn form_factors_map_to_kinds() {
    let kind = |v: u32, e: &str| output_kind(&Ok(v), &Ok(e.to_string()));
    assert_eq!(kind(9, "HDAUDIO"), OutputKind::Hdmi);
    assert_eq!(kind(8, "HDAUDIO"), OutputKind::Spdif);
    assert_eq!(kind(1, "HDAUDIO"), OutputKind::Speakers);
    assert_eq!(kind(1, "USB"), OutputKind::Usb);
    assert_eq!(kind(3, "BTHENUM"), OutputKind::Bluetooth);
    assert_eq!(
        kind(99, "HDAUDIO"),
        OutputKind::Other("form factor 99".into())
    );
    assert_eq!(form_factor_name(7), Some("UnknownDigitalPassthrough"));
    let _ = Iec61937::Dts.key();
}

#[cfg(windows)]
mod generated {
    use windows::Win32::Media::Audio::{
        DigitalAudioDisplayDevice, EndpointFormFactor, Handset, Headphones, Headset, LineLevel,
        Microphone, RemoteNetworkDevice, SPDIF, Speakers, UnknownDigitalPassthrough,
        UnknownFormFactor,
    };

    use super::super::wasapi::form_factor_name;

    #[test]
    fn the_form_factor_table_matches_the_windows_crate() {
        let generated: [(EndpointFormFactor, &str); 11] = [
            (RemoteNetworkDevice, "RemoteNetworkDevice"),
            (Speakers, "Speakers"),
            (LineLevel, "LineLevel"),
            (Headphones, "Headphones"),
            (Microphone, "Microphone"),
            (Headset, "Headset"),
            (Handset, "Handset"),
            (UnknownDigitalPassthrough, "UnknownDigitalPassthrough"),
            (SPDIF, "SPDIF"),
            (DigitalAudioDisplayDevice, "DigitalAudioDisplayDevice"),
            (UnknownFormFactor, "UnknownFormFactor"),
        ];
        for (value, name) in generated {
            assert_eq!(form_factor_name(value.0 as u32), Some(name));
        }
    }

    #[test]
    fn the_subtype_table_matches_the_windows_crate() {
        use super::super::wasapi::SUBTYPES;
        for subtype in &SUBTYPES {
            let guid = subtype.id.guid();
            let from_crate = match subtype.name {
                "KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_DIGITAL" => {
                    windows::Win32::Media::KernelStreaming::KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_DIGITAL
                }
                "KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_DIGITAL_PLUS" => {
                    windows::Win32::Media::KernelStreaming::KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_DIGITAL_PLUS
                }
                "KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_DIGITAL_PLUS_ATMOS" => {
                    windows::Win32::Media::KernelStreaming::KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_DIGITAL_PLUS_ATMOS
                }
                "KSDATAFORMAT_SUBTYPE_IEC61937_DTS" => {
                    windows::Win32::Media::KernelStreaming::KSDATAFORMAT_SUBTYPE_IEC61937_DTS
                }
                "KSDATAFORMAT_SUBTYPE_IEC61937_DTS_HD" => {
                    windows::Win32::Media::KernelStreaming::KSDATAFORMAT_SUBTYPE_IEC61937_DTS_HD
                }
                "KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_MLP" => {
                    windows::Win32::Media::KernelStreaming::KSDATAFORMAT_SUBTYPE_IEC61937_DOLBY_MLP
                }
                other => panic!("{other}"),
            };
            assert_eq!(guid, from_crate, "{}", subtype.name);
        }
    }
}
