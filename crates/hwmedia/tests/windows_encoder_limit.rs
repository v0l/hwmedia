#![cfg(target_os = "windows")]

use std::sync::{Mutex, MutexGuard, PoisonError};

use hwmedia::{Codec, Direction, ErrorKind, Media, VideoEncoderConfig};

const MORE_THAN_A_DRIVER_ALLOWS: usize = 40;

fn all_sessions() -> MutexGuard<'static, ()> {
    static SESSIONS: Mutex<()> = Mutex::new(());
    SESSIONS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn offered_codecs() -> Vec<Codec> {
    let caps = hwmedia::windows::backend().capabilities();
    [Codec::H264, Codec::Hevc]
        .into_iter()
        .filter(|codec| !caps.find(Media::Video, Direction::Encode, codec).is_empty())
        .collect()
}

fn config(codec: &Codec) -> VideoEncoderConfig {
    VideoEncoderConfig {
        codec: codec.clone(),
        width: 640,
        height: 360,
        frame_rate_num: 30,
        frame_rate_den: 1,
        bitrate_bps: 1_000_000,
        ..Default::default()
    }
}

#[test]
fn a_full_encoder_is_refused_as_a_resource_limit_and_recovers() {
    let _sessions = all_sessions();
    let backend = hwmedia::windows::backend();
    for codec in offered_codecs() {
        let mut held = Vec::new();
        let refusal = (0..MORE_THAN_A_DRIVER_ALLOWS).find_map(|_| {
            match backend.open_video_encoder(config(&codec)) {
                Ok(encoder) => {
                    held.push(encoder);
                    None
                }
                Err(e) => Some(e),
            }
        });
        println!("{codec}: {} open, then {refusal:?}", held.len());
        if let Some(e) = refusal {
            assert_eq!(e.kind, ErrorKind::ResourceLimit, "{codec}: {e}");
        }
        drop(held);
        backend
            .open_video_encoder(config(&codec))
            .unwrap_or_else(|e| panic!("{codec} after the others closed: {e}"));
    }
}

#[test]
fn opens_racing_for_the_last_session_never_blame_the_size() {
    let _sessions = all_sessions();
    for codec in offered_codecs() {
        let threads: Vec<_> = (0..MORE_THAN_A_DRIVER_ALLOWS / 2)
            .map(|_| {
                let codec = codec.clone();
                std::thread::spawn(move || {
                    let backend = hwmedia::windows::backend();
                    (0..6)
                        .filter_map(|_| backend.open_video_encoder(config(&codec)).err())
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let refusals: Vec<_> = threads
            .into_iter()
            .flat_map(|t| t.join().expect("open thread"))
            .collect();
        let wrong: Vec<_> = refusals
            .iter()
            .filter(|e| e.kind != ErrorKind::ResourceLimit)
            .collect();
        println!(
            "{codec}: {} refused, {} for another reason",
            refusals.len(),
            wrong.len()
        );
        assert!(wrong.is_empty(), "{codec}: {wrong:?}");
    }
}
