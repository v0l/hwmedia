#![cfg(all(target_os = "linux", feature = "v4l2"))]

use hwmedia::v4l2::V4l2Backend;
use hwmedia::{
    Backend, Codec, Event, FrameData, OutputPreference, SubmitError, VideoDecoderConfig,
};

const STREAM: &[u8] = include_bytes!("fixtures/hevc_b.h265");
const REFERENCE: &[u8] = include_bytes!("fixtures/hevc_b.nv12");

#[path = "support/streams.rs"]
mod streams;

#[test]
fn a_board_with_a_stateless_hevc_node_offers_it_with_a_size_limit() {
    if std::env::var("HWMEDIA_V4L2_STATELESS_DEVICE").is_err() {
        eprintln!("skipped: set HWMEDIA_V4L2_STATELESS_DEVICE=/dev/videoN on a machine with a stateless HEVC decoder");
        return;
    }
    let caps = V4l2Backend::probe()
        .expect("probe every node")
        .capabilities();
    let hevc = caps
        .entries
        .iter()
        .find(|e| e.codec == Codec::Hevc)
        .expect("HEVC offered");
    assert!(
        hevc.max_width > 0 && hevc.max_height > 0,
        "{}",
        caps.table()
    );
}

#[test]
fn the_stateless_hevc_decoder_matches_the_reference_decode_bit_for_bit() {
    let Ok(device) = std::env::var("HWMEDIA_V4L2_STATELESS_DEVICE") else {
        eprintln!("skipped: set HWMEDIA_V4L2_STATELESS_DEVICE=/dev/videoN on a machine with a stateless HEVC decoder");
        return;
    };
    let backend = V4l2Backend::with_device(&device).expect("probe the stateless node");
    let mut decoder = backend
        .open_video_decoder(VideoDecoderConfig {
            codec: Codec::Hevc,
            width: 320,
            height: 240,
            output: OutputPreference::Any,
            allow_not_hardware: true,
            ..Default::default()
        })
        .expect("open");
    let mut got: Vec<(i64, Vec<u8>)> = Vec::new();
    let mut take = |decoder: &mut Box<hwmedia::VideoDecoder>| {
        while let Some(e) = decoder.poll() {
            match e {
                Event::Output(f) => {
                    let FrameData::Cpu { planes, .. } = f.data else {
                        panic!("cpu frame expected");
                    };
                    got.push((f.pts_us, planes[0].data.clone()));
                }
                Event::Error(e) => panic!("{e}"),
                _ => {}
            }
        }
    };
    for chunk in streams::hevc_units(STREAM, streams::FRAME_US) {
        let mut c = chunk;
        loop {
            match decoder.submit(c) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => {
                    c = back;
                    take(&mut decoder);
                }
                Err(SubmitError::Failed(e, _)) => panic!("{e}"),
            }
        }
        take(&mut decoder);
    }
    decoder.flush().unwrap();
    take(&mut decoder);
    assert_eq!(got.len(), 24);
    let frame_bytes = 320 * 240 * 3 / 2;
    let mut decoded: Vec<u8> = Vec::new();
    for (_, data) in &got {
        decoded.extend_from_slice(data);
    }
    assert_eq!(decoded.len(), REFERENCE.len());
    for (n, (a, b)) in decoded
        .chunks(frame_bytes)
        .zip(REFERENCE.chunks(frame_bytes))
        .enumerate()
    {
        assert!(a == b, "frame {n} differs from the reference");
    }
}
