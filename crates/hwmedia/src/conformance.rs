use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::{
    Backend, Chunk, Codec, ColorSpace, ErrorKind, Event, FlushId, FrameData, Instance, PixelFormat,
    Plane, SubmitError, Timed, VideoDecoderConfig, VideoEncoderConfig, VideoEncoderInput,
    VideoFrame,
};

type Check = Result<(), String>;

mod audio;
mod images;
mod presented;

pub use audio::{run_audio, AudioStreams, AudioSubject};
pub use images::{gradient_rgba, run_images, ImageSubject};
pub use presented::{run_presented, PresentedSubject};

pub struct RealStreams {
    pub chunk: Arc<dyn Fn(i64) -> Chunk + Send + Sync>,
    pub frame: Arc<dyn Fn(i64) -> VideoFrame + Send + Sync>,
    pub decoder_outputs_sorted: bool,
}

pub struct Subject {
    pub name: String,
    pub factory: Box<dyn Fn() -> Arc<dyn Backend>>,
    pub video_decoder: VideoDecoderConfig,
    pub video_encoder: VideoEncoderConfig,
    pub unsupported_codec: Codec,
    pub real: Option<RealStreams>,
}

pub struct Report {
    pub results: Vec<(String, Check)>,
    pub skipped: Vec<(String, String)>,
}

impl Report {
    pub fn new(results: Vec<(String, Check)>) -> Self {
        Self {
            results,
            skipped: Vec::new(),
        }
    }

    pub fn passed(&self) -> bool {
        self.results.iter().all(|(_, r)| r.is_ok())
    }

    pub fn lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .results
            .iter()
            .map(|(name, r)| match r {
                Ok(()) => format!("ok   {name}"),
                Err(e) => format!("FAIL {name}: {e}"),
            })
            .collect();
        lines.extend(
            self.skipped
                .iter()
                .map(|(name, reason)| format!("SKIPPED {name}: {reason}")),
        );
        lines
    }
}

pub fn cpu_frame(pts_us: i64) -> VideoFrame {
    VideoFrame {
        width: 16,
        height: 16,
        pts_us,
        duration_us: None,
        color: ColorSpace::default(),
        hdr: None,
        data: FrameData::Cpu {
            format: PixelFormat::Nv12,
            planes: vec![Plane {
                data: vec![0; 16 * 16 * 3 / 2],
                stride: 16,
            }],
        },
    }
}

fn check(cond: bool, message: impl Into<String>) -> Check {
    if cond {
        Ok(())
    } else {
        Err(message.into())
    }
}

const PATTERN: [i64; 7] = [0, 3, 1, 2, 6, 4, 5];
const STEP_US: i64 = 1000;
const PUMP_LIMIT: usize = 5000;
const POLL_WAIT: Duration = Duration::from_millis(1);
const FULL_PROBES: usize = 8;

type Open<I, O> = Box<dyn Fn() -> crate::Result<Box<dyn Instance<Input = I, Output = O>>>>;

struct Rig<I, O> {
    open: Open<I, O>,
    make: Box<dyn Fn(i64, bool) -> I>,
    digest: Box<dyn Fn(&I) -> u64>,
    start_key: bool,
    outputs_sorted: bool,
    max_instances: Option<u32>,
}

fn batch(base: i64) -> Vec<i64> {
    PATTERN.iter().map(|p| base + p * STEP_US).collect()
}

fn pump<I, O>(
    inst: &mut dyn Instance<Input = I, Output = O>,
    sink: &mut Vec<Event<O>>,
    mut until: impl FnMut(&Event<O>) -> bool,
) -> Check {
    for _ in 0..PUMP_LIMIT {
        match inst.poll() {
            None => std::thread::sleep(POLL_WAIT),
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

fn feed<I, O>(
    rig: &Rig<I, O>,
    inst: &mut dyn Instance<Input = I, Output = O>,
    base: i64,
    sink: &mut Vec<Event<O>>,
) -> Check {
    for (n, pts) in batch(base).into_iter().enumerate() {
        let mut input = (rig.make)(pts, rig.start_key && n == 0);
        let mut tries = 0;
        loop {
            match inst.submit(input) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => {
                    input = back;
                    tries += 1;
                    check(tries < PUMP_LIMIT, "queue stayed full while polling")?;
                    match inst.poll() {
                        Some(Event::Error(e)) => return Err(format!("error event: {e}")),
                        Some(event) => sink.push(event),
                        None => std::thread::sleep(POLL_WAIT),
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
        .position(|e| matches!(e, Event::Flushed(got) if *got == id))
}

fn open<I, O>(rig: &Rig<I, O>) -> Result<Box<dyn Instance<Input = I, Output = O>>, String> {
    (rig.open)().map_err(|e| format!("open failed: {e}"))
}

fn submit_after_close<I: 'static, O: Timed + 'static>(rig: &Rig<I, O>) -> Check {
    let mut inst = open(rig)?;
    inst.close();
    match inst.submit((rig.make)(0, true)) {
        Err(SubmitError::Failed(e, _)) if e.kind == ErrorKind::InvalidState => {}
        Err(SubmitError::Full(_)) => return Err("closed instance said Full".into()),
        Err(SubmitError::Failed(e, _)) => return Err(format!("wrong refusal: {e}")),
        Ok(()) => return Err("submit after close was accepted".into()),
    }
    check(inst.flush().is_err(), "flush after close was accepted")?;
    check(inst.reset().is_err(), "reset after close was accepted")?;
    check(inst.poll().is_none(), "poll after close returned an event")
}

fn close_idempotent<I: 'static, O: Timed + 'static>(rig: &Rig<I, O>) -> Check {
    let mut inst = open(rig)?;
    inst.close();
    inst.close();
    drop(inst);
    let mut again = open(rig)?;
    again.close();
    again.close();
    Ok(())
}

fn poll_never_blocks<I: Send + 'static, O: Timed + Send + 'static>(rig: &Rig<I, O>) -> Check {
    let mut inst = open(rig)?;
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let started = Instant::now();
        let mut events = 0;
        for _ in 0..1000 {
            if inst.poll().is_some() {
                events += 1;
            }
        }
        let _ = tx.send((events, started.elapsed()));
        inst.close();
    });
    let outcome = rx.recv_timeout(Duration::from_secs(10));
    match outcome {
        Ok((events, _)) => {
            let _ = worker.join();
            check(events == 0, "idle instance produced events")
        }
        Err(_) => Err("1000 idle polls did not return in 10 seconds".into()),
    }
}

fn back_pressure<I: Timed + 'static, O: Timed + 'static>(rig: &Rig<I, O>) -> Check {
    let mut inst = open(rig)?;
    let mut full_at = None;
    for n in 0..10_000i64 {
        match inst.submit((rig.make)(n * STEP_US, rig.start_key && n == 0)) {
            Ok(()) => {}
            Err(SubmitError::Full(back)) => {
                let _ = back;
                full_at = Some(n);
                break;
            }
            Err(SubmitError::Failed(e, _)) => return Err(format!("submit failed: {e}")),
        }
    }
    let Some(full_at) = full_at else {
        return Err("queue never reported Full in 10000 submits".into());
    };
    for _ in 0..FULL_PROBES {
        let rejected = (rig.make)(full_at * STEP_US, false);
        let (pts, digest) = (rejected.pts_us(), (rig.digest)(&rejected));
        match inst.submit(rejected) {
            Err(SubmitError::Full(back)) => {
                check(
                    back.pts_us() == pts && (rig.digest)(&back) == digest,
                    "Full returned a different input than the one submitted",
                )?;
            }
            Err(SubmitError::Failed(e, _)) => return Err(format!("submit failed: {e}")),
            Ok(()) => break,
        }
    }
    let mut sink = Vec::new();
    let mut accepted = false;
    for _ in 0..PUMP_LIMIT {
        while let Some(event) = inst.poll() {
            if let Event::Error(e) = event {
                return Err(format!("error event: {e}"));
            }
            sink.push(event);
        }
        if inst.submit((rig.make)(full_at * STEP_US, false)).is_ok() {
            accepted = true;
            break;
        }
        std::thread::sleep(POLL_WAIT);
    }
    check(accepted, "draining output did not make room for input")
}

fn flush_barrier_ordering<I: 'static, O: Timed + 'static>(rig: &Rig<I, O>) -> Check {
    let mut inst = open(rig)?;
    let mut events = Vec::new();
    feed(rig, inst.as_mut(), 0, &mut events)?;
    let first = inst.flush().map_err(|e| e.to_string())?;
    feed(rig, inst.as_mut(), 1_000_000, &mut events)?;
    let second = inst.flush().map_err(|e| e.to_string())?;
    check(second > first, "flush ids did not grow")?;
    pump(
        inst.as_mut(),
        &mut events,
        |e| matches!(e, Event::Flushed(id) if *id == second),
    )?;
    let at_first = flushed_at(&events, first).ok_or("first flush id never arrived")?;
    let at_second = flushed_at(&events, second).ok_or("second flush id never arrived")?;
    check(at_first < at_second, "flushed ids arrived out of order")?;
    for (i, event) in events.iter().enumerate() {
        if let Event::Output(o) = event {
            let early = o.pts_us() < 1_000_000;
            check(
                early == (i < at_first),
                format!("output with pts {} crossed the flush barrier", o.pts_us()),
            )?;
        }
    }
    check(
        outputs(&events).len() == 2 * PATTERN.len(),
        "outputs were lost or duplicated",
    )
}

fn reset_drops_pending<I: 'static, O: Timed + 'static>(rig: &Rig<I, O>) -> Check {
    let mut inst = open(rig)?;
    for (n, pts) in batch(0).into_iter().enumerate() {
        if inst
            .submit((rig.make)(pts, rig.start_key && n == 0))
            .is_err()
        {
            break;
        }
    }
    inst.reset().map_err(|e| e.to_string())?;
    let mut events = Vec::new();
    feed(rig, inst.as_mut(), 5_000_000, &mut events)?;
    let id = inst.flush().map_err(|e| e.to_string())?;
    pump(
        inst.as_mut(),
        &mut events,
        |e| matches!(e, Event::Flushed(got) if *got == id),
    )?;
    let pts = outputs(&events);
    check(
        pts.iter().all(|p| *p >= 5_000_000),
        "output from before the reset was delivered",
    )?;
    check(pts.len() == PATTERN.len(), "work after the reset was lost")
}

fn timestamps_round_trip<I: 'static, O: Timed + 'static>(rig: &Rig<I, O>) -> Check {
    let mut inst = open(rig)?;
    let mut events = Vec::new();
    feed(rig, inst.as_mut(), 7_000, &mut events)?;
    let id = inst.flush().map_err(|e| e.to_string())?;
    pump(
        inst.as_mut(),
        &mut events,
        |e| matches!(e, Event::Flushed(got) if *got == id),
    )?;
    let got = outputs(&events);
    let mut want = batch(7_000);
    if rig.outputs_sorted {
        want.sort();
        check(
            got == want,
            format!("presentation order broken: {got:?} wanted {want:?}"),
        )
    } else {
        check(
            got == want,
            format!("timestamps changed: {got:?} wanted {want:?}"),
        )
    }
}

fn instance_limit<I: 'static, O: Timed + 'static>(rig: &Rig<I, O>) -> Check {
    let Some(limit) = rig.max_instances else {
        return Ok(());
    };
    let mut held = Vec::new();
    for _ in 0..limit {
        held.push(open(rig)?);
    }
    match (rig.open)() {
        Err(e) if e.kind == ErrorKind::ResourceLimit => {}
        Err(e) => return Err(format!("wrong refusal over the limit: {e}")),
        Ok(_) => return Err("instance over the limit was opened".into()),
    }
    held.pop();
    let again = open(rig)?;
    drop(again);
    Ok(())
}

fn drop_releases_slot<I: 'static, O: Timed + 'static>(rig: &Rig<I, O>) -> Check {
    for _ in 0..(rig.max_instances.unwrap_or(1) + 3) {
        let inst = open(rig)?;
        drop(inst);
    }
    Ok(())
}

fn delta_first_is_refused<I: 'static, O: Timed + 'static>(rig: &Rig<I, O>) -> Check {
    let mut inst = open(rig)?;
    match inst.submit((rig.make)(0, false)) {
        Err(SubmitError::Failed(e, _)) if e.kind == ErrorKind::InvalidState => Ok(()),
        _ => Err("a delta chunk was accepted before a key chunk".into()),
    }
}

fn key_request<I: 'static, O: Timed + 'static>(
    rig: &Rig<I, O>,
    is_key: impl Fn(&O) -> bool,
) -> Check {
    let mut inst = open(rig)?;
    let mut events = Vec::new();
    for n in 0..6i64 {
        let key = n == 3;
        let mut input = (rig.make)(n * STEP_US, key);
        loop {
            match inst.submit(input) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => {
                    input = back;
                    if let Some(event) = inst.poll() {
                        events.push(event);
                    }
                }
                Err(SubmitError::Failed(e, _)) => return Err(format!("submit failed: {e}")),
            }
        }
    }
    let id = inst.flush().map_err(|e| e.to_string())?;
    pump(
        inst.as_mut(),
        &mut events,
        |e| matches!(e, Event::Flushed(got) if *got == id),
    )?;
    let mut keys = Vec::new();
    for event in &events {
        if let Event::Output(o) = event {
            keys.push((o.pts_us(), is_key(o)));
        }
    }
    check(keys.len() == 6, "encoder lost frames")?;
    check(keys[0].1, "the first output was not a key chunk")?;
    check(
        keys[3].1,
        "a requested key frame did not come out as a key chunk",
    )?;
    check(
        !keys[1].1 && !keys[2].1,
        "unrequested frames were key chunks",
    )
}

fn unsupported_is_refused(subject: &Subject) -> Check {
    let backend = (subject.factory)();
    let mut decoder = subject.video_decoder.clone();
    decoder.codec = subject.unsupported_codec.clone();
    match backend.open_video_decoder(decoder) {
        Err(e) if e.kind == ErrorKind::Unsupported => {}
        Err(e) => return Err(format!("decoder: wrong refusal {e}")),
        Ok(_) => return Err("decoder: unsupported codec opened".into()),
    }
    let mut encoder = subject.video_encoder.clone();
    encoder.codec = subject.unsupported_codec.clone();
    match backend.open_video_encoder(encoder) {
        Err(e) if e.kind == ErrorKind::Unsupported => Ok(()),
        Err(e) => Err(format!("encoder: wrong refusal {e}")),
        Ok(_) => Err("encoder: unsupported codec opened".into()),
    }
}

fn invalid_config_is_refused(subject: &Subject) -> Check {
    let backend = (subject.factory)();
    let mut decoder = subject.video_decoder.clone();
    decoder.width = 0;
    match backend.open_video_decoder(decoder) {
        Err(e) if e.kind == ErrorKind::InvalidConfig => Ok(()),
        Err(e) => Err(format!("wrong refusal {e}")),
        Ok(_) => Err("a zero width config opened".into()),
    }
}

fn digest_bytes(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf29ce484222325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
    })
}

fn rigs(subject: &Subject) -> (Rig<Chunk, VideoFrame>, Rig<VideoEncoderInput, Chunk>) {
    let caps = (subject.factory)().capabilities();
    let decoder_limit = caps.max_instances(
        crate::Media::Video,
        crate::Direction::Decode,
        &subject.video_decoder.codec,
    );
    let encoder_limit = caps.max_instances(
        crate::Media::Video,
        crate::Direction::Encode,
        &subject.video_encoder.codec,
    );
    let decoder_backend = (subject.factory)();
    let decoder_config = subject.video_decoder.clone();
    let (decoder_make, decoder_sorted): (Box<dyn Fn(i64, bool) -> Chunk>, bool) =
        match &subject.real {
            Some(real) => {
                let chunk = real.chunk.clone();
                (
                    Box::new(move |pts, key| {
                        let mut c = chunk(pts);
                        c.pts_us = pts;
                        c.key = key;
                        c
                    }),
                    real.decoder_outputs_sorted,
                )
            }
            None => (Box::new(|pts, key| Chunk::new(vec![0; 8], pts, key)), true),
        };
    let decoder = Rig {
        open: Box::new(move || decoder_backend.open_video_decoder(decoder_config.clone())),
        make: decoder_make,
        digest: Box::new(|c: &Chunk| digest_bytes(&c.data)),
        start_key: true,
        outputs_sorted: decoder_sorted,
        max_instances: decoder_limit,
    };
    let encoder_backend = (subject.factory)();
    let encoder_config = subject.video_encoder.clone();
    let encoder_make: Box<dyn Fn(i64, bool) -> VideoEncoderInput> = match &subject.real {
        Some(real) => {
            let frame = real.frame.clone();
            Box::new(move |pts, key| VideoEncoderInput {
                frame: frame(pts),
                key_frame: key,
            })
        }
        None => Box::new(|pts, key| VideoEncoderInput {
            frame: cpu_frame(pts),
            key_frame: key,
        }),
    };
    let encoder = Rig {
        open: Box::new(move || encoder_backend.open_video_encoder(encoder_config.clone())),
        make: encoder_make,
        digest: Box::new(|i: &VideoEncoderInput| match &i.frame.data {
            FrameData::Cpu { planes, .. } => {
                planes.iter().fold(0, |h, p| h ^ digest_bytes(&p.data))
            }
            FrameData::Native(n) => n.handle as u64,
        }),
        start_key: false,
        outputs_sorted: false,
        max_instances: encoder_limit,
    };
    (decoder, encoder)
}

pub fn run(subject: &Subject) -> Report {
    run_skipping(subject, &[])
}

pub fn run_skipping(subject: &Subject, skips: &[(&str, &str)]) -> Report {
    let (decoder, encoder) = rigs(subject);
    let mut report = Report::new(Vec::new());
    let mut exec = |name: &str, check: &dyn Fn() -> Check| match skips
        .iter()
        .find(|(skipped, _)| *skipped == name)
    {
        Some((_, reason)) => report.skipped.push((name.into(), (*reason).into())),
        None => report.results.push((name.into(), check())),
    };
    exec("unsupported_config_is_refused", &|| {
        unsupported_is_refused(subject)
    });
    exec("invalid_config_is_refused", &|| {
        invalid_config_is_refused(subject)
    });
    macro_rules! both {
        ($name:literal, $f:ident) => {
            exec(concat!("video_decoder_", $name), &|| $f(&decoder));
            exec(concat!("video_encoder_", $name), &|| $f(&encoder));
        };
    }
    both!("submit_after_close_fails", submit_after_close);
    both!("close_is_idempotent", close_idempotent);
    both!("poll_never_blocks", poll_never_blocks);
    both!("back_pressure_returns_input", back_pressure);
    both!("flush_barrier_ordering", flush_barrier_ordering);
    both!("reset_drops_pending_work", reset_drops_pending);
    both!("timestamps_survive_round_trip", timestamps_round_trip);
    both!("instance_limit_is_enforced", instance_limit);
    both!("drop_releases_instance_slot", drop_releases_slot);
    exec("video_decoder_delta_first_is_refused", &|| {
        delta_first_is_refused(&decoder)
    });
    exec("video_encoder_key_frame_request", &|| {
        key_request(&encoder, |c: &Chunk| c.key)
    });
    report
}
