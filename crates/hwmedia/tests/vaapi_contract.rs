#![cfg(target_os = "linux")]

use hwmedia::VaapiBackend;
use hwmedia::{
    Backend, Chunk, Codec, ErrorKind, Event, FlushId, FrameData, Instance, OutputPreference,
    PixelFormat, Plane, SubmitError, VideoDecoderConfig, VideoEncoderConfig, VideoEncoderInput,
    VideoFrame,
};

#[path = "support/streams.rs"]
mod streams;

const W: usize = 320;
const H: usize = 240;

fn frame(shift: usize, pts: i64) -> VideoFrame {
    let mut data = vec![128u8; W * H * 3 / 2];
    for y in 0..H {
        for x in 0..W {
            data[y * W + x] = (((x + shift * 4) * 3 + y * 2) % 200 + 20) as u8;
        }
    }
    VideoFrame {
        width: W as u32,
        height: H as u32,
        pts_us: pts,
        duration_us: None,
        color: Default::default(),
        hdr: None,
        data: FrameData::Cpu {
            format: PixelFormat::Nv12,
            planes: vec![Plane { data, stride: W }],
        },
    }
}

fn backend() -> Option<VaapiBackend> {
    if std::env::var_os("HWMEDIA_VAAPI_TESTS").is_none() {
        eprintln!("skipped: set HWMEDIA_VAAPI_TESTS=1 on a machine with a VA-API device");
        return None;
    }
    let b = VaapiBackend::probe();
    if b.capabilities()
        .find(
            hwmedia::Media::Video,
            hwmedia::Direction::Decode,
            &Codec::H264,
        )
        .is_empty()
    {
        panic!(
            "HWMEDIA_VAAPI_TESTS is set but the capability table has no h264 Decode entry: {}",
            b.status()
        );
    }
    Some(b)
}

fn has_encode(b: &VaapiBackend) -> bool {
    !b.capabilities()
        .find(
            hwmedia::Media::Video,
            hwmedia::Direction::Encode,
            &Codec::H264,
        )
        .is_empty()
}

fn require_encode(b: &VaapiBackend) -> bool {
    if has_encode(b) {
        return true;
    }
    eprintln!(
        "skipped: the VA-API driver {} reports no H.264 encode entrypoint",
        b.vendor()
    );
    false
}

fn refused_without_encode(b: &VaapiBackend) {
    if has_encode(b) {
        return;
    }
    let e = b
        .open_video_encoder(encoder_config())
        .err()
        .expect("the capability table has no H.264 encode entry but the encoder opened anyway");
    assert_eq!(e.kind, ErrorKind::Unsupported, "{e}");
}

fn encoder_config() -> VideoEncoderConfig {
    VideoEncoderConfig {
        codec: Codec::H264,
        width: W as u32,
        height: H as u32,
        frame_rate_num: 30,
        frame_rate_den: 1,
        bitrate_bps: 2_000_000,
        ..Default::default()
    }
}

fn decoder_config(output: OutputPreference) -> VideoDecoderConfig {
    VideoDecoderConfig {
        codec: Codec::H264,
        width: W as u32,
        height: H as u32,
        output,
        ..Default::default()
    }
}

fn stream(b: &VaapiBackend, count: usize, base: i64, key_at: Option<usize>) -> Vec<Chunk> {
    let mut enc = b.open_video_encoder(encoder_config()).unwrap();
    let mut out = Vec::new();
    for n in 0..count {
        let input = VideoEncoderInput {
            frame: frame(n, base + n as i64 * 1000),
            key_frame: key_at == Some(n),
        };
        assert!(enc.submit(input).is_ok());
        while let Some(e) = enc.poll() {
            if let Event::Output(c) = e {
                out.push(c);
            }
        }
    }
    out
}

fn decoder_stream(b: &VaapiBackend, count: usize, base: i64) -> Vec<Chunk> {
    if has_encode(b) {
        return stream(b, count, base, None);
    }
    let all = streams::chunks(&Codec::H264);
    assert!(
        all.len() >= count,
        "the fixture carries {} chunks, {count} were asked for",
        all.len()
    );
    all.into_iter()
        .take(count)
        .enumerate()
        .map(|(n, c)| Chunk::new(c.data, base + n as i64 * 1000, n == 0))
        .collect()
}

fn pump_until_flush<T>(
    inst: &mut dyn Instance<Input = impl Sized, Output = T>,
    id: FlushId,
    sink: &mut Vec<Event<T>>,
) {
    for _ in 0..20000 {
        match inst.poll() {
            Some(Event::Flushed(got)) if got == id => {
                sink.push(Event::Flushed(got));
                return;
            }
            Some(Event::Error(e)) => panic!("{e}"),
            Some(e) => sink.push(e),
            None => std::thread::sleep(std::time::Duration::from_millis(1)),
        }
    }
    panic!("flush never arrived");
}

fn pts_of(events: &[Event<VideoFrame>]) -> Vec<i64> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Output(f) => Some(f.pts_us),
            _ => None,
        })
        .collect()
}

fn feed_all(
    dec: &mut dyn Instance<Input = Chunk, Output = VideoFrame>,
    chunks: Vec<Chunk>,
    sink: &mut Vec<Event<VideoFrame>>,
) {
    for mut c in chunks {
        loop {
            match dec.submit(c) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => {
                    c = back;
                    while let Some(e) = dec.poll() {
                        sink.push(e);
                    }
                }
                Err(SubmitError::Failed(e, _)) => panic!("{e}"),
            }
        }
    }
}

#[test]
fn decoder_flush_barrier_and_order() {
    let Some(b) = backend() else { return };
    let mut dec = b
        .open_video_decoder(decoder_config(OutputPreference::Cpu(PixelFormat::Nv12)))
        .unwrap();
    let mut events = Vec::new();
    feed_all(dec.as_mut(), decoder_stream(&b, 6, 0), &mut events);
    let first = dec.flush().unwrap();
    feed_all(dec.as_mut(), decoder_stream(&b, 6, 1_000_000), &mut events);
    let second = dec.flush().unwrap();
    assert!(second > first);
    pump_until_flush(dec.as_mut(), second, &mut events);
    let at = |id| {
        events
            .iter()
            .position(|e| matches!(e, Event::Flushed(g) if *g == id))
            .unwrap()
    };
    assert!(at(first) < at(second));
    for (i, e) in events.iter().enumerate() {
        if let Event::Output(f) = e {
            assert_eq!(f.pts_us < 1_000_000, i < at(first));
        }
    }
    let pts = pts_of(&events);
    assert_eq!(pts.len(), 12);
    assert_eq!(pts[..6], [0, 1000, 2000, 3000, 4000, 5000]);
}

#[test]
fn decoder_reset_drops_pending_and_needs_key() {
    let Some(b) = backend() else { return };
    let mut dec = b
        .open_video_decoder(decoder_config(OutputPreference::Any))
        .unwrap();
    let old = decoder_stream(&b, 4, 0);
    for c in old.clone() {
        let _ = dec.submit(c);
    }
    dec.reset().unwrap();
    let delta = old[1].clone();
    match dec.submit(delta) {
        Err(SubmitError::Failed(e, _)) => assert_eq!(e.kind, ErrorKind::InvalidState),
        _ => panic!("delta chunk after reset was accepted"),
    }
    let mut events = Vec::new();
    feed_all(dec.as_mut(), decoder_stream(&b, 4, 5_000_000), &mut events);
    let id = dec.flush().unwrap();
    pump_until_flush(dec.as_mut(), id, &mut events);
    let pts = pts_of(&events);
    assert_eq!(pts.len(), 4);
    assert!(pts.iter().all(|p| *p >= 5_000_000));
}

#[test]
fn decoder_back_pressure_returns_input() {
    let Some(b) = backend() else { return };
    let mut dec = b
        .open_video_decoder(decoder_config(OutputPreference::Any))
        .unwrap();
    let chunks = decoder_stream(&b, streams::chunks(&Codec::H264).len(), 0);
    let mut full = false;
    for c in chunks {
        match dec.submit(c) {
            Ok(()) => {}
            Err(SubmitError::Full(back)) => {
                full = true;
                while dec.poll().is_some() {}
                assert!(dec.submit(back).is_ok());
                break;
            }
            Err(SubmitError::Failed(e, _)) => panic!("{e}"),
        }
    }
    assert!(full, "decoder never reported Full");
}

#[test]
fn decoder_native_frames_are_dmabuf() {
    let Some(b) = backend() else { return };
    let mut dec = b
        .open_video_decoder(decoder_config(OutputPreference::Native))
        .unwrap();
    let mut events = Vec::new();
    feed_all(dec.as_mut(), decoder_stream(&b, 2, 0), &mut events);
    let id = dec.flush().unwrap();
    pump_until_flush(dec.as_mut(), id, &mut events);
    let mut seen = 0;
    for e in &events {
        if let Event::Output(f) = e {
            let FrameData::Native(n) = &f.data else {
                panic!("not native")
            };
            assert_eq!(n.kind, hwmedia::NativeKind::DmaBuf);
            assert_eq!(n.drm_fourcc, 0x3231564e);
            assert!(!n.dma_planes.is_empty());
            assert!(n.dma_planes[0].stride >= W as u32);
            seen += 1;
        }
    }
    assert_eq!(seen, 2);
}

#[test]
fn encoder_key_frame_request_and_flush() {
    let Some(b) = backend() else { return };
    refused_without_encode(&b);
    if !require_encode(&b) {
        return;
    }
    let chunks = stream(&b, 6, 0, Some(3));
    assert!(chunks[0].key);
    assert!(!chunks[1].key && !chunks[2].key);
    assert!(chunks[3].key);
    assert!(!chunks[4].key);
    let pts: Vec<i64> = chunks.iter().map(|c| c.pts_us).collect();
    assert_eq!(pts, [0, 1000, 2000, 3000, 4000, 5000]);
}

#[test]
fn encoder_back_pressure_flush_reset_and_limits() {
    let Some(b) = backend() else { return };
    refused_without_encode(&b);
    if !require_encode(&b) {
        return;
    }
    let mut enc = b.open_video_encoder(encoder_config()).unwrap();
    let mut full = false;
    for n in 0..64 {
        match enc.submit(VideoEncoderInput {
            frame: frame(n, n as i64),
            key_frame: false,
        }) {
            Ok(()) => {}
            Err(SubmitError::Full(_)) => {
                full = true;
                break;
            }
            Err(SubmitError::Failed(e, _)) => panic!("{e}"),
        }
    }
    assert!(full);
    enc.reset().unwrap();
    assert!(enc.poll().is_none());
    assert!(enc
        .submit(VideoEncoderInput {
            frame: frame(0, 77),
            key_frame: false
        })
        .is_ok());
    let id = enc.flush().unwrap();
    let mut events = Vec::new();
    pump_until_flush(enc.as_mut(), id, &mut events);
    let outputs: Vec<i64> = events
        .iter()
        .filter_map(|e| match e {
            Event::Output(c) => Some(c.pts_us),
            _ => None,
        })
        .collect();
    assert_eq!(outputs, [77]);
    enc.close();
    enc.close();
    assert!(enc.poll().is_none());
    assert!(enc.flush().is_err());
}

#[test]
fn instance_limit_and_slot_release() {
    let Some(b) = backend() else { return };
    let limit = b
        .capabilities()
        .max_instances(
            hwmedia::Media::Video,
            hwmedia::Direction::Decode,
            &Codec::H264,
        )
        .unwrap();
    let mut held = Vec::new();
    for _ in 0..limit {
        held.push(
            b.open_video_decoder(decoder_config(OutputPreference::Any))
                .unwrap(),
        );
    }
    match b.open_video_decoder(decoder_config(OutputPreference::Any)) {
        Err(e) => assert_eq!(e.kind, ErrorKind::ResourceLimit),
        Ok(_) => panic!("opened over the limit"),
    }
    held.pop();
    assert!(b
        .open_video_decoder(decoder_config(OutputPreference::Any))
        .is_ok());
}

#[test]
fn unsupported_codec_is_refused_not_faked() {
    let Some(b) = backend() else { return };
    let mut cfg = decoder_config(OutputPreference::Any);
    cfg.codec = Codec::Vp8;
    assert_eq!(
        b.open_video_decoder(cfg).err().unwrap().kind,
        ErrorKind::Unsupported
    );
}
