#![cfg(all(target_os = "linux", target_pointer_width = "64"))]

use std::time::{Duration, Instant};

use hwmedia::nvidia::INSTANCE_BOUND;
use hwmedia::NvidiaBackend;
use hwmedia::{Backend, Direction, ErrorKind, Media, RateControl, VideoEncoderConfig};

const DEADLINE: Duration = Duration::from_secs(120);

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
fn measured_limits_are_reported_and_hold() {
    let started = Instant::now();
    let Some(backend) = backend() else {
        return;
    };
    let caps = backend.capabilities();
    let mut reported = 0;
    for entry in caps.entries.iter().filter(|e| e.media == Media::Video) {
        println!(
            "{:?} {} max_instances {} (bound {})",
            entry.direction,
            entry.codec.name(),
            entry.max_instances,
            INSTANCE_BOUND
        );
        assert!(
            entry.max_instances <= INSTANCE_BOUND,
            "a measured limit never exceeds the probe bound"
        );
        reported += 1;
        if entry.direction != Direction::Encode {
            continue;
        }
        let wanted = if entry.max_instances == 0 {
            INSTANCE_BOUND
        } else {
            entry.max_instances
        };
        let mut held = Vec::new();
        for n in 0..wanted {
            match backend.open_video_encoder(encoder_config(entry.codec.clone())) {
                Ok(e) => held.push(e),
                Err(e) => panic!("encoder {n} of {wanted} was refused below the limit: {e}"),
            }
        }
        if entry.max_instances != 0 {
            let over = backend.open_video_encoder(encoder_config(entry.codec.clone()));
            let refused = over.err().expect("an instance over the limit was opened");
            assert_eq!(refused.kind, ErrorKind::ResourceLimit);
        }
        drop(held);
    }
    assert!(reported > 0);
    println!("elapsed {:?}", started.elapsed());
}
