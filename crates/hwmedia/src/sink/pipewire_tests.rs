use std::path::Path;

use super::{Bitstream, LinuxPaths, OutputKind, ProfileRoute, Reading, SinkReading};

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/sink/pipewire")
        .join(name);
    std::fs::read_to_string(path).unwrap()
}

pub(super) fn with_dump(device: &str, dump: Result<String, String>) -> Vec<SinkReading> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sink/asound");
    let missing = root.join("no-drm");
    let dir = root.join(device);
    super::read_asound_with(
        &LinuxPaths {
            asound: &dir,
            drm: &missing,
        },
        Some(dump),
    )
}

pub(super) fn bluetooth_readings() -> Vec<SinkReading> {
    with_dump("receiver", Ok(fixture("bluez_a2dp.json")))
}

fn hdmi_sink(readings: &[SinkReading]) -> &super::Sink {
    readings
        .iter()
        .filter_map(|r| r.read())
        .find(|s| s.kind == OutputKind::Hdmi)
        .unwrap()
}

#[test]
fn profile_off_blocks_passthrough_even_when_the_eld_lists_ac3() {
    let readings = with_dump("receiver", Ok(fixture("hdmi_off.json")));
    let sink = hdmi_sink(&readings);
    let profile = sink.profile.as_ref().unwrap();
    assert_eq!(profile.route, ProfileRoute::Off);
    match &sink.bitstream {
        Bitstream::Absent(why) => {
            assert!(why.contains("profile off (Off)"), "{why}");
            assert!(why.contains("GB202"), "{why}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_stereo_only_hdmi_profile_blocks_passthrough_with_a_5_1_eld() {
    let readings = with_dump("receiver", Ok(fixture("hdmi_stereo.json")));
    let sink = hdmi_sink(&readings);
    assert!(sink.entry(super::EldFormat::Eac3).is_none());
    match &sink.bitstream {
        Bitstream::Absent(why) => {
            assert!(why.contains("hdmi-stereo"), "{why}");
            assert!(why.contains("stereo only"), "{why}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        sink.profile.as_ref().unwrap().ports[0].availability.label(),
        "yes"
    );
}

#[test]
fn an_hdmi_surround_profile_keeps_the_eld_bitstream_list() {
    let readings = with_dump("receiver", Ok(fixture("hdmi_surround.json")));
    let sink = hdmi_sink(&readings);
    assert!(sink.entry(super::EldFormat::Ac3).is_some());
    let profile = sink.profile.as_ref().unwrap();
    assert_eq!(profile.route, ProfileRoute::Hdmi);
    assert_eq!(profile.name, "output:hdmi-surround");
    assert_eq!(profile.blocks_passthrough(), None);
}

#[test]
fn a_bluez_a2dp_card_is_a_bluetooth_sink_with_its_codec() {
    let readings = bluetooth_readings();
    let sink = readings
        .iter()
        .filter_map(|r| r.read())
        .find(|s| s.kind == OutputKind::Bluetooth)
        .unwrap();
    let profile = sink.profile.as_ref().unwrap();
    assert_eq!(profile.route, ProfileRoute::Bluetooth);
    assert_eq!(profile.codec.as_deref(), Some("aac"));
    match &sink.bitstream {
        Bitstream::Absent(why) => assert!(why.contains("negotiated aac"), "{why}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_missing_daemon_is_one_unread_and_the_alsa_reading_survives() {
    let readings = with_dump("receiver", Err("pw-dump failed: no daemon".into()));
    assert!(readings
        .iter()
        .any(|r| r.unread_reason() == Some("pw-dump failed: no daemon")));
    let sink = hdmi_sink(&readings);
    assert!(sink.entry(super::EldFormat::Ac3).is_some());
    assert!(sink.profile.is_none());
}

#[test]
fn a_dump_that_is_not_json_is_unread_with_the_reason() {
    let readings = with_dump("receiver", Ok("not json".into()));
    assert!(readings
        .iter()
        .any(|r| r.unread_reason().is_some_and(|w| w.contains("not JSON"))));
    assert!(readings.iter().any(|r| matches!(r, Reading::Read(_))));
}

#[test]
fn the_recorded_dump_of_this_machine_lists_profiles_and_port_counts() {
    let graph = super::pipewire::parse_dump(&fixture("this_machine.json")).unwrap();
    let nvidia: Vec<_> = graph
        .cards
        .iter()
        .filter(|c| c.profile.card.contains("GB202"))
        .collect();
    assert_eq!(nvidia.len(), 2);
    assert!(nvidia.iter().all(|c| c.profile.route == ProfileRoute::Off));
    assert!(nvidia.iter().all(|c| !c.profile.ports.is_empty()));
    assert!(graph
        .cards
        .iter()
        .any(|c| c.profile.route == ProfileRoute::ProAudio));
    assert!(graph.cards.iter().all(|c| !c.bluez));
}

fn mixed_readings() -> Vec<SinkReading> {
    with_dump("two_hdmi", Ok(fixture("hdmi_mixed.json")))
}

#[test]
fn a_mixed_profile_is_decided_per_output_by_pcm_device_hand_written_fixture() {
    let readings = mixed_readings();
    let sinks: Vec<_> = readings.iter().filter_map(|r| r.read()).collect();
    assert_eq!(sinks.len(), 2, "{readings:?}");
    let first = sinks.iter().find(|s| s.source.contains("eld#0.3")).unwrap();
    let second = sinks.iter().find(|s| s.source.contains("eld#0.7")).unwrap();
    assert!(first.entry(super::EldFormat::Ac3).is_some(), "{first:?}");
    match &second.bitstream {
        Bitstream::Absent(why) => assert!(why.contains("hdmi-stereo-extra1"), "{why}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_output_with_no_live_sink_in_the_profile_is_absent() {
    let dump = fixture("hdmi_mixed.json").replace("hw:0,7", "hw:0,9");
    let readings = with_dump("two_hdmi", Ok(dump));
    let second = readings
        .iter()
        .filter_map(|r| r.read())
        .find(|s| s.source.contains("eld#0.7"))
        .unwrap();
    match &second.bitstream {
        Bitstream::Absent(why) => assert!(why.contains("no live sink on PCM device 7"), "{why}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_output_the_dump_cannot_be_matched_to_is_unread_never_a_card_wide_verdict() {
    let dump = fixture("hdmi_mixed.json")
        .replace("\"api.alsa.path\":\"hw:0,3\",", "")
        .replace("\"api.alsa.path\":\"hw:0,7\",", "");
    let readings = with_dump("two_hdmi", Ok(dump));
    for sink in readings.iter().filter_map(|r| r.read()) {
        match &sink.bitstream {
            Bitstream::Unread(why) => assert!(why.contains("no sink node"), "{why}"),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
#[cfg(target_os = "linux")]
fn the_pw_dump_budget_comes_from_the_caller_and_none_means_no_run() {
    let why = super::pipewire::dump_system(None).unwrap_err();
    assert_eq!(why, "no time budget given for the PipeWire read");
}

#[cfg(target_os = "linux")]
fn fake_pw_dump(body: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "hwmedia-fake-pwdump-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("pw-dump");
    std::fs::write(
        &path,
        format!("#!/bin/sh\n[ \"$1\" = --ready ] && exit 0\n{body}\n"),
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let give_up = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match std::process::Command::new(&path).arg("--ready").status() {
            Err(e) if e.raw_os_error() == Some(26) && std::time::Instant::now() < give_up => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            other => {
                other.unwrap();
                break;
            }
        }
    }
    path
}

#[cfg(target_os = "linux")]
#[test]
fn a_fake_pw_dump_is_runnable_while_other_threads_fork() {
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let forkers: Vec<_> = (0..4)
        .map(|_| {
            let stop = stop.clone();
            std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let _ = std::process::Command::new("true").status();
                }
            })
        })
        .collect();
    for _ in 0..300 {
        let program = fake_pw_dump("echo '[]'");
        let run = std::process::Command::new(&program).output();
        assert!(run.is_ok(), "{:?}", run.err());
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    for forker in forkers {
        forker.join().unwrap();
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_wedged_pw_dump_is_killed_at_the_budget_and_named_in_the_reason() {
    let program = fake_pw_dump("exec sleep 30");
    let budget = std::time::Duration::from_millis(200);
    let started = std::time::Instant::now();
    let why = super::pipewire::dump_program(&program, Some(budget)).unwrap_err();
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert!(why.contains("200 ms budget"), "{why}");
    assert!(why.contains("killed after"), "{why}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_pw_dump_that_answers_inside_the_budget_is_read() {
    let program = fake_pw_dump("echo '[]'");
    let out =
        super::pipewire::dump_program(&program, Some(std::time::Duration::from_secs(10))).unwrap();
    assert_eq!(out.trim(), "[]");
}

#[cfg(target_os = "linux")]
#[test]
fn a_missing_pw_dump_binary_is_unread_with_the_reason() {
    let why = super::pipewire::dump_program(
        "/nonexistent/pw-dump",
        Some(std::time::Duration::from_secs(1)),
    )
    .unwrap_err();
    assert!(why.contains("not runnable"), "{why}");
}

#[test]
fn no_pipewire_fixture_holds_a_login_host_or_pid() {
    let keys = [
        "application.process.user",
        "application.process.host",
        "host-name",
        "user-name",
    ];
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sink/pipewire");
    let mut checked = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        for line in text.lines() {
            let line = line.trim();
            for key in keys {
                if let Some(rest) = line.strip_prefix(&format!("\"{key}\":")) {
                    let value = rest.trim().trim_end_matches(',').trim_matches('"');
                    let neutral = if key.ends_with("user") || key == "user-name" {
                        "user"
                    } else {
                        "host"
                    };
                    assert_eq!(value, neutral, "{} {key}", path.display());
                    checked += 1;
                }
            }
            if let Some(rest) = line.strip_prefix("\"core.name\":") {
                let value = rest.trim().trim_end_matches(',').trim_matches('"');
                assert!(
                    value == "pipewire-0" || value == "pipewire-user-0",
                    "{} core.name {value}",
                    path.display()
                );
            }
        }
    }
    assert!(checked > 0);
}

#[test]
fn every_profile_route_has_a_name_that_maps_to_it() {
    let table = [
        ("off", ProfileRoute::Off),
        ("output:hdmi-stereo-extra1", ProfileRoute::Hdmi),
        ("output:hdmi-surround71", ProfileRoute::Hdmi),
        ("output:iec958-stereo", ProfileRoute::Spdif),
        ("output:analog-stereo", ProfileRoute::Analog),
        ("a2dp-sink", ProfileRoute::Bluetooth),
        ("headset-head-unit", ProfileRoute::Headset),
        ("pro-audio", ProfileRoute::ProAudio),
    ];
    for (name, route) in table {
        assert_eq!(super::pipewire::route_of(name), route, "{name}");
    }
    assert!(matches!(
        super::pipewire::route_of("weird"),
        ProfileRoute::Other(_)
    ));
}
