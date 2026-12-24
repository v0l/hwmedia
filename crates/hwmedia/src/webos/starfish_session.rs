use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use crate::webos::pipeline::Pipeline;
use crate::webos::starfish::{self, FeedReply, LoadSetup, Stream, StreamAudio};
use crate::{Error, Result};

pub struct Session {
    pipeline: Box<dyn Pipeline>,
    setup: LoadSetup,
    hdr: Option<String>,
    loaded: bool,
    base_pts_us: Option<i64>,
    video_open: bool,
    audio_open: bool,
    paused: bool,
    early_audio: (u32, i64),
}

pub type SharedSession = Arc<Mutex<Session>>;

pub fn lock(session: &SharedSession) -> MutexGuard<'_, Session> {
    session.lock().unwrap_or_else(|e| e.into_inner())
}

impl Session {
    pub fn shared(
        pipeline: Box<dyn Pipeline>,
        setup: LoadSetup,
        hdr: Option<String>,
    ) -> SharedSession {
        Arc::new(Mutex::new(Session {
            pipeline,
            setup,
            hdr,
            loaded: false,
            base_pts_us: None,
            video_open: true,
            audio_open: false,
            paused: false,
            early_audio: (0, 0),
        }))
    }

    pub fn add_audio(&mut self, audio: StreamAudio) -> Result<()> {
        if self.audio_open {
            return Err(Error::invalid_state(
                "one presented audio decoder is already open on this pipeline",
            ));
        }
        if self.loaded {
            return Err(Error::invalid_state(
                "the Starfish media pipeline is already loaded without audio, open the audio decoder before the first video chunk",
            ));
        }
        audio.validate()?;
        self.setup.audio = Some(audio);
        self.audio_open = true;
        Ok(())
    }

    pub fn has_audio(&self) -> bool {
        self.setup.audio.is_some()
    }

    pub fn video_is_open(&self) -> bool {
        self.video_open
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    fn ensure_loaded(&mut self) -> Result<()> {
        if self.loaded {
            return Ok(());
        }
        let payload = starfish::load_payload(&self.setup)?;
        self.pipeline.load(&payload)?;
        if let Some(hdr) = &self.hdr {
            self.pipeline.set_hdr(hdr)?;
        }
        self.loaded = true;
        Ok(())
    }

    pub fn feed(&mut self, stream: Stream, data: &[u8], pts_us: i64) -> Result<FeedReply> {
        self.ensure_loaded()?;
        let base = *self.base_pts_us.get_or_insert(pts_us);
        if stream == Stream::Audio && pts_us < base {
            if self.early_audio.0 == 0 {
                log::info!(
                    "starfish: audio stamped {} ms before the first fed timestamp is left out, the pipeline has no time before its base",
                    (base - pts_us) / 1000
                );
            }
            self.early_audio.0 += 1;
            self.early_audio.1 = self.early_audio.1.max(base - pts_us);
            return Ok(FeedReply::Accepted);
        }
        self.pipeline
            .feed(data, starfish::pts_ns(pts_us, base), stream)
    }

    pub fn audio_before_base(&self) -> (u32, Duration) {
        (
            self.early_audio.0,
            Duration::from_micros(self.early_audio.1.max(0) as u64),
        )
    }

    pub fn base_pts_us(&self) -> Option<i64> {
        self.base_pts_us
    }

    pub fn play(&mut self) -> Result<()> {
        self.pipeline.play()
    }

    pub fn set_paused(&mut self, paused: bool) -> Result<()> {
        if !self.loaded || self.paused == paused {
            return Ok(());
        }
        self.paused = paused;
        if paused {
            self.pipeline.pause()
        } else {
            self.pipeline.resume()
        }
    }

    pub fn render_queue(&mut self) -> Option<u32> {
        self.pipeline.render_queue()
    }

    pub fn playtime_ns(&mut self) -> Option<i64> {
        self.pipeline.playtime_ns()
    }

    pub fn restart(&mut self) -> Result<()> {
        self.base_pts_us = None;
        self.early_audio = (0, 0);
        self.paused = false;
        if !self.loaded {
            return Ok(());
        }
        self.pipeline.flush()
    }

    pub fn close(&mut self, stream: Stream) {
        match stream {
            Stream::Video => self.video_open = false,
            Stream::Audio => self.audio_open = false,
        }
        if !self.video_open && !self.audio_open && self.loaded {
            self.pipeline.unload();
            self.loaded = false;
        }
    }
}

#[cfg(test)]
pub mod testing {
    use super::*;

    #[derive(Default)]
    pub struct Log {
        pub loads: Vec<String>,
        pub fed: Vec<(Stream, usize, u64)>,
        pub played: u32,
        pub flushed: u32,
        pub unloaded: u32,
        pub full: u32,
        pub hdr: Vec<String>,
        pub paused: u32,
        pub resumed: u32,
        pub playtime: Option<i64>,
        pub queue: Option<u32>,
    }

    pub struct Fake(pub Arc<Mutex<Log>>);

    impl Pipeline for Fake {
        fn load(&mut self, payload: &str) -> Result<()> {
            self.0.lock().unwrap().loads.push(payload.to_string());
            Ok(())
        }
        fn feed(&mut self, data: &[u8], pts_ns: u64, stream: Stream) -> Result<FeedReply> {
            let mut log = self.0.lock().unwrap();
            if log.full > 0 {
                log.full -= 1;
                return Ok(FeedReply::BufferFull);
            }
            log.fed.push((stream, data.len(), pts_ns));
            Ok(FeedReply::Accepted)
        }
        fn play(&mut self) -> Result<()> {
            self.0.lock().unwrap().played += 1;
            Ok(())
        }
        fn pause(&mut self) -> Result<()> {
            self.0.lock().unwrap().paused += 1;
            Ok(())
        }
        fn resume(&mut self) -> Result<()> {
            self.0.lock().unwrap().resumed += 1;
            Ok(())
        }
        fn flush(&mut self) -> Result<()> {
            self.0.lock().unwrap().flushed += 1;
            Ok(())
        }
        fn set_hdr(&mut self, payload: &str) -> Result<()> {
            self.0.lock().unwrap().hdr.push(payload.to_string());
            Ok(())
        }
        fn render_queue(&mut self) -> Option<u32> {
            self.0.lock().unwrap().queue
        }
        fn playtime_ns(&mut self) -> Option<i64> {
            self.0.lock().unwrap().playtime
        }
        fn unload(&mut self) {
            self.0.lock().unwrap().unloaded += 1;
        }
    }

    pub fn setup() -> LoadSetup {
        LoadSetup {
            app_id: "org.tvbench.app".into(),
            window: "_Window_Id_1".into(),
            codec: crate::Codec::Hevc,
            width: 1280,
            height: 720,
            audio: None,
            dolby_vision: None,
        }
    }

    pub fn session() -> (SharedSession, Arc<Mutex<Log>>) {
        let log = Arc::new(Mutex::new(Log::default()));
        (
            Session::shared(Box::new(Fake(log.clone())), setup(), None),
            log,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    const STEREO: StreamAudio = StreamAudio {
        format: starfish::AudioFormat::Pcm,
        sample_rate: 48_000,
        channels: 2,
        max_channels: None,
        object_audio: false,
    };

    #[test]
    fn the_pipeline_loads_at_the_first_feed_with_every_stream_opened_by_then() {
        let (session, log) = session();
        lock(&session).add_audio(STEREO).unwrap();
        assert!(log.lock().unwrap().loads.is_empty());
        lock(&session)
            .feed(Stream::Audio, &[0; 8], 5_000_000)
            .unwrap();
        lock(&session)
            .feed(Stream::Video, &[0; 8], 5_010_000)
            .unwrap();
        let log = log.lock().unwrap();
        assert_eq!(log.loads.len(), 1);
        assert!(log.loads[0].contains("\"audio\":\"PCM\""));
        assert!(log.loads[0].contains("\"audioSync\":true"));
    }

    #[test]
    fn audio_and_video_share_one_timestamp_base() {
        let (session, log) = session();
        lock(&session).add_audio(STEREO).unwrap();
        lock(&session)
            .feed(Stream::Audio, &[0; 8], 5_000_000)
            .unwrap();
        lock(&session)
            .feed(Stream::Video, &[0; 8], 5_040_000)
            .unwrap();
        lock(&session)
            .feed(Stream::Audio, &[0; 8], 5_021_333)
            .unwrap();
        assert_eq!(
            log.lock().unwrap().fed,
            vec![
                (Stream::Audio, 8, 0),
                (Stream::Video, 8, 40_000_000),
                (Stream::Audio, 8, 21_333_000),
            ]
        );
    }

    #[test]
    fn audio_stamped_before_the_base_is_not_fed_as_if_it_were_at_the_base() {
        let (session, log) = session();
        lock(&session).add_audio(STEREO).unwrap();
        lock(&session)
            .feed(Stream::Video, &[0; 8], 5_000_000)
            .unwrap();
        for early in [3_800_000, 4_400_000, 4_990_000] {
            let reply = lock(&session).feed(Stream::Audio, &[0; 8], early).unwrap();
            assert!(matches!(reply, FeedReply::Accepted));
        }
        lock(&session)
            .feed(Stream::Audio, &[0; 8], 5_010_000)
            .unwrap();
        assert_eq!(
            log.lock().unwrap().fed,
            vec![(Stream::Video, 8, 0), (Stream::Audio, 8, 10_000_000)],
            "audio from before the first picture would play late by its own length"
        );
        assert_eq!(
            lock(&session).audio_before_base(),
            (3, Duration::from_micros(1_200_000))
        );
    }

    #[test]
    fn audio_opened_after_the_video_only_load_is_refused_with_the_reason() {
        let (session, _log) = session();
        lock(&session).feed(Stream::Video, &[0; 8], 0).unwrap();
        let err = lock(&session).add_audio(STEREO).unwrap_err();
        assert!(
            err.to_string().contains("before the first video chunk"),
            "{err}"
        );
    }

    #[test]
    fn a_second_audio_decoder_is_refused() {
        let (session, _log) = session();
        lock(&session).add_audio(STEREO).unwrap();
        assert!(lock(&session).add_audio(STEREO).is_err());
    }

    #[test]
    fn the_pipeline_unloads_when_the_last_stream_closes() {
        let (session, log) = session();
        lock(&session).add_audio(STEREO).unwrap();
        lock(&session).feed(Stream::Video, &[0; 8], 0).unwrap();
        lock(&session).close(Stream::Video);
        assert_eq!(log.lock().unwrap().unloaded, 0);
        lock(&session).close(Stream::Audio);
        assert_eq!(log.lock().unwrap().unloaded, 1);
    }

    #[test]
    fn a_restart_flushes_and_takes_a_new_timestamp_base() {
        let (session, log) = session();
        lock(&session)
            .feed(Stream::Video, &[0; 8], 1_000_000)
            .unwrap();
        lock(&session).restart().unwrap();
        lock(&session)
            .feed(Stream::Video, &[0; 8], 9_000_000)
            .unwrap();
        let log = log.lock().unwrap();
        assert_eq!(log.flushed, 1);
        assert_eq!(log.fed.last(), Some(&(Stream::Video, 8, 0)));
    }

    #[test]
    fn pause_reaches_the_pipeline_once_and_only_after_the_load() {
        let (session, log) = session();
        lock(&session).set_paused(true).unwrap();
        assert_eq!(log.lock().unwrap().paused, 0);
        lock(&session).feed(Stream::Video, &[0; 8], 0).unwrap();
        lock(&session).set_paused(true).unwrap();
        lock(&session).set_paused(true).unwrap();
        lock(&session).set_paused(false).unwrap();
        let log = log.lock().unwrap();
        assert_eq!((log.paused, log.resumed), (1, 1));
    }
}
