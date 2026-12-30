#![cfg(all(target_os = "linux", target_pointer_width = "64"))]

use std::time::Duration;

use hwmedia::NvidiaBackend;
use hwmedia::{Backend, Direction, ErrorKind, RateControl, VideoEncoderConfig};

const DEADLINE: Duration = Duration::from_secs(120);
const PROBE_BUDGET: Duration = Duration::from_millis(2000);

fn watchdog() {
    std::thread::spawn(|| {
        std::thread::sleep(DEADLINE + Duration::from_secs(10));
        eprintln!("watchdog: the test exceeded its deadline");
        std::process::exit(86);
    });
}

fn backend() -> Option<NvidiaBackend> {
    if std::env::var_os("HWMEDIA_GPU_TESTS").is_none() {
        println!("skipped: set HWMEDIA_GPU_TESTS=1 and run under gpu-run 1");
        return None;
    }
    watchdog();
    match NvidiaBackend::probe_ordinal(0) {
        Ok(b) => Some(b),
        Err(e) => {
            println!("skipped: {e}");
            None
        }
    }
}

fn encoder_config(codec: hwmedia::Codec) -> VideoEncoderConfig {
    VideoEncoderConfig {
        codec,
        width: 320,
        height: 240,
        frame_rate_num: 30,
        frame_rate_den: 1,
        bitrate_bps: 1_000_000,
        rate_control: RateControl::Cbr,
        ..Default::default()
    }
}

#[test]
fn the_probe_does_not_measure_instance_limits() {
    let Some(_backend) = backend() else {
        return;
    };
    let started = std::time::Instant::now();
    let _probe = NvidiaBackend::probe_ordinal(0).expect("the probe re-runs");
    let elapsed = started.elapsed();
    println!("probe elapsed {elapsed:?}");
    assert!(
        elapsed < PROBE_BUDGET,
        "the capability probe took {elapsed:?}, it must not measure instance limits"
    );
}

fn hold_encoders(backend: &NvidiaBackend, codec: hwmedia::Codec, count: usize) -> Vec<usize> {
    let mut held = 0;
    while held < count {
        match backend.open_video_encoder(encoder_config(codec.clone())) {
            Ok(_) => held += 1,
            Err(e) => {
                assert_eq!(
                    e.kind,
                    ErrorKind::ResourceLimit,
                    "encode {codec:?} was refused for a reason that is not the limit: {e}"
                );
                break;
            }
        }
    }
    (0..held).collect()
}

#[test]
fn concurrent_decoder_opens_finish() {
    let Some(backend) = backend() else {
        return;
    };
    let backend = std::sync::Arc::new(backend);
    let started = std::time::Instant::now();
    let (done, results) = std::sync::mpsc::channel();
    for thread in 0..8 {
        let backend = backend.clone();
        let done = done.clone();
        std::thread::spawn(move || {
            let opened = backend.open_video_decoder(hwmedia::VideoDecoderConfig {
                codec: hwmedia::Codec::H264,
                width: 320,
                height: 240,
                ..Default::default()
            });
            done.send((thread, opened.map(|_| ()).map_err(|e| e.to_string())))
                .ok();
        });
    }
    for _ in 0..8 {
        let (thread, opened) = results
            .recv_timeout(DEADLINE)
            .expect("an open did not return");
        println!("thread {thread} {opened:?} after {:?}", started.elapsed());
        opened.expect("a decoder opened");
    }
    let elapsed = started.elapsed();
    assert!(
        elapsed < PROBE_BUDGET,
        "concurrent opens took {elapsed:?}, an open must not fill the hardware with probe instances"
    );
}

#[test]
fn measured_limits_refuse_and_release() {
    let Some(backend) = backend() else {
        return;
    };
    let caps = backend.capabilities();
    let mut checked = 0;
    for codec in [
        hwmedia::Codec::H264,
        hwmedia::Codec::Hevc,
        hwmedia::Codec::Av1,
    ] {
        if caps
            .find(hwmedia::Media::Video, Direction::Encode, &codec)
            .is_empty()
        {
            println!("encode {} is not offered, skipped", codec.name());
            continue;
        }
        let limit = backend.limits(Direction::Encode, &codec);
        if limit == 0 {
            println!("encode {} reports no limit, skipped", codec.name());
            continue;
        }
        let held = hold_encoders(&backend, codec.clone(), limit as usize + 1);
        println!(
            "encode {} held {} of the reported limit {limit}",
            codec.name(),
            held.len()
        );
        assert_eq!(
            held.len(),
            limit as usize,
            "encode {} refused below the reported limit {limit}",
            codec.name()
        );
        drop(held);
        backend
            .open_video_encoder(encoder_config(codec.clone()))
            .expect("an encoder opened after every held one was dropped");
        checked += 1;
    }
    if checked == 0 {
        println!("every offered encoder reports no limit, nothing to enforce");
    }
}
