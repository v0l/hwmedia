#![cfg(all(target_os = "linux", target_pointer_width = "64"))]

mod common;

use std::sync::Arc;

use common::{build, build_sdl, serial, Control, Flavor};
use hwmedia::conformance::{run_presented, PresentedSubject};
use hwmedia::webos::{Abi, WebosBackend};
use hwmedia::{
    AudioDecoderConfig, Backend, Chunk, ClockOwner, Codec, ErrorKind, Event, Layer, Media,
    PresentEvent, PresentTarget, PresentedAudioDecoderConfig, PresentedVideoDecoderConfig,
    SideData, SubmitError, VideoDecoderConfig,
};

fn layer(window: Option<&str>) -> PresentTarget {
    PresentTarget::Layer {
        window: window.map(str::to_string),
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    }
}

fn video_config(codec: Codec, window: Option<&str>) -> PresentedVideoDecoderConfig {
    PresentedVideoDecoderConfig {
        decoder: VideoDecoderConfig {
            codec,
            width: 1920,
            height: 1080,
            ..Default::default()
        },
        target: layer(window),
        clock: ClockOwner::Platform,
    }
}

fn audio_config(codec: Codec, side_data: Vec<SideData>) -> PresentedAudioDecoderConfig {
    PresentedAudioDecoderConfig {
        decoder: AudioDecoderConfig {
            codec,
            sample_rate: 48_000,
            channels: 2,
            side_data,
            ..Default::default()
        },
        target: PresentTarget::Default,
        clock: ClockOwner::Platform,
    }
}

fn subject(path: &str, v2: bool) -> PresentedSubject {
    let path = path.to_string();
    let (video, audio) = if v2 {
        (
            video_config(Codec::H264, Some("window-1")),
            audio_config(Codec::Opus, Vec::new()),
        )
    } else {
        (
            video_config(Codec::H264, None),
            audio_config(Codec::Aac, Vec::new()),
        )
    };
    PresentedSubject {
        name: "webos fake".into(),
        factory: Box::new(move || Arc::new(WebosBackend::with_library(&path).unwrap())),
        video,
        audio: Some(audio),
        frames_offered: false,
        unsupported_target: PresentTarget::GlTexture(7),
        unsupported_clock: Some(ClockOwner::Application),
        chunk: Arc::new(|pts, key| {
            let mut data = vec![0xFF, 0xF1, 0x4C, 0x80, 0x01, 0x7F, 0xFC];
            data.extend_from_slice(&[0; 9]);
            Chunk::new(data, pts, key)
        }),
    }
}

fn pump(inst: &mut dyn hwmedia::PresentedInstance) -> Vec<Event<PresentEvent>> {
    let mut events = Vec::new();
    for _ in 0..50 {
        match inst.poll() {
            Some(e) => events.push(e),
            None => break,
        }
    }
    events
}

#[test]
fn v2_passes_the_presented_conformance_suite() {
    let _g = serial();
    let path = build(Flavor::V2);
    let report = run_presented(&subject(&path, true));
    for line in report.lines() {
        println!("{line}");
    }
    assert!(report.passed());
}

#[test]
fn v1_passes_the_presented_conformance_suite() {
    let _g = serial();
    let path = build(Flavor::V1);
    let report = run_presented(&subject(&path, false));
    for line in report.lines() {
        println!("{line}");
    }
    assert!(report.passed());
}

#[test]
fn abi_is_chosen_from_the_exported_symbols() {
    let _g = serial();
    let v1 = WebosBackend::with_library(&build(Flavor::V1)).unwrap();
    let v2 = WebosBackend::with_library(&build(Flavor::V2)).unwrap();
    assert_eq!(v1.abi(), Abi::V1);
    assert_eq!(v2.abi(), Abi::V2);
    assert!(v2.multichannel_pcm_callback_present());
    let old_v2 = WebosBackend::with_library(&build(Flavor::V2WithoutCallback)).unwrap();
    assert!(!old_v2.multichannel_pcm_callback_present());
}

#[test]
fn a_library_without_ndl_symbols_is_unsupported_and_a_missing_one_is_no_hardware() {
    let _g = serial();
    let err = WebosBackend::with_library(&build(Flavor::NotNdl))
        .err()
        .unwrap();
    assert_eq!(err.kind, ErrorKind::Unsupported);
    let err = WebosBackend::with_library("/nonexistent/libNDL_directmedia.so.1")
        .err()
        .unwrap();
    assert_eq!(err.kind, ErrorKind::NoHardware);
}

#[test]
fn probe_on_a_normal_box_is_a_clean_error_and_the_default_backend_is_empty() {
    let _g = serial();
    std::env::remove_var(hwmedia::webos::LIBRARY_ENV);
    let err = WebosBackend::probe().err().unwrap();
    assert_eq!(err.kind, ErrorKind::NoHardware);
    let backend = hwmedia::webos::backend();
    assert!(backend.capabilities().entries.is_empty());
    let open = backend.open_presented_video_decoder(video_config(Codec::H264, Some("w")));
    assert_eq!(open.err().unwrap().kind, ErrorKind::NoHardware);
}

#[test]
fn the_starfish_audio_formats_are_listed_only_where_its_library_loads() {
    let _g = serial();
    std::env::set_var("HWMEDIA_WEBOS_STARFISH", "/nonexistent/libplayerAPIs.so.1");
    let v2 = WebosBackend::with_library(&build(Flavor::V2)).unwrap();
    let caps = v2.capabilities();
    for name in ["pcm_s16le", "ac3", "eac3"] {
        assert!(
            !caps.can_present(Media::Audio, &Codec::Other(name.into())),
            "{name} offered with no Starfish library"
        );
    }
    assert!(caps.can_present(Media::Audio, &Codec::Opus));
    std::env::remove_var("HWMEDIA_WEBOS_STARFISH");
}

#[test]
fn every_starfish_audio_format_opens_beside_a_waiting_video_without_hanging() {
    let _g = serial();
    let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/webos/c4");
    std::env::set_var("HWMEDIA_WEBOS_STARFISH", common::build_starfish());
    std::env::set_var(
        hwmedia::webos::device::CODEC_FILE_ENV,
        format!("{fixtures}/device_codec_capability_config.json"),
    );
    std::env::set_var(
        hwmedia::webos::device::LUNA_SEND_ENV,
        "/nonexistent/luna-send",
    );
    let ndl = build(Flavor::V2);
    let formats: Vec<Codec> = WebosBackend::with_library(&ndl)
        .unwrap()
        .capabilities()
        .entries
        .iter()
        .filter(|e| e.media == Media::Audio && e.codec != Codec::Opus)
        .map(|e| e.codec.clone())
        .collect();
    assert!(formats.len() >= 3, "{formats:?}");
    for codec in formats {
        let ndl = ndl.clone();
        let name = codec.to_string();
        let (done, opened) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let backend = WebosBackend::with_library(&ndl).unwrap();
            let video = backend
                .open_presented_video_decoder(video_config(Codec::Hevc, Some("w")))
                .map_err(|e| e.to_string());
            let audio = backend
                .open_presented_audio_decoder(audio_config(codec, vec![]))
                .map(|_| ())
                .map_err(|e| e.to_string());
            let _ = done.send((video.map(|_| ()), audio));
        });
        let (video, audio) = opened
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap_or_else(|_| panic!("opening {name} audio beside the video never returned"));
        video.unwrap();
        audio.unwrap_or_else(|e| panic!("{name}: {e}"));
    }
    for var in [
        "HWMEDIA_WEBOS_STARFISH",
        hwmedia::webos::device::CODEC_FILE_ENV,
        hwmedia::webos::device::LUNA_SEND_ENV,
    ] {
        std::env::remove_var(var);
    }
}

#[test]
fn capability_tables_differ_per_abi_and_never_offer_frames() {
    let _g = serial();
    let v1 = WebosBackend::with_library(&build(Flavor::V1)).unwrap();
    let v2 = WebosBackend::with_library(&build(Flavor::V2)).unwrap();
    let caps1 = v1.capabilities();
    let caps2 = v2.capabilities();
    assert!(caps1.can_present(Media::Video, &Codec::H264));
    assert!(!caps1.can_present(Media::Video, &Codec::Hevc));
    assert!(caps1.can_present(Media::Audio, &Codec::Aac));
    assert!(!caps1.can_present(Media::Audio, &Codec::Opus));
    assert!(caps2.can_present(Media::Video, &Codec::Hevc));
    assert!(caps2.can_present(Media::Video, &Codec::Av1));
    assert!(caps2.can_present(Media::Audio, &Codec::Opus));
    assert!(!caps2.can_present(Media::Audio, &Codec::Aac));
    for caps in [&caps1, &caps2] {
        for entry in &caps.entries {
            assert!(!entry.output.frames);
        }
        assert!(!caps.can_deliver_frames(Media::Video, &Codec::H264));
    }
    let frames = v2.open_video_decoder(VideoDecoderConfig {
        codec: Codec::H264,
        width: 1280,
        height: 720,
        ..Default::default()
    });
    let err = frames.err().unwrap();
    assert_eq!(err.kind, ErrorKind::Unsupported);
    assert_eq!(err.layer, Layer::Capability);
}

#[test]
fn v2_open_loads_media_sets_the_window_and_feeds_with_pts() {
    let _g = serial();
    let path = build(Flavor::V2);
    let control = Control::open(&path);
    control.clear();
    let backend = WebosBackend::with_library(&path).unwrap();
    let mut video = backend
        .open_presented_video_decoder(video_config(Codec::Hevc, Some("win-7")))
        .unwrap();
    let mut audio = backend
        .open_presented_audio_decoder(audio_config(Codec::Opus, Vec::new()))
        .unwrap();
    for n in 0..3i64 {
        video
            .submit(Chunk::new(vec![1, 2, 3, 4], 5000 + n * 1000, n == 0))
            .unwrap();
    }
    audio.submit(Chunk::new(vec![9; 20], 5000, true)).unwrap();
    pump(video.as_mut());
    pump(audio.as_mut());
    let log = control.take_log();
    assert_eq!(log[0], "NDL_DirectMediaInit app=");
    assert_eq!(log[1], "NDL_DirectMediaSetWindowId win-7");
    assert!(log[2].starts_with("NDL_DirectMediaLoad video=2 1920x1080 audio=none(0)"));
    assert_eq!(log[3], "NDL_DirectMediaUnload");
    assert!(log[4].starts_with("NDL_DirectMediaLoad video=2 1920x1080 audio=opus channels=2"));
    let plays: Vec<&String> = log
        .iter()
        .filter(|l| l.starts_with("NDL_DirectVideoPlay"))
        .collect();
    assert_eq!(
        plays,
        vec![
            "NDL_DirectVideoPlay size=4 pts=0",
            "NDL_DirectVideoPlay size=4 pts=1000",
            "NDL_DirectVideoPlay size=4 pts=2000"
        ]
    );
    assert!(log.contains(&"NDL_DirectAudioPlay size=20 pts=0".to_string()));
}

#[test]
fn v2_flush_waits_for_the_render_queue_to_drain() {
    let _g = serial();
    let path = build(Flavor::V2);
    let control = Control::open(&path);
    control.clear();
    let backend = WebosBackend::with_library(&path).unwrap();
    let mut video = backend
        .open_presented_video_decoder(video_config(Codec::H264, Some("w")))
        .unwrap();
    video.submit(Chunk::new(vec![1; 4], 0, true)).unwrap();
    let id = video.flush().unwrap();
    control.set_render_len(3);
    let held = pump(video.as_mut());
    assert!(!held
        .iter()
        .any(|e| matches!(e, Event::Flushed(_) | Event::Output(PresentEvent::Ended))));
    control.set_render_len(0);
    let done = pump(video.as_mut());
    assert!(done
        .iter()
        .any(|e| matches!(e, Event::Flushed(got) if *got == id)));
    control.set_render_len(0);
}

#[test]
fn a_full_render_queue_holds_input_back_without_blocking() {
    let _g = serial();
    let path = build(Flavor::V2);
    let control = Control::open(&path);
    control.clear();
    let backend = WebosBackend::with_library(&path).unwrap();
    let mut video = backend
        .open_presented_video_decoder(video_config(Codec::H264, Some("w")))
        .unwrap();
    control.set_render_len(100);
    let mut accepted = 0;
    loop {
        match video.submit(Chunk::new(vec![1; 4], accepted, accepted == 0)) {
            Ok(()) => accepted += 1,
            Err(SubmitError::Full(_)) => break,
            Err(SubmitError::Failed(e, _)) => panic!("{e}"),
        }
        pump(video.as_mut());
        assert!(accepted < 1000);
    }
    let log = control.take_log();
    assert!(!log.iter().any(|l| l.starts_with("NDL_DirectVideoPlay")));
    control.set_render_len(0);
    pump(video.as_mut());
    let log = control.take_log();
    assert_eq!(
        log.iter()
            .filter(|l| l.starts_with("NDL_DirectVideoPlay"))
            .count() as i64,
        accepted
    );
}

#[test]
fn v2_reset_flushes_the_render_buffer_and_starts_again() {
    let _g = serial();
    let path = build(Flavor::V2);
    let control = Control::open(&path);
    control.clear();
    let backend = WebosBackend::with_library(&path).unwrap();
    let mut video = backend
        .open_presented_video_decoder(video_config(Codec::H264, Some("w")))
        .unwrap();
    video.submit(Chunk::new(vec![1; 4], 100, true)).unwrap();
    pump(video.as_mut());
    video.reset().unwrap();
    assert!(control
        .take_log()
        .contains(&"NDL_DirectVideoFlushRenderBuffer".to_string()));
    assert!(video.submit(Chunk::new(vec![1; 4], 900, false)).is_err());
    video.submit(Chunk::new(vec![1; 4], 900, true)).unwrap();
    let events = pump(video.as_mut());
    assert!(events.iter().any(|e| matches!(
        e,
        Event::Output(PresentEvent::FirstFramePresented { pts_us: 900 })
    )));
    assert!(control
        .take_log()
        .contains(&"NDL_DirectVideoPlay size=4 pts=0".to_string()));
}

#[test]
fn v1_open_places_the_area_and_wraps_raw_aac_in_adts() {
    let _g = serial();
    let path = build(Flavor::V1);
    let control = Control::open(&path);
    control.clear();
    let backend = WebosBackend::with_library(&path).unwrap();
    let mut config = video_config(Codec::H264, None);
    config.target = PresentTarget::Layer {
        window: None,
        x: 10,
        y: 20,
        width: 640,
        height: 360,
    };
    let mut video = backend.open_presented_video_decoder(config).unwrap();
    let asc = SideData::AudioSpecificConfig(vec![0x11, 0x90]);
    let mut audio = backend
        .open_presented_audio_decoder(audio_config(Codec::Aac, vec![asc]))
        .unwrap();
    video.submit(Chunk::new(vec![1; 8], 0, true)).unwrap();
    audio.submit(Chunk::new(vec![2; 100], 0, true)).unwrap();
    pump(video.as_mut());
    pump(audio.as_mut());
    video
        .set_target(PresentTarget::Layer {
            window: None,
            x: 0,
            y: 0,
            width: 1280,
            height: 720,
        })
        .unwrap();
    let log = control.take_log();
    assert_eq!(log[0], "NDL_DirectMediaInit app= cb=false");
    assert_eq!(log[1], "NDL_DirectVideoOpen 1920x1080 source=1");
    assert_eq!(log[2], "NDL_DirectVideoSetArea 10 20 640 360");
    assert_eq!(
        log[3],
        "NDL_DirectAudioOpen channels=2 bits=16 source=3 frequency=10"
    );
    assert!(log.contains(&"NDL_DirectVideoPlay size=8".to_string()));
    assert!(log.contains(&"NDL_DirectAudioPlay size=107".to_string()));
    assert!(log.contains(&"NDL_DirectVideoSetArea 0 0 1280 720".to_string()));
}

#[test]
fn v1_refuses_what_the_abi_cannot_do() {
    let _g = serial();
    let backend = WebosBackend::with_library(&build(Flavor::V1)).unwrap();
    let err = backend
        .open_presented_video_decoder(video_config(Codec::Hevc, None))
        .err()
        .unwrap();
    assert_eq!(err.kind, ErrorKind::Unsupported);
    let err = backend
        .open_presented_audio_decoder(audio_config(Codec::Opus, Vec::new()))
        .err()
        .unwrap();
    assert_eq!(err.kind, ErrorKind::Unsupported);
}

#[test]
fn v2_without_a_window_id_creates_and_owns_an_exported_window() {
    let _g = serial();
    let ndl = build(Flavor::V2);
    let sdl = build_sdl();
    let ndl_control = Control::open(&ndl);
    let sdl_control = Control::open(&sdl);
    ndl_control.clear();
    sdl_control.clear();
    let backend = WebosBackend::with_libraries(&ndl, vec![sdl.clone()]).unwrap();
    let mut video = backend
        .open_presented_video_decoder(video_config(Codec::H264, None))
        .unwrap();
    let log = ndl_control.take_log();
    assert_eq!(log[0], "NDL_DirectMediaInit app=");
    assert_eq!(log[1], "NDL_DirectMediaSetWindowId fake-window-1");
    let sdl_log = sdl_control.take_log();
    assert_eq!(
        sdl_log,
        vec![
            "SDL_Init 0x20",
            "SDL_CreateWindow hwmedia 1920x1080 0x8",
            "SDL_webOSCreateExportedWindow 0",
            "SDL_webOSSetExportedWindow fake-window-1 src=0,0 1920x1080 dst=0,0 1920x1080"
        ]
    );
    video
        .set_target(PresentTarget::Layer {
            window: None,
            x: 100,
            y: 50,
            width: 960,
            height: 540,
        })
        .unwrap();
    assert_eq!(
        sdl_control.take_log(),
        vec!["SDL_webOSSetExportedWindow fake-window-1 src=0,0 1920x1080 dst=100,50 960x540"]
    );
    drop(video);
    assert_eq!(
        sdl_control.take_log(),
        vec![
            "SDL_webOSDestroyExportedWindow fake-window-1",
            "SDL_DestroyWindow"
        ]
    );
    drop(backend);
    assert_eq!(sdl_control.take_log(), vec!["SDL_Quit"]);
}

#[test]
fn an_application_window_id_is_used_without_touching_sdl() {
    let _g = serial();
    let ndl = build(Flavor::V2);
    let sdl = build_sdl();
    let ndl_control = Control::open(&ndl);
    let sdl_control = Control::open(&sdl);
    ndl_control.clear();
    sdl_control.clear();
    let backend = WebosBackend::with_libraries(&ndl, vec![sdl]).unwrap();
    let video = backend
        .open_presented_video_decoder(video_config(Codec::H264, Some("app-win")))
        .unwrap();
    assert_eq!(
        ndl_control.take_log()[1],
        "NDL_DirectMediaSetWindowId app-win"
    );
    drop(video);
    drop(backend);
    assert!(sdl_control.take_log().is_empty());
}

#[test]
fn an_sdl_video_init_failure_is_an_open_error() {
    let _g = serial();
    let ndl = build(Flavor::V2);
    let sdl = build_sdl();
    let sdl_control = Control::open(&sdl);
    sdl_control.clear();
    sdl_control.fail("SDL_Init", 0);
    let backend = WebosBackend::with_libraries(&ndl, vec![sdl]).unwrap();
    let err = backend
        .open_presented_video_decoder(video_config(Codec::H264, None))
        .err()
        .unwrap();
    assert!(err.to_string().contains("SDL_Init"), "{err}");
    sdl_control.clear();
}

#[test]
fn a_failed_exported_window_creation_is_an_open_error_and_quits_sdl() {
    let _g = serial();
    let ndl = build(Flavor::V2);
    let sdl = build_sdl();
    let sdl_control = Control::open(&sdl);
    sdl_control.clear();
    sdl_control.fail("SDL_webOSCreateExportedWindow", 0);
    let backend = WebosBackend::with_libraries(&ndl, vec![sdl]).unwrap();
    let err = backend
        .open_presented_video_decoder(video_config(Codec::H264, None))
        .err()
        .unwrap();
    assert!(
        err.to_string().contains("SDL_webOSCreateExportedWindow"),
        "{err}"
    );
    assert_eq!(sdl_control.take_log().last().unwrap(), "SDL_DestroyWindow");
    drop(backend);
    assert_eq!(sdl_control.take_log().last().unwrap(), "SDL_Quit");
    sdl_control.clear();
}

#[test]
fn an_sdl_crash_while_creating_the_window_is_a_clean_unsupported_error() {
    let _g = serial();
    let ndl = build(Flavor::V2);
    let sdl = build_sdl();
    let sdl_control = Control::open(&sdl);
    sdl_control.clear();
    sdl_control.fail("SDL_CreateWindow_crash", 0);
    let backend = WebosBackend::with_libraries(&ndl, vec![sdl]).unwrap();
    let err = backend
        .open_presented_video_decoder(video_config(Codec::H264, None))
        .err()
        .unwrap();
    assert_eq!(err.kind, ErrorKind::Unsupported);
    assert!(err.to_string().contains("crashed"), "{err}");
    sdl_control.clear();
}

#[test]
fn a_missing_sdl_library_is_no_hardware_without_a_window_id() {
    let _g = serial();
    let backend =
        WebosBackend::with_libraries(&build(Flavor::V2), vec!["/nonexistent/libSDL.so".into()])
            .unwrap();
    let err = backend
        .open_presented_video_decoder(video_config(Codec::H264, None))
        .err()
        .unwrap();
    assert_eq!(err.kind, ErrorKind::NoHardware);
}

#[test]
fn raw_aac_without_a_config_is_refused_on_v1() {
    let _g = serial();
    let backend = WebosBackend::with_library(&build(Flavor::V1)).unwrap();
    let mut audio = backend
        .open_presented_audio_decoder(audio_config(Codec::Aac, Vec::new()))
        .unwrap();
    match audio.submit(Chunk::new(vec![2; 100], 0, true)) {
        Err(SubmitError::Failed(e, _)) => assert_eq!(e.kind, ErrorKind::InvalidConfig),
        _ => panic!("raw aac without a config was accepted"),
    }
}

#[test]
fn an_ndl_failure_on_play_fails_the_instance() {
    let _g = serial();
    let path = build(Flavor::V2);
    let control = Control::open(&path);
    control.clear();
    control.fail("NDL_DirectVideoPlay", 1);
    let backend = WebosBackend::with_library(&path).unwrap();
    let mut video = backend
        .open_presented_video_decoder(video_config(Codec::H264, Some("w")))
        .unwrap();
    for n in 0..3i64 {
        video
            .submit(Chunk::new(vec![1; 4], n * 1000, n == 0))
            .unwrap();
    }
    let events = pump(video.as_mut());
    assert!(events.iter().any(|e| matches!(e, Event::Error(_))));
    assert!(video.submit(Chunk::new(vec![1; 4], 9, true)).is_err());
    assert!(video.flush().is_err());
    control.clear();
    video.reset().unwrap();
    video.submit(Chunk::new(vec![1; 4], 9, true)).unwrap();
    assert!(!pump(video.as_mut())
        .iter()
        .any(|e| matches!(e, Event::Error(_))));
}

#[test]
fn an_ndl_failure_on_load_and_init_is_an_open_error() {
    let _g = serial();
    let path = build(Flavor::V2);
    let control = Control::open(&path);
    control.clear();
    control.fail("NDL_DirectMediaLoad", 0);
    let backend = WebosBackend::with_library(&path).unwrap();
    let err = backend
        .open_presented_video_decoder(video_config(Codec::H264, Some("w")))
        .err()
        .unwrap();
    assert!(matches!(err.kind, ErrorKind::Platform(-1)));
    control.clear();
    control.fail("NDL_DirectMediaInit", 0);
    let backend = WebosBackend::with_library(&path).unwrap();
    let err = backend
        .open_presented_video_decoder(video_config(Codec::H264, Some("w")))
        .err()
        .unwrap();
    assert!(matches!(err.kind, ErrorKind::Platform(-1)));
    control.clear();
}

#[test]
fn dropping_an_instance_unloads_and_the_backend_quits() {
    let _g = serial();
    let path = build(Flavor::V2);
    let control = Control::open(&path);
    control.clear();
    {
        let backend = WebosBackend::with_library(&path).unwrap();
        let video = backend
            .open_presented_video_decoder(video_config(Codec::H264, Some("w")))
            .unwrap();
        drop(video);
    }
    let log = control.take_log();
    assert!(log.contains(&"NDL_DirectMediaUnload".to_string()));
    assert_eq!(log.last().unwrap(), "NDL_DirectMediaQuit");
}

#[test]
fn audio_waits_for_buffer_space() {
    let _g = serial();
    let path = build(Flavor::V2);
    let control = Control::open(&path);
    control.clear();
    let backend = WebosBackend::with_library(&path).unwrap();
    let mut audio = backend
        .open_presented_audio_decoder(audio_config(Codec::Opus, Vec::new()))
        .unwrap();
    control.set_audio_avail(4);
    audio.submit(Chunk::new(vec![9; 20], 0, true)).unwrap();
    pump(audio.as_mut());
    assert!(!control
        .take_log()
        .iter()
        .any(|l| l.starts_with("NDL_DirectAudioPlay")));
    control.set_audio_avail(65536);
    pump(audio.as_mut());
    assert!(control
        .take_log()
        .contains(&"NDL_DirectAudioPlay size=20 pts=0".to_string()));
}

#[test]
fn only_one_video_decoder_at_a_time() {
    let _g = serial();
    let backend = WebosBackend::with_library(&build(Flavor::V2)).unwrap();
    let first = backend
        .open_presented_video_decoder(video_config(Codec::H264, Some("w")))
        .unwrap();
    let err = backend
        .open_presented_video_decoder(video_config(Codec::H264, Some("w")))
        .err()
        .unwrap();
    assert_eq!(err.kind, ErrorKind::ResourceLimit);
    drop(first);
    assert!(backend
        .open_presented_video_decoder(video_config(Codec::H264, Some("w")))
        .is_ok());
}
