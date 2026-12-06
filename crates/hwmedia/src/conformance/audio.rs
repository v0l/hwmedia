use std::sync::Arc;

use super::{
    back_pressure, check, close_idempotent, drop_releases_slot, flush_barrier_ordering,
    instance_limit, poll_never_blocks, pump, reset_drops_pending, submit_after_close,
    timestamps_round_trip, Check, Report, Rig, POLL_WAIT, PUMP_LIMIT,
};
use crate::{
    AudioData, AudioDecoderConfig, AudioEncoderConfig, Backend, Chunk, Codec, Direction,
    ErrorKind, Event, Instance, Media, SampleFormat, Samples, SubmitError, Timed,
};

pub struct AudioStreams {
    pub chunk: Arc<dyn Fn(i64) -> Chunk + Send + Sync>,
    pub block: Arc<dyn Fn(i64) -> AudioData + Send + Sync>,
}

pub struct AudioSubject {
    pub name: String,
    pub factory: Box<dyn Fn() -> Arc<dyn Backend>>,
    pub decoder: AudioDecoderConfig,
    pub encoder: AudioEncoderConfig,
    pub unsupported_codec: Codec,
    pub real: Option<AudioStreams>,
}

const BLOCK_FRAMES: usize = 1024;
const BLOCKS_PER_FEED: usize = 8;
const FAR_US: i64 = 10_000_000;
const HALF_FAR_US: i64 = 5_000_000;

fn zero_block(config: &AudioEncoderConfig, pts_us: i64) -> AudioData {
    AudioData {
        sample_rate: config.sample_rate,
        channels: config.channels,
        format: SampleFormat::F32Interleaved,
        pts_us,
        samples: Samples::F32(vec![0.0; BLOCK_FRAMES * usize::from(config.channels)]),
    }
}

fn block_us(data: &AudioData) -> i64 {
    data.frames() as i64 * 1_000_000 / i64::from(data.sample_rate.max(1))
}

fn audio_digest(data: &AudioData) -> u64 {
    match &data.samples {
        Samples::F32(v) => v.iter().fold(0u64, |h, s| h ^ u64::from(s.to_bits())),
        Samples::I16(v) => v.iter().fold(0u64, |h, s| h ^ (*s as u16 as u64)),
    }
}

fn chunk_digest(chunk: &Chunk) -> u64 {
    super::digest_bytes(&chunk.data)
}

fn rigs(subject: &AudioSubject) -> (Rig<Chunk, AudioData>, Rig<AudioData, Chunk>) {
    let caps = (subject.factory)().capabilities();
    let decoder_limit = caps.max_instances(
        Media::Audio,
        Direction::Decode,
        &subject.decoder.codec,
    );
    let encoder_limit = caps.max_instances(
        Media::Audio,
        Direction::Encode,
        &subject.encoder.codec,
    );
    let decoder_backend = (subject.factory)();
    let decoder_config = subject.decoder.clone();
    let make_chunk: Box<dyn Fn(i64, bool) -> Chunk> = match &subject.real {
        Some(real) => {
            let chunk = real.chunk.clone();
            Box::new(move |pts, key| {
                let mut c = chunk(pts);
                c.pts_us = pts;
                c.key = key;
                c
            })
        }
        None => Box::new(|pts, key| Chunk::new(vec![0; 8], pts, key)),
    };
    let decoder = Rig {
        open: Box::new(move || decoder_backend.open_audio_decoder(decoder_config.clone())),
        make: make_chunk,
        digest: Box::new(|c: &Chunk| chunk_digest(c)),
        start_key: true,
        outputs_sorted: false,
        max_instances: decoder_limit,
    };
    let encoder_backend = (subject.factory)();
    let encoder_config = subject.encoder.clone();
    let block_config = subject.encoder.clone();
    let make_block: Box<dyn Fn(i64, bool) -> AudioData> = match &subject.real {
        Some(real) => {
            let block = real.block.clone();
            Box::new(move |pts, _| {
                let mut b = block(pts);
                b.pts_us = pts;
                b
            })
        }
        None => Box::new(move |pts, _| zero_block(&block_config, pts)),
    };
    let encoder = Rig {
        open: Box::new(move || encoder_backend.open_audio_encoder(encoder_config.clone())),
        make: make_block,
        digest: Box::new(|d: &AudioData| audio_digest(d)),
        start_key: false,
        outputs_sorted: false,
        max_instances: encoder_limit,
    };
    (decoder, encoder)
}

fn unsupported_is_refused(subject: &AudioSubject) -> Check {
    let backend = (subject.factory)();
    let mut decoder = subject.decoder.clone();
    decoder.codec = subject.unsupported_codec.clone();
    match backend.open_audio_decoder(decoder) {
        Err(e) if e.kind == ErrorKind::Unsupported => {}
        Err(e) => return Err(format!("decoder: wrong refusal {e}")),
        Ok(_) => return Err("decoder: unsupported codec opened".into()),
    }
    let mut encoder = subject.encoder.clone();
    encoder.codec = subject.unsupported_codec.clone();
    match backend.open_audio_encoder(encoder) {
        Err(e) if e.kind == ErrorKind::Unsupported => Ok(()),
        Err(e) => Err(format!("encoder: wrong refusal {e}")),
        Ok(_) => Err("encoder: unsupported codec opened".into()),
    }
}

fn invalid_config_is_refused(subject: &AudioSubject) -> Check {
    let backend = (subject.factory)();
    let mut decoder = subject.decoder.clone();
    decoder.sample_rate = 0;
    match backend.open_audio_decoder(decoder) {
        Err(e) if e.kind == ErrorKind::InvalidConfig => {}
        Err(e) => return Err(format!("decoder: wrong refusal {e}")),
        Ok(_) => return Err("decoder: a zero sample rate config opened".into()),
    }
    let mut encoder = subject.encoder.clone();
    encoder.channels = 0;
    match backend.open_audio_encoder(encoder) {
        Err(e) if e.kind == ErrorKind::InvalidConfig => Ok(()),
        Err(e) => Err(format!("encoder: wrong refusal {e}")),
        Ok(_) => Err("encoder: a zero channel config opened".into()),
    }
}

fn feed_blocks(
    rig: &Rig<AudioData, Chunk>,
    inst: &mut dyn Instance<Input = AudioData, Output = Chunk>,
    base: i64,
    count: usize,
    sink: &mut Vec<Event<Chunk>>,
) -> Check {
    let step = block_us(&(rig.make)(0, false));
    for n in 0..count as i64 {
        let mut input = (rig.make)(base + n * step, false);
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

fn open_instance<I, O>(rig: &Rig<I, O>) -> Result<Box<dyn Instance<Input = I, Output = O>>, String> {
    (rig.open)().map_err(|e| format!("open failed: {e}"))
}

fn first_pts(events: &[Event<Chunk>]) -> Vec<i64> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Output(c) => Some(c.pts_us),
            _ => None,
        })
        .collect()
}

fn encoder_flush_barrier(rig: &Rig<AudioData, Chunk>) -> Check {
    let mut inst = open_instance(rig)?;
    let mut events = Vec::new();
    feed_blocks(rig, inst.as_mut(), 0, BLOCKS_PER_FEED, &mut events)?;
    let first = inst.flush().map_err(|e| e.to_string())?;
    feed_blocks(rig, inst.as_mut(), FAR_US, BLOCKS_PER_FEED, &mut events)?;
    let second = inst.flush().map_err(|e| e.to_string())?;
    check(second > first, "flush ids did not grow")?;
    pump(
        inst.as_mut(),
        &mut events,
        |e| matches!(e, Event::Flushed(id) if *id == second),
    )?;
    let at_first = super::flushed_at(&events, first).ok_or("first flush id never arrived")?;
    let at_second = super::flushed_at(&events, second).ok_or("second flush id never arrived")?;
    check(at_first < at_second, "flushed ids arrived out of order")?;
    let mut early = 0;
    let mut late = 0;
    for (i, event) in events.iter().enumerate() {
        if let Event::Output(c) = event {
            let is_early = c.pts_us < HALF_FAR_US;
            check(
                is_early == (i < at_first),
                format!("chunk with pts {} crossed the flush barrier", c.pts_us),
            )?;
            if is_early {
                early += 1;
            } else {
                late += 1;
            }
        }
    }
    check(early > 0 && late > 0, "a feed produced no chunks")
}

fn encoder_reset_drops_pending(rig: &Rig<AudioData, Chunk>) -> Check {
    let mut inst = open_instance(rig)?;
    let step = {
        let probe = (rig.make)(0, false);
        block_us(&probe)
    };
    for n in 0..BLOCKS_PER_FEED as i64 {
        if inst.submit((rig.make)(n * step, false)).is_err() {
            break;
        }
    }
    inst.reset().map_err(|e| e.to_string())?;
    let mut events = Vec::new();
    feed_blocks(rig, inst.as_mut(), FAR_US, BLOCKS_PER_FEED, &mut events)?;
    let id = inst.flush().map_err(|e| e.to_string())?;
    pump(
        inst.as_mut(),
        &mut events,
        |e| matches!(e, Event::Flushed(got) if *got == id),
    )?;
    let pts = first_pts(&events);
    check(!pts.is_empty(), "work after the reset was lost")?;
    check(
        pts.iter().all(|p| *p >= HALF_FAR_US),
        "output from before the reset was delivered",
    )
}

fn encoder_timestamps(rig: &Rig<AudioData, Chunk>) -> Check {
    let mut inst = open_instance(rig)?;
    let base = 7_000;
    let mut events = Vec::new();
    feed_blocks(rig, inst.as_mut(), base, BLOCKS_PER_FEED, &mut events)?;
    let id = inst.flush().map_err(|e| e.to_string())?;
    pump(
        inst.as_mut(),
        &mut events,
        |e| matches!(e, Event::Flushed(got) if *got == id),
    )?;
    let chunks: Vec<&Chunk> = events
        .iter()
        .filter_map(|e| match e {
            Event::Output(c) => Some(c),
            _ => None,
        })
        .collect();
    check(!chunks.is_empty(), "no chunks came out")?;
    for pair in chunks.windows(2) {
        check(
            pair[1].pts_us >= pair[0].pts_us,
            "chunk timestamps went backwards",
        )?;
    }
    check(
        chunks[0].pts_us <= base,
        format!("first chunk starts at {} after the input at {base}", chunks[0].pts_us),
    )?;
    if chunks.iter().all(|c| c.duration_us.is_some()) {
        let last = chunks[chunks.len() - 1];
        let end = last.pts_us + last.duration_us.unwrap_or(0);
        let wanted = base + BLOCKS_PER_FEED as i64 * block_us(&(rig.make)(0, false));
        check(
            end + 1 >= wanted,
            format!("chunks end at {end}, input ends at {wanted}"),
        )?;
    }
    Ok(())
}

fn decoder_output_matches_input_count<O: Timed + 'static>(
    rig: &Rig<Chunk, O>,
) -> Check {
    let mut inst = open_instance(rig)?;
    let mut events: Vec<Event<O>> = Vec::new();
    for n in 0..4i64 {
        let mut input = (rig.make)(n * 20_000, rig.start_key && n == 0);
        loop {
            match inst.submit(input) {
                Ok(()) => break,
                Err(crate::SubmitError::Full(back)) => {
                    input = back;
                    if let Some(event) = inst.poll() {
                        events.push(event);
                    }
                }
                Err(crate::SubmitError::Failed(e, _)) => return Err(format!("submit failed: {e}")),
            }
        }
    }
    let id = inst.flush().map_err(|e| e.to_string())?;
    pump(
        inst.as_mut(),
        &mut events,
        |e| matches!(e, Event::Flushed(got) if *got == id),
    )?;
    let got = events
        .iter()
        .filter(|e| matches!(e, Event::Output(_)))
        .count();
    check(got == 4, format!("4 chunks gave {got} outputs"))
}

pub fn run_audio(subject: &AudioSubject) -> Report {
    let (decoder, encoder) = rigs(subject);
    let mut results: Vec<(String, Check)> = Vec::new();
    results.push((
        "audio_unsupported_config_is_refused".into(),
        unsupported_is_refused(subject),
    ));
    results.push((
        "audio_invalid_config_is_refused".into(),
        invalid_config_is_refused(subject),
    ));
    macro_rules! both {
        ($name:literal, $f:ident) => {
            results.push((concat!("audio_decoder_", $name).into(), $f(&decoder)));
            results.push((concat!("audio_encoder_", $name).into(), $f(&encoder)));
        };
    }
    both!("submit_after_close_fails", submit_after_close);
    both!("close_is_idempotent", close_idempotent);
    both!("poll_never_blocks", poll_never_blocks);
    both!("back_pressure_returns_input", back_pressure);
    both!("instance_limit_is_enforced", instance_limit);
    both!("drop_releases_instance_slot", drop_releases_slot);
    results.push((
        "audio_decoder_flush_barrier_ordering".into(),
        flush_barrier_ordering(&decoder),
    ));
    results.push((
        "audio_decoder_reset_drops_pending_work".into(),
        reset_drops_pending(&decoder),
    ));
    results.push((
        "audio_decoder_timestamps_survive_round_trip".into(),
        timestamps_round_trip(&decoder),
    ));
    results.push((
        "audio_decoder_one_output_per_chunk".into(),
        decoder_output_matches_input_count(&decoder),
    ));
    results.push((
        "audio_encoder_flush_barrier_ordering".into(),
        encoder_flush_barrier(&encoder),
    ));
    results.push((
        "audio_encoder_reset_drops_pending_work".into(),
        encoder_reset_drops_pending(&encoder),
    ));
    results.push((
        "audio_encoder_timestamps_cover_the_input".into(),
        encoder_timestamps(&encoder),
    ));
    Report { results }
}
