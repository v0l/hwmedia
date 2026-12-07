use std::sync::Arc;

use super::{check, Check, Report, POLL_WAIT, PUMP_LIMIT};
use crate::{
    AudioDecoderConfig, Backend, Chunk, ClockOwner, Codec, Direction, ErrorKind, Event, FlushId,
    Layer, Media, PresentEvent, PresentTarget, PresentedAudioDecoderConfig, PresentedInstance,
    PresentedVideoDecoderConfig, SubmitError, VideoDecoderConfig,
};

pub struct PresentedSubject {
    pub name: String,
    pub factory: Box<dyn Fn() -> Arc<dyn Backend>>,
    pub video: PresentedVideoDecoderConfig,
    pub audio: Option<PresentedAudioDecoderConfig>,
    pub frames_offered: bool,
    pub unsupported_target: PresentTarget,
    pub unsupported_clock: Option<ClockOwner>,
    pub chunk: Arc<dyn Fn(i64, bool) -> Chunk + Send + Sync>,
}

type Opened = Box<dyn PresentedInstance>;

fn open_video(subject: &PresentedSubject) -> Result<Opened, String> {
    (subject.factory)()
        .open_presented_video_decoder(subject.video.clone())
        .map_err(|e| format!("open failed: {e}"))
}

fn pump_until(
    inst: &mut dyn PresentedInstance,
    sink: &mut Vec<Event<PresentEvent>>,
    mut until: impl FnMut(&Event<PresentEvent>) -> bool,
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

fn submit_all(
    subject: &PresentedSubject,
    inst: &mut dyn PresentedInstance,
    base: i64,
    count: i64,
    sink: &mut Vec<Event<PresentEvent>>,
) -> Check {
    for n in 0..count {
        let mut input = (subject.chunk)(base + n * 1000, n == 0);
        loop {
            match inst.submit(input) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => {
                    input = back;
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

fn count(events: &[Event<PresentEvent>], wanted: PresentEvent) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, Event::Output(got) if *got == wanted))
        .count()
}

fn flush_and_wait(
    inst: &mut dyn PresentedInstance,
    sink: &mut Vec<Event<PresentEvent>>,
) -> Result<FlushId, String> {
    let id = inst.flush().map_err(|e| e.to_string())?;
    pump_until(
        inst,
        sink,
        |e| matches!(e, Event::Flushed(got) if *got == id),
    )?;
    Ok(id)
}

fn frames_request_is_unsupported(subject: &PresentedSubject) -> Check {
    let backend = (subject.factory)();
    let config = VideoDecoderConfig {
        allow_not_hardware: subject.video.decoder.allow_not_hardware,
        ..subject.video.decoder.clone()
    };
    let caps = backend.capabilities();
    let offered = caps.can_deliver_frames(Media::Video, &config.codec);
    check(
        offered == subject.frames_offered,
        format!(
            "can_deliver_frames said {offered}, the subject expects {}",
            subject.frames_offered
        ),
    )?;
    check(
        caps.can_present(Media::Video, &config.codec),
        "can_present said false for a codec the subject presents",
    )?;
    match backend.open_video_decoder(config) {
        Err(e) if !subject.frames_offered => check(
            e.kind == ErrorKind::Unsupported && e.layer == Layer::Capability,
            format!("a frame request on a present only codec gave {e}"),
        ),
        Err(e) => Err(format!(
            "frame request refused on a codec that offers frames: {e}"
        )),
        Ok(_) if !subject.frames_offered => {
            Err("a present only codec opened a frame decoder".into())
        }
        Ok(_) => Ok(()),
    }
}

fn audio_frames_request_is_unsupported(subject: &PresentedSubject) -> Check {
    let Some(audio) = &subject.audio else {
        return Ok(());
    };
    let backend = (subject.factory)();
    let config = AudioDecoderConfig {
        sample_format: None,
        ..audio.decoder.clone()
    };
    let offered = backend
        .capabilities()
        .can_deliver_frames(Media::Audio, &config.codec);
    if offered {
        return Ok(());
    }
    match backend.open_audio_decoder(config) {
        Err(e) if e.kind == ErrorKind::Unsupported => Ok(()),
        Err(e) => Err(format!("wrong refusal {e}")),
        Ok(_) => Err("a present only audio codec opened a PCM decoder".into()),
    }
}

fn events_after_first_chunk(subject: &PresentedSubject) -> Check {
    let mut inst = open_video(subject)?;
    let mut events = Vec::new();
    submit_all(subject, inst.as_mut(), 4000, 5, &mut events)?;
    flush_and_wait(inst.as_mut(), &mut events)?;
    check(
        count(&events, PresentEvent::Started) == 1,
        "Started did not arrive exactly once",
    )?;
    check(
        count(&events, PresentEvent::FirstFramePresented { pts_us: 4000 }) == 1,
        "FirstFramePresented did not arrive once with the first pts",
    )?;
    check(
        count(&events, PresentEvent::Ended) == 1,
        "Ended did not arrive once after the flush",
    )?;
    let started = events
        .iter()
        .position(|e| matches!(e, Event::Output(PresentEvent::Started)));
    let first = events
        .iter()
        .position(|e| matches!(e, Event::Output(PresentEvent::FirstFramePresented { .. })));
    let ended = events
        .iter()
        .position(|e| matches!(e, Event::Output(PresentEvent::Ended)));
    check(
        started < first && first < ended,
        "events arrived out of order",
    )
}

fn reset_restarts_presentation(subject: &PresentedSubject) -> Check {
    let mut inst = open_video(subject)?;
    let mut events = Vec::new();
    submit_all(subject, inst.as_mut(), 0, 3, &mut events)?;
    flush_and_wait(inst.as_mut(), &mut events)?;
    inst.reset().map_err(|e| e.to_string())?;
    let mut after = Vec::new();
    submit_all(subject, inst.as_mut(), 9000, 3, &mut after)?;
    flush_and_wait(inst.as_mut(), &mut after)?;
    check(
        count(&after, PresentEvent::Started) == 1
            && count(&after, PresentEvent::FirstFramePresented { pts_us: 9000 }) == 1,
        "a presentation after reset did not start again from the new pts",
    )
}

fn submit_after_close_fails(subject: &PresentedSubject) -> Check {
    let mut inst = open_video(subject)?;
    inst.close();
    inst.close();
    match inst.submit((subject.chunk)(0, true)) {
        Err(SubmitError::Failed(e, _)) if e.kind == ErrorKind::InvalidState => {}
        _ => return Err("submit after close was not refused as InvalidState".into()),
    }
    check(inst.flush().is_err(), "flush after close was accepted")?;
    check(inst.reset().is_err(), "reset after close was accepted")?;
    check(inst.poll().is_none(), "poll after close returned an event")?;
    check(
        inst.set_target(subject.video.target.clone()).is_err(),
        "set_target after close was accepted",
    )
}

fn delta_first_is_refused(subject: &PresentedSubject) -> Check {
    let mut inst = open_video(subject)?;
    match inst.submit((subject.chunk)(0, false)) {
        Err(SubmitError::Failed(e, _)) if e.kind == ErrorKind::InvalidState => Ok(()),
        _ => Err("a delta chunk was accepted before a key chunk".into()),
    }
}

fn back_pressure_returns_input(subject: &PresentedSubject) -> Check {
    let mut inst = open_video(subject)?;
    for n in 0..10_000i64 {
        match inst.submit((subject.chunk)(n * 1000, n == 0)) {
            Ok(()) => {}
            Err(SubmitError::Full(back)) => {
                check(back.pts_us == n * 1000, "Full returned a different chunk")?;
                return Ok(());
            }
            Err(SubmitError::Failed(e, _)) => return Err(format!("submit failed: {e}")),
        }
    }
    Err("queue never reported Full in 10000 submits".into())
}

fn target_validation(subject: &PresentedSubject) -> Check {
    let backend = (subject.factory)();
    let mut bad = subject.video.clone();
    bad.target = match &subject.video.target {
        PresentTarget::Layer { x, y, .. } => PresentTarget::Layer {
            window: None,
            x: *x,
            y: *y,
            width: 0,
            height: 0,
        },
        PresentTarget::HtmlElement(_) => PresentTarget::HtmlElement(String::new()),
        PresentTarget::GlTexture(_) => PresentTarget::GlTexture(0),
        PresentTarget::Tunnel { window, .. } => PresentTarget::Tunnel {
            audio_session_id: 0,
            window: *window,
        },
        PresentTarget::Default => PresentTarget::GlTexture(0),
    };
    match backend.open_presented_video_decoder(bad) {
        Err(e) if e.kind == ErrorKind::InvalidConfig => {}
        Err(e) => return Err(format!("an invalid target gave {e}")),
        Ok(_) => return Err("an invalid target opened".into()),
    }
    let mut unsupported = subject.video.clone();
    unsupported.target = subject.unsupported_target.clone();
    match backend.open_presented_video_decoder(unsupported) {
        Err(e) if e.kind == ErrorKind::Unsupported => {}
        Err(e) => return Err(format!("a target the backend lacks gave {e}")),
        Ok(_) => return Err("a target the backend lacks opened".into()),
    }
    if let Some(clock) = subject.unsupported_clock {
        let mut config = subject.video.clone();
        config.clock = clock;
        match backend.open_presented_video_decoder(config) {
            Err(e) if e.kind == ErrorKind::Unsupported => {}
            Err(e) => return Err(format!("a clock the backend lacks gave {e}")),
            Ok(_) => return Err("a clock the backend lacks opened".into()),
        }
    }
    Ok(())
}

fn set_target_moves_the_picture(subject: &PresentedSubject) -> Check {
    let mut inst = open_video(subject)?;
    check(
        inst.target() == &subject.video.target,
        "the target was not the one opened with",
    )?;
    let mut moved = subject.video.target.clone();
    if let PresentTarget::Layer { x, .. } = &mut moved {
        *x += 10;
    }
    inst.set_target(moved.clone()).map_err(|e| e.to_string())?;
    check(inst.target() == &moved, "set_target did not take effect")?;
    check(
        inst.set_target(subject.unsupported_target.clone()).is_err()
            || subject.unsupported_target.kind() == moved.kind(),
        "set_target accepted a target kind the backend lacks",
    )
}

fn instance_slot_is_released(subject: &PresentedSubject) -> Check {
    let caps = (subject.factory)().capabilities();
    let rounds = caps
        .max_instances(
            Media::Video,
            Direction::Decode,
            &subject.video.decoder.codec,
        )
        .unwrap_or(1)
        + 3;
    let backend = (subject.factory)();
    for _ in 0..rounds {
        let inst = backend
            .open_presented_video_decoder(subject.video.clone())
            .map_err(|e| format!("open failed: {e}"))?;
        drop(inst);
    }
    Ok(())
}

fn audio_presents(subject: &PresentedSubject) -> Check {
    let Some(audio) = &subject.audio else {
        return Ok(());
    };
    let mut inst = (subject.factory)()
        .open_presented_audio_decoder(audio.clone())
        .map_err(|e| format!("open failed: {e}"))?;
    let mut events = Vec::new();
    submit_all(subject, inst.as_mut(), 0, 3, &mut events)?;
    flush_and_wait(inst.as_mut(), &mut events)?;
    check(
        count(&events, PresentEvent::Started) == 1 && count(&events, PresentEvent::Ended) == 1,
        "audio presentation events were wrong",
    )
}

fn unsupported_codec_is_refused(subject: &PresentedSubject) -> Check {
    let mut config = subject.video.clone();
    config.decoder.codec = Codec::Other("nothing".into());
    match (subject.factory)().open_presented_video_decoder(config) {
        Err(e) if e.kind == ErrorKind::Unsupported => Ok(()),
        Err(e) => Err(format!("wrong refusal {e}")),
        Ok(_) => Err("an unknown codec opened".into()),
    }
}

pub fn run_presented(subject: &PresentedSubject) -> Report {
    let cases: Vec<(&str, Check)> = vec![
        (
            "presented_frames_request_is_unsupported",
            frames_request_is_unsupported(subject),
        ),
        (
            "presented_audio_pcm_request_is_unsupported",
            audio_frames_request_is_unsupported(subject),
        ),
        (
            "presented_unsupported_codec_is_refused",
            unsupported_codec_is_refused(subject),
        ),
        (
            "presented_target_and_clock_are_validated",
            target_validation(subject),
        ),
        (
            "presented_events_follow_the_chunks",
            events_after_first_chunk(subject),
        ),
        (
            "presented_reset_restarts_presentation",
            reset_restarts_presentation(subject),
        ),
        (
            "presented_submit_after_close_fails",
            submit_after_close_fails(subject),
        ),
        (
            "presented_delta_first_is_refused",
            delta_first_is_refused(subject),
        ),
        (
            "presented_back_pressure_returns_input",
            back_pressure_returns_input(subject),
        ),
        (
            "presented_set_target_moves_the_picture",
            set_target_moves_the_picture(subject),
        ),
        (
            "presented_drop_releases_instance_slot",
            instance_slot_is_released(subject),
        ),
        ("presented_audio_presents", audio_presents(subject)),
    ];
    Report {
        results: cases
            .into_iter()
            .map(|(name, result)| (name.to_string(), result))
            .collect(),
    }
}
