use std::collections::VecDeque;
use std::sync::Arc;

use crate::{
    Chunk, Error, Event, FlushId, Instance, PresentEvent, PresentTarget, PresentedInstance, Result,
    SideData, SubmitError,
};

use crate::webos::adts;
use crate::webos::ffi::Abi;
use crate::webos::session::Shared;

pub const QUEUE_CAPACITY: usize = 16;
const FEEDS_PER_POLL: usize = 64;
const RENDER_QUEUE_LIMIT: u32 = 6;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Video,
    Audio,
}

enum Item {
    Chunk { data: Vec<u8>, pts_us: i64 },
    Flush(FlushId),
}

pub struct WebosPresented {
    shared: Arc<Shared>,
    kind: Kind,
    target: PresentTarget,
    audio_config: Option<Vec<u8>>,
    closed: bool,
    failed: Option<Error>,
    need_key: bool,
    started: bool,
    base_pts: Option<i64>,
    queue: VecDeque<Item>,
    out: VecDeque<Event<PresentEvent>>,
    next_flush: u64,
}

impl WebosPresented {
    pub fn new(
        shared: Arc<Shared>,
        kind: Kind,
        target: PresentTarget,
        audio_config: Option<Vec<u8>>,
    ) -> Self {
        Self {
            shared,
            kind,
            target,
            audio_config,
            closed: false,
            failed: None,
            need_key: kind == Kind::Video,
            started: false,
            base_pts: None,
            queue: VecDeque::new(),
            out: VecDeque::new(),
            next_flush: 1,
        }
    }

    fn payload(&self, chunk: &Chunk) -> Result<Vec<u8>> {
        if self.kind == Kind::Video || self.shared.api.abi() != Abi::V1 {
            return Ok(chunk.data.clone());
        }
        if adts::is_adts(&chunk.data) {
            return Ok(chunk.data.clone());
        }
        let config = self.audio_config.as_deref().ok_or_else(|| {
            Error::invalid_config(
                "AAC chunks must be ADTS framed or the config must carry an AudioSpecificConfig",
            )
        })?;
        adts::wrap(config, &chunk.data)
    }

    fn can_feed(&self, size: usize) -> bool {
        match self.kind {
            Kind::Video => match self.shared.api.video_pending() {
                Some(pending) => pending < RENDER_QUEUE_LIMIT,
                None => true,
            },
            Kind::Audio => match self.shared.api.audio_free() {
                Some(free) => free as usize >= size,
                None => true,
            },
        }
    }

    fn drained(&self) -> bool {
        match self.kind {
            Kind::Video => self.shared.api.video_pending().is_none_or(|n| n == 0),
            Kind::Audio => match (self.shared.api.audio_free(), self.shared.api.audio_total()) {
                (Some(free), Some(total)) => free >= total,
                _ => true,
            },
        }
    }

    fn fail(&mut self, error: Error) {
        self.failed = Some(error.clone());
        self.queue.clear();
        self.out.push_back(Event::Error(error));
    }

    fn pump(&mut self) {
        for _ in 0..FEEDS_PER_POLL {
            let Some(front) = self.queue.front() else {
                return;
            };
            match front {
                Item::Chunk { data, .. } => {
                    if !self.can_feed(data.len()) {
                        return;
                    }
                    let Some(Item::Chunk { data, pts_us }) = self.queue.pop_front() else {
                        return;
                    };
                    let base = *self.base_pts.get_or_insert(pts_us);
                    let platform_pts = pts_us - base;
                    let result = match self.kind {
                        Kind::Video => self.shared.api.play_video(&data, platform_pts),
                        Kind::Audio => self.shared.api.play_audio(&data, platform_pts),
                    };
                    if let Err(e) = result {
                        self.fail(e);
                        return;
                    }
                    if !self.started {
                        self.started = true;
                        self.out.push_back(Event::Output(PresentEvent::Started));
                        self.out
                            .push_back(Event::Output(PresentEvent::FirstFramePresented { pts_us }));
                    }
                    if self.queue.is_empty() {
                        self.out.push_back(Event::NeedMoreInput);
                    }
                }
                Item::Flush(_) => {
                    if !self.drained() {
                        return;
                    }
                    let Some(Item::Flush(id)) = self.queue.pop_front() else {
                        return;
                    };
                    self.out.push_back(Event::Output(PresentEvent::Ended));
                    self.out.push_back(Event::Flushed(id));
                }
            }
        }
    }

    fn release(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        match self.kind {
            Kind::Video => self.shared.close_video(),
            Kind::Audio => self.shared.close_audio(),
        }
    }

    fn state_error(&self) -> Option<Error> {
        if self.closed {
            return Some(Error::invalid_state("the instance is closed"));
        }
        self.failed.clone()
    }
}

impl Instance for WebosPresented {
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
        let data = match self.payload(&input) {
            Ok(d) => d,
            Err(e) => return Err(SubmitError::Failed(e, input)),
        };
        self.need_key = false;
        self.queue.push_back(Item::Chunk {
            data,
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
        self.base_pts = None;
        self.need_key = self.kind == Kind::Video;
        let result = match self.kind {
            Kind::Video => self.shared.reset_video(),
            Kind::Audio => self.shared.reset_audio(),
        };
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

impl PresentedInstance for WebosPresented {
    fn target(&self) -> &PresentTarget {
        &self.target
    }

    fn set_target(&mut self, target: PresentTarget) -> Result<()> {
        if self.closed {
            return Err(Error::invalid_state("the instance is closed"));
        }
        target.validate()?;
        match (&target, self.kind) {
            (PresentTarget::Default, Kind::Audio) => {}
            (PresentTarget::Layer { .. }, Kind::Video) => self.shared.place(&target)?,
            _ => {
                return Err(Error::unsupported(
                    crate::Layer::Backend,
                    format!("present target {:?} is not offered", target.kind()),
                ))
            }
        }
        self.target = target;
        Ok(())
    }
}

impl Drop for WebosPresented {
    fn drop(&mut self) {
        self.release();
    }
}

pub fn audio_config_of(side_data: &[SideData]) -> Option<Vec<u8>> {
    side_data.iter().find_map(|s| match s {
        SideData::AudioSpecificConfig(bytes) => Some(bytes.clone()),
        _ => None,
    })
}
