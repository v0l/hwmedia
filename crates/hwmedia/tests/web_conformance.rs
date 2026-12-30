#![cfg(target_arch = "wasm32")]

use std::sync::Arc;

use hwmedia::web::WebBackend;
use hwmedia::{
    Backend, Chunk, Codec, ColorSpace, Direction, ErrorKind, Event, FlushId, FrameData, Instance,
    Media, PixelFormat, Plane, SubmitError, Timed, VideoDecoderConfig, VideoEncoderConfig,
    VideoEncoderInput, VideoFrame,
};
use wasm_bindgen_test::*;

wasm_bindgen_test_configure!(run_in_browser);

const W: u32 = 128;
const H: u32 = 96;
const STEP: i64 = 33_000;

async fn sleep() {
    let f = js_sys::Function::new_with_args("", "return new Promise(r => setTimeout(r, 2))");
    let p: js_sys::Promise = f.call0(&wasm_bindgen::JsValue::NULL).unwrap().into();
    wasm_bindgen_futures::JsFuture::from(p).await.unwrap();
}

fn raw_frame(pts_us: i64, seed: u8) -> VideoFrame {
    let y: Vec<u8> = (0..W * H)
        .map(|i| (i as u8).wrapping_add(seed.wrapping_mul(7)))
        .collect();
    let uv = vec![128u8; (W * H / 4) as usize];
    VideoFrame {
        width: W,
        height: H,
        pts_us,
        duration_us: Some(STEP),
        color: ColorSpace::default(),
        hdr: None,
        data: FrameData::Cpu {
            format: PixelFormat::I420,
            planes: vec![
                Plane {
                    data: y,
                    stride: W as usize,
                },
                Plane {
                    data: uv.clone(),
                    stride: (W / 2) as usize,
                },
                Plane {
                    data: uv,
                    stride: (W / 2) as usize,
                },
            ],
        },
    }
}

fn decoder_config(codec: &Codec) -> VideoDecoderConfig {
    VideoDecoderConfig {
        codec: codec.clone(),
        width: W,
        height: H,
        allow_not_hardware: true,
        ..Default::default()
    }
}

fn encoder_config(codec: &Codec) -> VideoEncoderConfig {
    VideoEncoderConfig {
        codec: codec.clone(),
        width: W,
        height: H,
        frame_rate_num: 30,
        frame_rate_den: 1,
        bitrate_bps: 500_000,
        allow_not_hardware: true,
        ..Default::default()
    }
}

type Check = Result<(), String>;

fn check(cond: bool, message: &str) -> Check {
    if cond {
        Ok(())
    } else {
        Err(message.to_string())
    }
}

async fn pump<I, O>(
    inst: &mut dyn Instance<Input = I, Output = O>,
    sink: &mut Vec<Event<O>>,
    mut until: impl FnMut(&Event<O>) -> bool,
) -> Check {
    for _ in 0..3000 {
        match inst.poll() {
            None => sleep().await,
            Some(Event::Error(e)) => return Err(format!("error event: {e}")),
            Some(event) => {
                let stop = until(&event);
                sink.push(event);
                if stop {
                    return Ok(());
                }
            }
        }
    }
    Err("expected event never arrived".into())
}

async fn submit_all<I, O>(
    inst: &mut dyn Instance<Input = I, Output = O>,
    inputs: Vec<I>,
    sink: &mut Vec<Event<O>>,
) -> Check {
    for mut input in inputs {
        let mut tries = 0;
        loop {
            match inst.submit(input) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => {
                    input = back;
                    tries += 1;
                    check(tries < 3000, "queue stayed full while polling")?;
                    match inst.poll() {
                        Some(Event::Error(e)) => return Err(format!("error event: {e}")),
                        Some(event) => sink.push(event),
                        None => sleep().await,
                    }
                }
                Err(SubmitError::Failed(e, _)) => return Err(format!("submit failed: {e}")),
            }
        }
    }
    Ok(())
}

fn outputs<O: Timed>(events: &[Event<O>]) -> Vec<i64> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Output(o) => Some(o.pts_us()),
            _ => None,
        })
        .collect()
}

fn flushed_at<O>(events: &[Event<O>], id: FlushId) -> Option<usize> {
    events
        .iter()
        .position(|e| matches!(e, Event::Flushed(g) if *g == id))
}

async fn make_stream(
    backend: &Arc<dyn Backend>,
    codec: &Codec,
    base: i64,
    n: i64,
) -> Result<Vec<Chunk>, String> {
    let mut enc = backend
        .open_video_encoder(encoder_config(codec))
        .map_err(|e| format!("stream encoder: {e}"))?;
    let mut events = Vec::new();
    let inputs = (0..n)
        .map(|i| VideoEncoderInput {
            frame: raw_frame(base + i * STEP, i as u8),
            key_frame: false,
        })
        .collect();
    submit_all(enc.as_mut(), inputs, &mut events).await?;
    let id = enc.flush().map_err(|e| e.to_string())?;
    pump(
        enc.as_mut(),
        &mut events,
        |e| matches!(e, Event::Flushed(g) if *g == id),
    )
    .await?;
    let chunks: Vec<Chunk> = events
        .into_iter()
        .filter_map(|e| {
            if let Event::Output(c) = e {
                Some(c)
            } else {
                None
            }
        })
        .collect();
    check(chunks.len() as i64 == n, "stream encoder lost frames")?;
    check(chunks[0].key, "first stream chunk is not a key chunk")?;
    enc.close();
    Ok(chunks)
}

async fn decoder_cases(backend: &Arc<dyn Backend>, codec: &Codec) -> Vec<(String, Check)> {
    let mut results: Vec<(String, Check)> = Vec::new();
    let open = || {
        backend
            .open_video_decoder(decoder_config(codec))
            .map_err(|e| format!("open failed: {e}"))
    };
    macro_rules! case {
        ($name:literal, $body:expr) => {
            results.push((format!("{}_video_decoder_{}", codec, $name), $body.await));
        };
    }

    case!("submit_after_close_fails", async {
        let mut d = open()?;
        d.close();
        match d.submit(Chunk::new(vec![0; 8], 0, true)) {
            Err(SubmitError::Failed(e, _)) if e.kind == ErrorKind::InvalidState => {}
            _ => return Err("submit after close was not InvalidState".into()),
        }
        check(d.flush().is_err(), "flush after close accepted")?;
        check(d.reset().is_err(), "reset after close accepted")?;
        check(d.poll().is_none(), "poll after close returned an event")
    });
    case!("close_is_idempotent", async {
        let mut d = open()?;
        d.close();
        d.close();
        drop(d);
        let mut again = open()?;
        again.close();
        again.close();
        Ok(())
    });
    case!("poll_never_blocks", async {
        let mut d = open()?;
        for _ in 0..1000 {
            check(d.poll().is_none(), "idle instance produced events")?;
        }
        d.close();
        Ok(())
    });
    case!("delta_first_is_refused", async {
        let mut d = open()?;
        match d.submit(Chunk::new(vec![0; 8], 0, false)) {
            Err(SubmitError::Failed(e, _)) if e.kind == ErrorKind::InvalidState => Ok(()),
            _ => Err("a delta chunk was accepted before a key chunk".into()),
        }
    });
    case!("back_pressure_returns_input", async {
        let stream = make_stream(backend, codec, 0, 4).await?;
        let mut d = open()?;
        let mut full_at = None;
        for n in 0..10_000i64 {
            let c = Chunk {
                pts_us: n * STEP,
                ..stream[0].clone()
            };
            match d.submit(c) {
                Ok(()) => {}
                Err(SubmitError::Full(_)) => {
                    full_at = Some(n);
                    break;
                }
                Err(SubmitError::Failed(e, _)) => return Err(format!("submit failed: {e}")),
            }
        }
        check(full_at.is_some(), "queue never reported Full")?;
        let mut accepted = false;
        for _ in 0..3000 {
            while let Some(event) = d.poll() {
                if let Event::Error(e) = event {
                    return Err(format!("error event: {e}"));
                }
            }
            if d.submit(Chunk {
                pts_us: 9_000_000,
                ..stream[0].clone()
            })
            .is_ok()
            {
                accepted = true;
                break;
            }
            sleep().await;
        }
        d.close();
        check(accepted, "draining output did not make room for input")
    });
    case!("flush_barrier_and_timestamps", async {
        let stream = make_stream(backend, codec, 7_000, 7).await?;
        let second_segment = make_stream(backend, codec, 7_000 + 7 * STEP, 7).await?;
        let mut d = open()?;
        let mut events = Vec::new();
        submit_all(d.as_mut(), stream, &mut events).await?;
        let first = d.flush().map_err(|e| e.to_string())?;
        match d.submit(Chunk {
            key: false,
            ..second_segment[1].clone()
        }) {
            Err(SubmitError::Failed(e, _)) if e.kind == ErrorKind::InvalidState => {}
            _ => return Err("a delta chunk was accepted right after a flush".into()),
        }
        submit_all(d.as_mut(), second_segment, &mut events).await?;
        let second = d.flush().map_err(|e| e.to_string())?;
        check(second > first, "flush ids did not grow")?;
        pump(
            d.as_mut(),
            &mut events,
            |e| matches!(e, Event::Flushed(g) if *g == second),
        )
        .await?;
        let a = flushed_at(&events, first).ok_or("first flush id never arrived")?;
        let b = flushed_at(&events, second).ok_or("second flush id never arrived")?;
        check(a < b, "flushed ids arrived out of order")?;
        let mut early = 0;
        for (i, e) in events.iter().enumerate() {
            if let Event::Output(o) = e {
                let is_early = o.pts_us < 7_000 + 7 * STEP;
                check(is_early == (i < a), "output crossed the flush barrier")?;
                early += 1;
            }
        }
        check(early == 14, "outputs were lost or duplicated")?;
        let got = outputs(&events);
        let want: Vec<i64> = (0..14).map(|i| 7_000 + i * STEP).collect();
        d.close();
        check(
            got == want,
            &format!("timestamps changed: {got:?} wanted {want:?}"),
        )
    });
    case!("reset_drops_pending_work", async {
        let old = make_stream(backend, codec, 0, 6).await?;
        let fresh = make_stream(backend, codec, 5_000_000, 6).await?;
        let mut d = open()?;
        for c in &old {
            if d.submit(c.clone()).is_err() {
                break;
            }
        }
        d.reset().map_err(|e| e.to_string())?;
        match d.submit(Chunk {
            key: false,
            ..fresh[1].clone()
        }) {
            Err(SubmitError::Failed(e, _)) if e.kind == ErrorKind::InvalidState => {}
            _ => return Err("a delta chunk was accepted after reset".into()),
        }
        let mut events = Vec::new();
        submit_all(d.as_mut(), fresh, &mut events).await?;
        let id = d.flush().map_err(|e| e.to_string())?;
        pump(
            d.as_mut(),
            &mut events,
            |e| matches!(e, Event::Flushed(g) if *g == id),
        )
        .await?;
        let pts = outputs(&events);
        d.close();
        check(
            pts.iter().all(|p| *p >= 5_000_000),
            "output from before the reset was delivered",
        )?;
        check(pts.len() == 6, "work after the reset was lost")
    });
    case!("drop_releases_instance_slot", async {
        for _ in 0..6 {
            drop(open()?);
        }
        Ok(())
    });
    results
}

async fn encoder_cases(backend: &Arc<dyn Backend>, codec: &Codec) -> Vec<(String, Check)> {
    let mut results: Vec<(String, Check)> = Vec::new();
    let open = || {
        backend
            .open_video_encoder(encoder_config(codec))
            .map_err(|e| format!("open failed: {e}"))
    };
    let inputs = |base: i64, n: i64, key_at: Option<i64>| -> Vec<VideoEncoderInput> {
        (0..n)
            .map(|i| VideoEncoderInput {
                frame: raw_frame(base + i * STEP, i as u8),
                key_frame: key_at == Some(i),
            })
            .collect()
    };
    macro_rules! case {
        ($name:literal, $body:expr) => {
            results.push((format!("{}_video_encoder_{}", codec, $name), $body.await));
        };
    }
    case!("submit_after_close_fails", async {
        let mut e = open()?;
        e.close();
        match e.submit(VideoEncoderInput {
            frame: raw_frame(0, 0),
            key_frame: true,
        }) {
            Err(SubmitError::Failed(err, _)) if err.kind == ErrorKind::InvalidState => {}
            _ => return Err("submit after close was not InvalidState".into()),
        }
        check(
            e.flush().is_err() && e.reset().is_err(),
            "flush or reset after close accepted",
        )?;
        check(e.poll().is_none(), "poll after close returned an event")
    });
    case!("close_is_idempotent", async {
        let mut e = open()?;
        e.close();
        e.close();
        drop(e);
        Ok(())
    });
    case!("poll_never_blocks", async {
        let mut e = open()?;
        for _ in 0..1000 {
            check(e.poll().is_none(), "idle instance produced events")?;
        }
        Ok(())
    });
    case!("back_pressure_returns_input", async {
        let mut e = open()?;
        let mut full = false;
        for i in 0..10_000i64 {
            match e.submit(VideoEncoderInput {
                frame: raw_frame(i * STEP, i as u8),
                key_frame: false,
            }) {
                Ok(()) => {}
                Err(SubmitError::Full(back)) => {
                    check(back.frame.pts_us == i * STEP, "input was not handed back")?;
                    full = true;
                    break;
                }
                Err(SubmitError::Failed(err, _)) => return Err(format!("submit failed: {err}")),
            }
        }
        check(full, "queue never reported Full")?;
        let mut accepted = false;
        for _ in 0..3000 {
            while e.poll().is_some() {}
            if e.submit(VideoEncoderInput {
                frame: raw_frame(0, 1),
                key_frame: false,
            })
            .is_ok()
            {
                accepted = true;
                break;
            }
            sleep().await;
        }
        check(accepted, "draining output did not make room for input")
    });
    case!("flush_barrier_and_timestamps", async {
        let mut e = open()?;
        let mut events = Vec::new();
        submit_all(e.as_mut(), inputs(7_000, 7, None), &mut events).await?;
        let first = e.flush().map_err(|x| x.to_string())?;
        submit_all(e.as_mut(), inputs(7_000 + 7 * STEP, 7, None), &mut events).await?;
        let second = e.flush().map_err(|x| x.to_string())?;
        check(second > first, "flush ids did not grow")?;
        pump(
            e.as_mut(),
            &mut events,
            |ev| matches!(ev, Event::Flushed(g) if *g == second),
        )
        .await?;
        let a = flushed_at(&events, first).ok_or("first flush id never arrived")?;
        let b = flushed_at(&events, second).ok_or("second flush id never arrived")?;
        check(a < b, "flushed ids arrived out of order")?;
        for (i, ev) in events.iter().enumerate() {
            if let Event::Output(o) = ev {
                check(
                    (o.pts_us < 7_000 + 7 * STEP) == (i < a),
                    "output crossed the flush barrier",
                )?;
            }
        }
        let got = outputs(&events);
        let want: Vec<i64> = (0..14).map(|i| 7_000 + i * STEP).collect();
        check(
            got == want,
            &format!("timestamps changed: {got:?} wanted {want:?}"),
        )
    });
    case!("reset_drops_pending_work", async {
        let mut e = open()?;
        for inp in inputs(0, 6, None) {
            if e.submit(inp).is_err() {
                break;
            }
        }
        e.reset().map_err(|x| x.to_string())?;
        let mut events = Vec::new();
        submit_all(e.as_mut(), inputs(5_000_000, 6, None), &mut events).await?;
        let id = e.flush().map_err(|x| x.to_string())?;
        pump(
            e.as_mut(),
            &mut events,
            |ev| matches!(ev, Event::Flushed(g) if *g == id),
        )
        .await?;
        let pts = outputs(&events);
        check(
            pts.iter().all(|p| *p >= 5_000_000),
            "output from before the reset was delivered",
        )?;
        check(pts.len() == 6, "work after the reset was lost")
    });
    case!("key_frame_request", async {
        let mut e = open()?;
        let mut events = Vec::new();
        submit_all(e.as_mut(), inputs(0, 6, Some(3)), &mut events).await?;
        let id = e.flush().map_err(|x| x.to_string())?;
        pump(
            e.as_mut(),
            &mut events,
            |ev| matches!(ev, Event::Flushed(g) if *g == id),
        )
        .await?;
        let keys: Vec<bool> = events
            .iter()
            .filter_map(|ev| {
                if let Event::Output(c) = ev {
                    Some(c.key)
                } else {
                    None
                }
            })
            .collect();
        check(keys.len() == 6, "encoder lost frames")?;
        check(keys[0], "the first output was not a key chunk")?;
        check(
            keys[3],
            "a requested key frame did not come out as a key chunk",
        )?;
        check(!keys[1] && !keys[2], "unrequested frames were key chunks")
    });
    case!("drop_releases_instance_slot", async {
        for _ in 0..6 {
            drop(open()?);
        }
        Ok(())
    });
    results
}

fn instance_limit(
    backend: &Arc<dyn Backend>,
    caps: &hwmedia::Capabilities,
    codec: &Codec,
    direction: Direction,
) -> Check {
    let Some(limit) = caps.max_instances(Media::Video, direction, codec) else {
        return Ok(());
    };
    let mut held: Vec<Box<dyn std::any::Any>> = Vec::new();
    for _ in 0..limit {
        match direction {
            Direction::Decode => held.push(Box::new(
                backend
                    .open_video_decoder(decoder_config(codec))
                    .map_err(|e| e.to_string())?,
            )),
            Direction::Encode => held.push(Box::new(
                backend
                    .open_video_encoder(encoder_config(codec))
                    .map_err(|e| e.to_string())?,
            )),
        }
    }
    let over = match direction {
        Direction::Decode => backend.open_video_decoder(decoder_config(codec)).err(),
        Direction::Encode => backend.open_video_encoder(encoder_config(codec)).err(),
    };
    match over {
        Some(e) if e.kind == ErrorKind::ResourceLimit => Ok(()),
        _ => Err("instance over the limit was not refused with ResourceLimit".into()),
    }
}

fn refusal_cases(backend: &Arc<dyn Backend>) -> Vec<(String, Check)> {
    let mut results = Vec::new();
    let mut unsupported = decoder_config(&Codec::ProRes);
    unsupported.allow_not_hardware = true;
    results.push((
        "unsupported_config_is_refused".to_string(),
        match backend.open_video_decoder(unsupported) {
            Err(e) if e.kind == ErrorKind::Unsupported => Ok(()),
            Err(e) => Err(format!("wrong refusal {e}")),
            Ok(_) => Err("unsupported codec opened".into()),
        },
    ));
    let mut zero = decoder_config(&Codec::Vp8);
    zero.width = 0;
    results.push((
        "invalid_config_is_refused".to_string(),
        match backend.open_video_decoder(zero) {
            Err(e) if e.kind == ErrorKind::InvalidConfig => Ok(()),
            Err(e) => Err(format!("wrong refusal {e}")),
            Ok(_) => Err("a zero width config opened".into()),
        },
    ));
    results
}

#[wasm_bindgen_test]
async fn conformance() {
    let web = WebBackend::new();
    assert!(
        web.capabilities().entries.is_empty(),
        "capabilities were not empty before the probe"
    );
    let caps = web.probe().await;
    let mut log = String::new();
    log.push_str("PROBE (prefer-hardware vs no-preference)\n");
    log.push_str(&web.report().text());
    log.push_str(&caps.table());
    let backend: Arc<dyn Backend> = Arc::new(web.clone());
    let honest_refusal = {
        let mut strict = decoder_config(&Codec::Vp8);
        strict.allow_not_hardware = false;
        match backend.open_video_decoder(strict) {
            Err(e) => e.kind == ErrorKind::NoHardware,
            Ok(_) => !caps
                .find(Media::Video, Direction::Decode, &Codec::Vp8)
                .iter()
                .any(|e| e.implementation == hwmedia::Implementation::NotHardware),
        }
    };
    assert!(
        honest_refusal,
        "a not hardware codec opened without allow_not_hardware"
    );
    let mut results = refusal_cases(&backend);
    let mut ran = Vec::new();
    for codec in [Codec::Vp8, Codec::H264, Codec::Vp9, Codec::Av1, Codec::Hevc] {
        let can = |d| !caps.find(Media::Video, d, &codec).is_empty();
        if can(Direction::Decode) && can(Direction::Encode) {
            ran.push(codec.to_string());
            results.extend(encoder_cases(&backend, &codec).await);
            results.extend(decoder_cases(&backend, &codec).await);
            for direction in [Direction::Decode, Direction::Encode] {
                results.push((
                    format!("{codec}_{direction:?}_instance_limit_is_enforced"),
                    instance_limit(&backend, &caps, &codec, direction),
                ));
            }
        }
    }
    log.push_str(&format!("codecs run: {ran:?}\n"));
    let mut failed = 0;
    for (name, r) in &results {
        match r {
            Ok(()) => log.push_str(&format!("ok   {name}\n")),
            Err(e) => {
                failed += 1;
                log.push_str(&format!("FAIL {name}: {e}\n"))
            }
        }
    }
    web_sys::console::log_1(&log.clone().into());
    assert!(!ran.is_empty(), "no codec could be tested\n{log}");
    assert!(failed == 0, "{failed} cases failed\n{log}");
}
