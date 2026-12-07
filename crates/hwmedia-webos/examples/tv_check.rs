#[cfg(target_os = "linux")]
mod run {
    use std::fs::{File, OpenOptions};
    use std::io::Write;
    use std::time::{Duration, Instant};

    use hwmedia_core::{
        AudioDecoderConfig, Backend, Chunk, ClockOwner, Codec, Event, PresentEvent, PresentTarget,
        PresentedAudioDecoderConfig, PresentedInstance, PresentedVideoDecoderConfig, SubmitError,
        VideoDecoderConfig,
    };
    use hwmedia_webos::stream::{split_h264, split_ogg_opus};
    use hwmedia_webos::{WebosBackend, LIBRARY_ENV};

    struct Log {
        file: File,
        start: Instant,
    }

    impl Log {
        fn line(&mut self, text: &str) {
            let line = format!("{:>8} ms  {text}\n", self.start.elapsed().as_millis());
            print!("{line}");
            let _ = self.file.write_all(line.as_bytes());
            let _ = self.file.flush();
        }
    }

    fn feed(
        log: &mut Log,
        what: &str,
        inst: &mut dyn PresentedInstance,
        chunks: Vec<Chunk>,
        seen: &mut Vec<PresentEvent>,
    ) -> bool {
        let total = chunks.len();
        let mut ok = true;
        for (n, chunk) in chunks.into_iter().enumerate() {
            let mut input = chunk;
            loop {
                match inst.submit(input) {
                    Ok(()) => break,
                    Err(SubmitError::Full(back)) => {
                        input = back;
                        drain(log, what, inst, seen, &mut ok);
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(SubmitError::Failed(e, _)) => {
                        log.line(&format!("{what} submit {n} failed: {e}"));
                        return false;
                    }
                }
            }
            drain(log, what, inst, seen, &mut ok);
            if !ok {
                return false;
            }
        }
        log.line(&format!("{what} submitted {total} chunks"));
        ok
    }

    fn drain(
        log: &mut Log,
        what: &str,
        inst: &mut dyn PresentedInstance,
        seen: &mut Vec<PresentEvent>,
        ok: &mut bool,
    ) {
        while let Some(event) = inst.poll() {
            match event {
                Event::Output(e) => {
                    log.line(&format!("{what} event {e:?}"));
                    seen.push(e);
                }
                Event::Error(e) => {
                    log.line(&format!("{what} error event: {e}"));
                    *ok = false;
                }
                Event::Flushed(id) => log.line(&format!("{what} flushed {id:?}")),
                _ => {}
            }
        }
    }

    fn finish(log: &mut Log, what: &str, inst: &mut dyn PresentedInstance) -> bool {
        let id = match inst.flush() {
            Ok(id) => id,
            Err(e) => {
                log.line(&format!("{what} flush failed: {e}"));
                return false;
            }
        };
        let deadline = Instant::now() + Duration::from_secs(60);
        while Instant::now() < deadline {
            match inst.poll() {
                Some(Event::Flushed(got)) if got == id => {
                    log.line(&format!("{what} flush completed"));
                    return true;
                }
                Some(Event::Output(e)) => log.line(&format!("{what} event {e:?}")),
                Some(Event::Error(e)) => {
                    log.line(&format!("{what} error event: {e}"));
                    return false;
                }
                _ => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        log.line(&format!("{what} flush timed out after 60 s"));
        false
    }

    pub fn main() -> i32 {
        let args: Vec<String> = std::env::args().collect();
        let dir = args.get(1).cloned().unwrap_or_else(|| ".".into());
        let log_path = args
            .get(2)
            .cloned()
            .unwrap_or_else(|| format!("{dir}/tv_check.log"));
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&log_path);
        let Ok(file) = file else {
            eprintln!("cannot open the log file {log_path}");
            return 2;
        };
        let mut log = Log {
            file,
            start: Instant::now(),
        };
        log.line(&format!("tv_check start, sample dir {dir}"));
        if let Ok(path) = std::env::var(LIBRARY_ENV) {
            log.line(&format!("library override {path}"));
        }
        let backend = match WebosBackend::probe() {
            Ok(b) => b,
            Err(e) => {
                log.line(&format!("probe failed: {e}"));
                return 1;
            }
        };
        log.line(&format!(
            "probe ok: library {} abi {:?} release {:?} multichannel callback {}",
            backend.library(),
            backend.abi(),
            backend.release(),
            backend.multichannel_pcm_callback_present()
        ));
        for line in backend.capabilities().table().lines() {
            log.line(line);
        }
        let step = std::env::var("HWMEDIA_TV_STEP").unwrap_or_else(|_| "both".into());
        let seconds: usize = std::env::var("HWMEDIA_TV_SECONDS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(10);
        let want_video = matches!(step.as_str(), "window" | "video" | "both");
        let want_audio = matches!(step.as_str(), "audio" | "both");
        log.line(&format!("step {step}, {seconds} s of samples"));
        let h264 = std::fs::read(format!("{dir}/sample.h264"));
        let opus = std::fs::read(format!("{dir}/sample.opus"));
        let (Ok(h264), Ok(opus)) = (h264, opus) else {
            log.line("sample.h264 or sample.opus is missing in the sample dir");
            return 1;
        };
        let mut units = split_h264(&h264);
        let mut frames = split_ogg_opus(&opus);
        units.truncate(seconds * 30);
        frames.truncate(seconds * 50);
        log.line(&format!(
            "sample: {} video units, {} opus packets",
            units.len(),
            frames.len()
        ));
        if units.is_empty() || frames.is_empty() {
            log.line("the samples hold no units");
            return 1;
        }
        let window = std::env::var("HWMEDIA_WEBOS_WINDOW").ok();
        log.line(&format!("exported window id {window:?}"));
        let width = std::env::var("HWMEDIA_WEBOS_WIDTH")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1280);
        let height = std::env::var("HWMEDIA_WEBOS_HEIGHT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(720);
        let mut video = None;
        if want_video {
            let video_config = PresentedVideoDecoderConfig {
                decoder: VideoDecoderConfig {
                    codec: Codec::H264,
                    width,
                    height,
                    ..Default::default()
                },
                target: PresentTarget::Layer {
                    window,
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1080,
                },
                clock: ClockOwner::Platform,
            };
            match backend.open_presented_video_decoder(video_config) {
                Ok(v) => {
                    log.line("video open ok");
                    video = Some(v);
                }
                Err(e) => {
                    log.line(&format!("video open failed: {e}"));
                    return 1;
                }
            }
        }
        if step == "window" {
            log.line("window step: holding the window for 3 s");
            std::thread::sleep(Duration::from_secs(3));
            drop(video);
            log.line("window step: closed");
            return 0;
        }
        let mut audio = None;
        if want_audio {
            let audio_config = PresentedAudioDecoderConfig {
                decoder: AudioDecoderConfig {
                    codec: Codec::Opus,
                    sample_rate: 48_000,
                    channels: 2,
                    ..Default::default()
                },
                target: PresentTarget::Default,
                clock: ClockOwner::Platform,
            };
            match backend.open_presented_audio_decoder(audio_config) {
                Ok(a) => {
                    log.line("audio open ok");
                    audio = Some(a);
                }
                Err(e) => {
                    log.line(&format!("audio open failed: {e}"));
                    return 1;
                }
            }
        }
        let video_chunks: Vec<Chunk> = units
            .iter()
            .enumerate()
            .map(|(n, (data, key))| Chunk::new(data.clone(), n as i64 * 33_333, *key))
            .collect();
        let audio_chunks: Vec<Chunk> = frames
            .iter()
            .enumerate()
            .map(|(n, data)| Chunk::new(data.clone(), n as i64 * 20_000, true))
            .collect();
        let mut video_events = Vec::new();
        let mut audio_events = Vec::new();
        let mut ok = true;
        if let Some(a) = audio.as_mut() {
            ok &= feed(
                &mut log,
                "audio",
                a.as_mut(),
                audio_chunks,
                &mut audio_events,
            );
        }
        if let Some(v) = video.as_mut() {
            ok &= feed(
                &mut log,
                "video",
                v.as_mut(),
                video_chunks,
                &mut video_events,
            );
            ok &= finish(&mut log, "video", v.as_mut());
        }
        if let Some(a) = audio.as_mut() {
            ok &= finish(&mut log, "audio", a.as_mut());
        }
        let started = if want_video {
            video_events.contains(&PresentEvent::Started)
        } else {
            audio_events.contains(&PresentEvent::Started)
        };
        let first = if want_video {
            video_events
                .iter()
                .any(|e| matches!(e, PresentEvent::FirstFramePresented { .. }))
        } else {
            audio_events
                .iter()
                .any(|e| matches!(e, PresentEvent::FirstFramePresented { .. }))
        };
        drop(video);
        drop(audio);
        log.line(&format!(
            "summary: started {started}, first output {first}, clean {ok}"
        ));
        log.line("confirm by eye that the picture is on screen and the sound plays");
        if ok && started && first {
            0
        } else {
            1
        }
    }
}

#[cfg(target_os = "linux")]
fn main() {
    std::process::exit(run::main());
}

#[cfg(not(target_os = "linux"))]
fn main() {}
