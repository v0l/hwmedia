use std::collections::VecDeque;

use crate::webos::starfish::{self, FeedReply, Stream};
use crate::webos::starfish_session::{lock, SharedSession};
use crate::{
    Chunk, Error, Event, FlushId, Instance, PresentEvent, PresentTarget, PresentedInstance, Result,
    SubmitError,
};

pub const QUEUE_CAPACITY: usize = 16;
const FEEDS_PER_POLL: usize = 64;
const RENDER_QUEUE_LIMIT: u32 = 6;

enum Item {
    Chunk { data: Vec<u8>, pts_us: i64 },
    Flush(FlushId),
}

pub trait Placement: Send {
    fn place(&mut self, target: &PresentTarget) -> Result<()>;
    fn close(&mut self);
}

pub struct StarfishPresented {
    session: SharedSession,
    stream: Stream,
    placement: Option<Box<dyn Placement>>,
    target: PresentTarget,
    closed: bool,
    failed: Option<Error>,
    need_key: bool,
    started: bool,
    last_sent_pts: Option<i64>,
    backwards: u64,
    queue: VecDeque<Item>,
    out: VecDeque<Event<PresentEvent>>,
    next_flush: u64,
}

impl StarfishPresented {
    pub fn video(
        session: SharedSession,
        placement: Box<dyn Placement>,
        target: PresentTarget,
    ) -> Self {
        Self::new(session, Stream::Video, Some(placement), target)
    }

    pub fn audio(session: SharedSession, target: PresentTarget) -> Self {
        Self::new(session, Stream::Audio, None, target)
    }

    fn new(
        session: SharedSession,
        stream: Stream,
        placement: Option<Box<dyn Placement>>,
        target: PresentTarget,
    ) -> Self {
        Self {
            session,
            stream,
            placement,
            target,
            closed: false,
            failed: None,
            need_key: stream == Stream::Video,
            started: false,
            last_sent_pts: None,
            backwards: 0,
            queue: VecDeque::new(),
            out: VecDeque::new(),
            next_flush: 1,
        }
    }

    pub fn backwards_timestamps(&self) -> u64 {
        self.backwards
    }

    fn can_feed(&self) -> bool {
        let mut session = lock(&self.session);
        if self.stream == Stream::Audio || session.has_audio() {
            return true;
        }
        match session.render_queue() {
            Some(pending) => pending < RENDER_QUEUE_LIMIT,
            None => true,
        }
    }

    fn drained(&self) -> bool {
        self.stream == Stream::Audio || lock(&self.session).render_queue().is_none_or(|n| n == 0)
    }

    fn fail(&mut self, error: Error) {
        self.failed = Some(error.clone());
        self.queue.clear();
        self.out.push_back(Event::Error(error));
    }

    fn note_order(&mut self, pts_us: i64) {
        if let Some(last) = self.last_sent_pts {
            if pts_us < last {
                self.backwards += 1;
            }
        }
        self.last_sent_pts = Some(pts_us);
    }

    fn pump(&mut self) {
        for _ in 0..FEEDS_PER_POLL {
            let is_chunk = match self.queue.front() {
                Some(Item::Chunk { .. }) => true,
                Some(Item::Flush(_)) => false,
                None => return,
            };
            let go_on = if is_chunk {
                self.pump_chunk()
            } else {
                self.pump_flush()
            };
            if !go_on {
                return;
            }
        }
    }

    fn pump_flush(&mut self) -> bool {
        if !self.drained() {
            return false;
        }
        let Some(Item::Flush(id)) = self.queue.pop_front() else {
            return false;
        };
        self.out.push_back(Event::Output(PresentEvent::Ended));
        self.out.push_back(Event::Flushed(id));
        true
    }

    fn pump_chunk(&mut self) -> bool {
        if !self.can_feed() {
            return false;
        }
        let Some(Item::Chunk { data, pts_us }) = self.queue.pop_front() else {
            return false;
        };
        let reply = lock(&self.session).feed(self.stream, &data, pts_us);
        match reply {
            Ok(FeedReply::Accepted) => {}
            Ok(FeedReply::BufferFull) => {
                self.queue.push_front(Item::Chunk { data, pts_us });
                return false;
            }
            Ok(FeedReply::Refused(reply)) => {
                self.fail(Error::invalid_state(format!(
                    "the Starfish media pipeline refused a chunk: {reply:?}"
                )));
                return false;
            }
            Err(e) => {
                self.fail(e);
                return false;
            }
        }
        self.note_order(pts_us);
        if !self.started {
            self.started = true;
            let played = lock(&self.session).play();
            if let Err(e) = played {
                self.fail(e);
                return false;
            }
            self.out.push_back(Event::Output(PresentEvent::Started));
            self.out
                .push_back(Event::Output(PresentEvent::FirstFramePresented { pts_us }));
        }
        if self.queue.is_empty() {
            self.out.push_back(Event::NeedMoreInput);
        }
        true
    }

    fn release(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        lock(&self.session).close(self.stream);
        if let Some(placement) = self.placement.as_mut() {
            placement.close();
        }
    }

    fn state_error(&self) -> Option<Error> {
        if self.closed {
            return Some(Error::invalid_state("the instance is closed"));
        }
        self.failed.clone()
    }
}

impl Instance for StarfishPresented {
    type Input = Chunk;
    type Output = PresentEvent;

    fn submit(&mut self, input: Chunk) -> std::result::Result<(), SubmitError<Chunk>> {
        if let Some(e) = self.state_error() {
            return Err(SubmitError::Failed(e, input));
        }
        if self.need_key && !input.key {
            return Err(SubmitError::Failed(
                Error::invalid_state("the first input after open or reset must be a key chunk"),
                input,
            ));
        }
        if self.queue.len() >= QUEUE_CAPACITY {
            return Err(SubmitError::Full(input));
        }
        self.need_key = false;
        self.queue.push_back(Item::Chunk {
            data: input.data.clone(),
            pts_us: input.pts_us,
        });
        Ok(())
    }

    fn poll(&mut self) -> Option<Event<PresentEvent>> {
        if self.closed {
            return None;
        }
        if self.out.is_empty() && self.failed.is_none() {
            self.pump();
        }
        self.out.pop_front()
    }

    fn flush(&mut self) -> Result<FlushId> {
        if let Some(e) = self.state_error() {
            return Err(e);
        }
        let id = FlushId(self.next_flush);
        self.next_flush += 1;
        self.queue.push_back(Item::Flush(id));
        Ok(id)
    }

    fn reset(&mut self) -> Result<()> {
        if self.closed {
            return Err(Error::invalid_state("the instance is closed"));
        }
        self.queue.clear();
        self.out.clear();
        self.failed = None;
        self.started = false;
        self.last_sent_pts = None;
        self.need_key = self.stream == Stream::Video;
        if self.stream == Stream::Audio && lock(&self.session).video_is_open() {
            return Ok(());
        }
        let result = lock(&self.session).restart();
        if let Err(e) = &result {
            self.failed = Some(e.clone());
        }
        result
    }

    fn close(&mut self) {
        self.release();
        self.queue.clear();
        self.out.clear();
    }
}

impl PresentedInstance for StarfishPresented {
    fn set_paused(&mut self, paused: bool) -> Result<()> {
        lock(&self.session).set_paused(paused)
    }

    fn displayed_pts_us(&self) -> Option<i64> {
        let mut session = lock(&self.session);
        let base = session.base_pts_us()?;
        let playtime = session.playtime_ns()?;
        Some(base + playtime / starfish::NS_PER_US)
    }

    fn target(&self) -> &PresentTarget {
        &self.target
    }

    fn set_target(&mut self, target: PresentTarget) -> Result<()> {
        if self.closed {
            return Err(Error::invalid_state("the instance is closed"));
        }
        target.validate()?;
        if let Some(placement) = self.placement.as_mut() {
            placement.place(&target)?;
        }
        self.target = target;
        Ok(())
    }
}

impl Drop for StarfishPresented {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::webos::starfish::{AudioFormat, StreamAudio};
    use crate::webos::starfish_session::testing::{session, Log};
    use std::sync::{Arc, Mutex};

    struct Window;

    impl Placement for Window {
        fn place(&mut self, _target: &PresentTarget) -> Result<()> {
            Ok(())
        }
        fn close(&mut self) {}
    }

    fn layer() -> PresentTarget {
        PresentTarget::Layer {
            window: Some("w".into()),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        }
    }

    fn open() -> (StarfishPresented, Arc<Mutex<Log>>) {
        let (session, log) = session();
        (
            StarfishPresented::video(session, Box::new(Window), layer()),
            log,
        )
    }

    fn open_both() -> (StarfishPresented, StarfishPresented, Arc<Mutex<Log>>) {
        let (session, log) = session();
        lock(&session)
            .add_audio(StreamAudio {
                format: AudioFormat::Pcm,
                sample_rate: 48_000,
                channels: 2,
            })
            .unwrap();
        (
            StarfishPresented::video(session.clone(), Box::new(Window), layer()),
            StarfishPresented::audio(session, PresentTarget::Default),
            log,
        )
    }

    fn drain(decoder: &mut StarfishPresented) -> Vec<Event<PresentEvent>> {
        let mut events = Vec::new();
        for _ in 0..8 {
            while let Some(e) = decoder.poll() {
                events.push(e);
            }
        }
        events
    }

    const DISPLAY_PTS_US: [i64; 7] = [
        1_000_000, 1_005_005, 1_003_003, 1_001_001, 1_002_002, 1_004_004, 1_010_010,
    ];

    #[test]
    fn b_frames_in_decode_order_go_out_in_decode_order_with_their_display_timestamps() {
        let (mut decoder, log) = open();
        for (n, pts) in DISPLAY_PTS_US.iter().enumerate() {
            decoder
                .submit(Chunk::new(vec![n as u8; 4 + n], *pts, n == 0))
                .unwrap();
        }
        drain(&mut decoder);
        let fed = log.lock().unwrap().fed.clone();
        let sizes: Vec<usize> = fed.iter().map(|f| f.1).collect();
        assert_eq!(
            sizes,
            vec![4, 5, 6, 7, 8, 9, 10],
            "chunks stay in decode order"
        );
        let stamps: Vec<u64> = fed.iter().map(|f| f.2).collect();
        assert_eq!(
            stamps,
            vec![0, 5_005_000, 3_003_000, 1_001_000, 2_002_000, 4_004_000, 10_010_000],
            "each chunk keeps its own display timestamp"
        );
    }

    #[test]
    fn a_stream_that_reorders_is_counted_so_a_backwards_timestamp_is_never_silent() {
        let (mut decoder, _log) = open();
        for (n, pts) in DISPLAY_PTS_US.iter().enumerate() {
            decoder
                .submit(Chunk::new(vec![0; 4], *pts, n == 0))
                .unwrap();
        }
        drain(&mut decoder);
        assert_eq!(decoder.backwards_timestamps(), 2);
    }

    #[test]
    fn an_ordered_stream_counts_no_backwards_timestamp() {
        let (mut decoder, _log) = open();
        for n in 0..5i64 {
            decoder
                .submit(Chunk::new(vec![0; 4], n * 41_708, n == 0))
                .unwrap();
        }
        drain(&mut decoder);
        assert_eq!(decoder.backwards_timestamps(), 0);
    }

    #[test]
    fn audio_and_video_chunks_reach_one_pipeline_on_one_timestamp_base() {
        let (mut video, mut audio, log) = open_both();
        audio
            .submit(Chunk::new(vec![0; 16], 7_000_000, true))
            .unwrap();
        video
            .submit(Chunk::new(vec![0; 4], 7_041_708, true))
            .unwrap();
        drain(&mut audio);
        drain(&mut video);
        let log = log.lock().unwrap();
        assert_eq!(log.loads.len(), 1, "one load for both streams");
        assert_eq!(
            log.fed,
            vec![(Stream::Audio, 16, 0), (Stream::Video, 4, 41_708_000)]
        );
    }

    #[test]
    fn video_waits_for_the_render_queue_only_while_the_app_paces_it() {
        let (mut alone, log) = open();
        log.lock().unwrap().queue = Some(RENDER_QUEUE_LIMIT);
        alone.submit(Chunk::new(vec![0; 4], 0, true)).unwrap();
        drain(&mut alone);
        assert!(log.lock().unwrap().fed.is_empty(), "video only: held back");

        let (mut video, _audio, log) = open_both();
        log.lock().unwrap().queue = Some(RENDER_QUEUE_LIMIT);
        video.submit(Chunk::new(vec![0; 4], 0, true)).unwrap();
        drain(&mut video);
        assert_eq!(
            log.lock().unwrap().fed.len(),
            1,
            "with audio the platform syncs and its full buffer is the only brake"
        );
    }

    #[test]
    fn an_audio_chunk_needs_no_key_flag_and_waits_for_no_render_queue() {
        let (_video, mut audio, log) = open_both();
        log.lock().unwrap().queue = Some(RENDER_QUEUE_LIMIT);
        audio.submit(Chunk::new(vec![0; 16], 0, false)).unwrap();
        drain(&mut audio);
        assert_eq!(log.lock().unwrap().fed.len(), 1);
    }

    #[test]
    fn a_seek_flushes_the_shared_pipeline_once_for_both_decoders() {
        let (mut video, mut audio, log) = open_both();
        audio
            .submit(Chunk::new(vec![0; 16], 1_000_000, true))
            .unwrap();
        video
            .submit(Chunk::new(vec![0; 4], 1_000_000, true))
            .unwrap();
        drain(&mut audio);
        drain(&mut video);
        video.reset().unwrap();
        audio.reset().unwrap();
        assert_eq!(log.lock().unwrap().flushed, 1);
        audio
            .submit(Chunk::new(vec![0; 16], 9_000_000, true))
            .unwrap();
        drain(&mut audio);
        assert_eq!(
            log.lock().unwrap().fed.last(),
            Some(&(Stream::Audio, 16, 0))
        );
    }

    #[test]
    fn pausing_and_resuming_reach_the_platform_pipeline_once_playing() {
        let (mut decoder, log) = open();
        decoder.set_paused(true).unwrap();
        assert_eq!(log.lock().unwrap().paused, 0);
        decoder.submit(Chunk::new(vec![0; 4], 0, true)).unwrap();
        drain(&mut decoder);
        decoder.set_paused(true).unwrap();
        decoder.set_paused(false).unwrap();
        let log = log.lock().unwrap();
        assert_eq!((log.paused, log.resumed), (1, 1));
    }

    #[test]
    fn the_displayed_position_is_the_platform_playtime_on_the_chunk_clock() {
        let (mut decoder, log) = open();
        assert_eq!(decoder.displayed_pts_us(), None);
        for n in 0..3i64 {
            decoder
                .submit(Chunk::new(vec![0; 4], 1_000_000 + n * 41_708, n == 0))
                .unwrap();
        }
        drain(&mut decoder);
        log.lock().unwrap().playtime = None;
        assert_eq!(decoder.displayed_pts_us(), None);
        log.lock().unwrap().playtime = Some(2_500_000_000);
        assert_eq!(decoder.displayed_pts_us(), Some(3_500_000));
    }

    #[test]
    fn playback_starts_once_after_the_first_accepted_chunk() {
        let (mut decoder, log) = open();
        for n in 0..3i64 {
            decoder
                .submit(Chunk::new(vec![0; 4], n * 41_708, n == 0))
                .unwrap();
        }
        let events = drain(&mut decoder);
        assert_eq!(log.lock().unwrap().played, 1);
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::Output(PresentEvent::Started))));
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::Output(PresentEvent::FirstFramePresented { .. }))));
    }

    #[test]
    fn a_delta_chunk_first_is_refused() {
        let (mut decoder, _log) = open();
        assert!(matches!(
            decoder.submit(Chunk::new(vec![0; 4], 0, false)),
            Err(SubmitError::Failed(..))
        ));
    }

    #[test]
    fn flush_waits_for_the_render_queue_to_drain() {
        let (mut decoder, log) = open();
        decoder.submit(Chunk::new(vec![0; 4], 0, true)).unwrap();
        let id = decoder.flush().unwrap();
        log.lock().unwrap().queue = Some(3);
        let held = drain(&mut decoder);
        assert!(!held.iter().any(|e| matches!(e, Event::Flushed(_))));
        log.lock().unwrap().queue = Some(0);
        let done = drain(&mut decoder);
        assert!(done
            .iter()
            .any(|e| matches!(e, Event::Flushed(got) if *got == id)));
    }

    #[test]
    fn reset_flushes_the_pipeline_and_wants_a_key_chunk_again() {
        let (mut decoder, log) = open();
        decoder
            .submit(Chunk::new(vec![0; 4], 5_000_000, true))
            .unwrap();
        drain(&mut decoder);
        decoder.reset().unwrap();
        assert_eq!(log.lock().unwrap().flushed, 1);
        assert!(matches!(
            decoder.submit(Chunk::new(vec![0; 4], 0, false)),
            Err(SubmitError::Failed(..))
        ));
        decoder
            .submit(Chunk::new(vec![0; 4], 9_000_000, true))
            .unwrap();
        drain(&mut decoder);
        assert_eq!(
            log.lock().unwrap().fed.last().unwrap().2,
            0,
            "the new base is the first chunk after the reset"
        );
    }

    #[test]
    fn close_unloads_the_pipeline_once() {
        let (mut decoder, log) = open();
        decoder.submit(Chunk::new(vec![0; 4], 0, true)).unwrap();
        drain(&mut decoder);
        decoder.close();
        drop(decoder);
        assert_eq!(log.lock().unwrap().unloaded, 1);
    }
}
