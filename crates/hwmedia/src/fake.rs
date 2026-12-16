use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use crate::{
    AudioData, AudioDecoder, AudioDecoderConfig, AudioEncoder, AudioEncoderConfig, Backend,
    Capabilities, Chunk, Codec, ConfigInfo, Direction, Error, Event, FlushId, FrameData, ImageData,
    ImageDecoder, ImageDecoderConfig, ImageEncoder, ImageEncoderConfig, Instance, Media,
    PixelFormat, Plane, PresentEvent, PresentTarget, PresentedAudioDecoder,
    PresentedAudioDecoderConfig, PresentedInstance, PresentedVideoDecoder,
    PresentedVideoDecoderConfig, Result, SampleFormat, Samples, SubmitError, Timed, VideoDecoder,
    VideoDecoderConfig, VideoEncoder, VideoEncoderConfig, VideoEncoderInput, VideoFrame,
};

#[derive(Clone)]
pub struct Script {
    pub capabilities: Capabilities,
    pub latency_polls: u32,
    pub input_capacity: usize,
    pub output_capacity: usize,
    pub reorder_depth: usize,
    pub fail_at_submit: Option<u64>,
    pub failure: Error,
}

impl Script {
    pub fn new(capabilities: Capabilities) -> Self {
        Self {
            capabilities,
            latency_polls: 0,
            input_capacity: 4,
            output_capacity: 4,
            reorder_depth: 3,
            fail_at_submit: None,
            failure: Error::platform(-1, "scripted failure"),
        }
    }
}

type Slots = Arc<AtomicU32>;

pub struct FakeBackend {
    script: Script,
    slots: [Slots; 8],
}

impl FakeBackend {
    pub fn new(script: Script) -> Self {
        Self {
            script,
            slots: Default::default(),
        }
    }

    pub fn shared(script: Script) -> Arc<dyn Backend> {
        Arc::new(Self::new(script))
    }

    fn open<I, O>(
        &self,
        slot: usize,
        media: Media,
        direction: Direction,
        config: &impl ConfigInfo,
        shape: Shape<I, O>,
    ) -> Result<Box<dyn Instance<Input = I, Output = O>>>
    where
        I: Send + 'static,
        O: Timed + Send + 'static,
    {
        let counter = self.acquire(slot, media, direction, config)?;
        Ok(Box::new(FakeInstance::new(
            self.script.clone(),
            counter,
            shape,
        )))
    }

    fn acquire(
        &self,
        slot: usize,
        media: Media,
        direction: Direction,
        config: &impl ConfigInfo,
    ) -> Result<Slots> {
        self.script.capabilities.check(media, direction, config)?;
        let limit = self
            .script
            .capabilities
            .max_instances(media, direction, config.codec());
        let counter = self.slots[slot].clone();
        let before = counter.fetch_add(1, Ordering::SeqCst);
        if limit.is_some_and(|limit| before >= limit) {
            counter.fetch_sub(1, Ordering::SeqCst);
            return Err(Error::resource_limit(format!(
                "{} {:?} {:?} instances are at the limit",
                config.codec(),
                media,
                direction
            )));
        }
        Ok(counter)
    }
}

impl Backend for FakeBackend {
    fn name(&self) -> &str {
        "fake"
    }

    fn capabilities(&self) -> Capabilities {
        self.script.capabilities.clone()
    }

    fn open_video_decoder(&self, config: VideoDecoderConfig) -> Result<Box<VideoDecoder>> {
        self.open(
            0,
            Media::Video,
            Direction::Decode,
            &config,
            Shape {
                convert: |chunk: Chunk| {
                    let mut frame = blank_frame(chunk.pts_us);
                    frame.duration_us = chunk.duration_us;
                    frame
                },
                is_key: |chunk| chunk.key,
                force_key: |_| {},
                needs_key_first: true,
                sorts: true,
            },
        )
    }

    fn open_video_encoder(&self, config: VideoEncoderConfig) -> Result<Box<VideoEncoder>> {
        self.open(
            1,
            Media::Video,
            Direction::Encode,
            &config,
            Shape {
                convert: |input: VideoEncoderInput| {
                    let mut chunk = Chunk::new(vec![0; 4], input.frame.pts_us, input.key_frame);
                    chunk.duration_us = input.frame.duration_us;
                    chunk
                },
                is_key: |input| input.key_frame,
                force_key: |input| input.key_frame = true,
                needs_key_first: false,
                sorts: false,
            },
        )
    }

    fn open_audio_decoder(&self, config: AudioDecoderConfig) -> Result<Box<AudioDecoder>> {
        self.open(
            2,
            Media::Audio,
            Direction::Decode,
            &config,
            Shape {
                convert: |chunk: Chunk| AudioData {
                    sample_rate: 48_000,
                    channels: 2,
                    format: SampleFormat::F32Interleaved,
                    pts_us: chunk.pts_us,
                    samples: Samples::F32(vec![0.0; 8]),
                },
                is_key: |chunk| chunk.key,
                force_key: |_| {},
                needs_key_first: false,
                sorts: false,
            },
        )
    }

    fn open_audio_encoder(&self, config: AudioEncoderConfig) -> Result<Box<AudioEncoder>> {
        self.open(
            3,
            Media::Audio,
            Direction::Encode,
            &config,
            Shape {
                convert: |data: AudioData| Chunk::new(vec![0; 4], data.pts_us, true),
                is_key: |_| true,
                force_key: |_| {},
                needs_key_first: false,
                sorts: false,
            },
        )
    }

    fn open_image_decoder(&self, config: ImageDecoderConfig) -> Result<Box<ImageDecoder>> {
        self.open(
            4,
            Media::Image,
            Direction::Decode,
            &config,
            Shape {
                convert: |_chunk: Chunk| ImageData {
                    width: 16,
                    height: 16,
                    color: Default::default(),
                    data: blank_frame(0).data,
                },
                is_key: |chunk| chunk.key,
                force_key: |_| {},
                needs_key_first: false,
                sorts: false,
            },
        )
    }

    fn open_image_encoder(&self, config: ImageEncoderConfig) -> Result<Box<ImageEncoder>> {
        self.open(
            5,
            Media::Image,
            Direction::Encode,
            &config,
            Shape {
                convert: |_image: ImageData| Chunk::new(vec![0; 4], 0, true),
                is_key: |_| true,
                force_key: |_| {},
                needs_key_first: false,
                sorts: false,
            },
        )
    }

    fn open_presented_video_decoder(
        &self,
        config: PresentedVideoDecoderConfig,
    ) -> Result<Box<PresentedVideoDecoder>> {
        let counter = self.acquire(6, Media::Video, Direction::Decode, &config)?;
        Ok(Box::new(FakePresented::new(
            self.script.clone(),
            counter,
            config.target,
            Media::Video,
            config.decoder.codec,
        )))
    }

    fn open_presented_audio_decoder(
        &self,
        config: PresentedAudioDecoderConfig,
    ) -> Result<Box<PresentedAudioDecoder>> {
        let counter = self.acquire(7, Media::Audio, Direction::Decode, &config)?;
        Ok(Box::new(FakePresented::new(
            self.script.clone(),
            counter,
            config.target,
            Media::Audio,
            config.decoder.codec,
        )))
    }
}

fn blank_frame(pts_us: i64) -> VideoFrame {
    VideoFrame {
        width: 16,
        height: 16,
        pts_us,
        duration_us: None,
        color: Default::default(),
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

struct Shape<I, O> {
    convert: fn(I) -> O,
    is_key: fn(&I) -> bool,
    force_key: fn(&mut I),
    needs_key_first: bool,
    sorts: bool,
}

enum Item<I> {
    Data(I),
    Flush(FlushId),
}

struct FakeInstance<I, O> {
    script: Script,
    shape: Shape<I, O>,
    slot: Slots,
    closed: bool,
    failed: Option<Error>,
    need_key: bool,
    fresh: bool,
    inputs: VecDeque<Item<I>>,
    held: Vec<O>,
    out: VecDeque<Event<O>>,
    wait: u32,
    next_flush: u64,
    submits: u64,
}

impl<I, O: Timed> FakeInstance<I, O> {
    fn new(script: Script, slot: Slots, shape: Shape<I, O>) -> Self {
        Self {
            need_key: shape.needs_key_first,
            fresh: true,
            script,
            shape,
            slot,
            closed: false,
            failed: None,
            inputs: VecDeque::new(),
            held: Vec::new(),
            out: VecDeque::new(),
            wait: 0,
            next_flush: 1,
            submits: 0,
        }
    }

    fn release_held(&mut self) {
        self.held.sort_by_key(|o| o.pts_us());
        for o in self.held.drain(..) {
            self.out.push_back(Event::Output(o));
        }
    }

    fn step(&mut self) {
        let Some(item) = self.inputs.pop_front() else {
            return;
        };
        self.wait = self.script.latency_polls;
        match item {
            Item::Data(input) => {
                let output = (self.shape.convert)(input);
                if self.shape.sorts {
                    self.held.push(output);
                    if self.held.len() > self.script.reorder_depth {
                        self.held.sort_by_key(|o| o.pts_us());
                        let first = self.held.remove(0);
                        self.out.push_back(Event::Output(first));
                    }
                } else {
                    self.out.push_back(Event::Output(output));
                }
                if self.inputs.is_empty() && self.held.is_empty() {
                    self.out.push_back(Event::NeedMoreInput);
                }
            }
            Item::Flush(id) => {
                self.release_held();
                self.out.push_back(Event::Flushed(id));
            }
        }
    }

    fn release_slot(&mut self) {
        if !self.closed {
            self.closed = true;
            self.slot.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

impl<I: Send, O: Timed + Send> Instance for FakeInstance<I, O> {
    type Input = I;
    type Output = O;

    fn submit(&mut self, input: I) -> std::result::Result<(), SubmitError<I>> {
        if self.closed {
            return Err(SubmitError::Failed(
                Error::invalid_state("the instance is closed"),
                input,
            ));
        }
        if let Some(error) = &self.failed {
            return Err(SubmitError::Failed(error.clone(), input));
        }
        let key = (self.shape.is_key)(&input);
        if self.need_key && !key {
            return Err(SubmitError::Failed(
                Error::invalid_state("the first input after open or reset must be a key chunk"),
                input,
            ));
        }
        if self.inputs.len() >= self.script.input_capacity {
            return Err(SubmitError::Full(input));
        }
        self.need_key = false;
        let mut input = input;
        if self.fresh {
            (self.shape.force_key)(&mut input);
            self.fresh = false;
        }
        self.inputs.push_back(Item::Data(input));
        if self.script.fail_at_submit == Some(self.submits) {
            let error = self.script.failure.clone();
            self.failed = Some(error.clone());
            self.out.push_back(Event::Error(error));
        }
        self.submits += 1;
        Ok(())
    }

    fn poll(&mut self) -> Option<Event<O>> {
        if self.closed {
            return None;
        }
        loop {
            if let Some(event) = self.out.pop_front() {
                return Some(event);
            }
            if self.failed.is_some() {
                return None;
            }
            if self.wait > 0 {
                self.wait -= 1;
                return None;
            }
            if self.inputs.is_empty() || self.out.len() >= self.script.output_capacity {
                return None;
            }
            self.step();
        }
    }

    fn flush(&mut self) -> Result<FlushId> {
        if self.closed {
            return Err(Error::invalid_state("the instance is closed"));
        }
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        let id = FlushId(self.next_flush);
        self.next_flush += 1;
        self.inputs.push_back(Item::Flush(id));
        Ok(id)
    }

    fn reset(&mut self) -> Result<()> {
        if self.closed {
            return Err(Error::invalid_state("the instance is closed"));
        }
        self.inputs.clear();
        self.held.clear();
        self.out.clear();
        self.failed = None;
        self.wait = 0;
        self.need_key = self.shape.needs_key_first;
        self.fresh = true;
        Ok(())
    }

    fn close(&mut self) {
        self.release_slot();
        self.inputs.clear();
        self.held.clear();
        self.out.clear();
    }
}

enum PresentItem {
    Chunk(i64),
    Flush(FlushId),
}

struct FakePresented {
    media: Media,
    codec: Codec,
    script: Script,
    slot: Slots,
    target: PresentTarget,
    needs_key_first: bool,
    closed: bool,
    failed: Option<Error>,
    need_key: bool,
    started: bool,
    pending: VecDeque<PresentItem>,
    out: VecDeque<Event<PresentEvent>>,
    wait: u32,
    next_flush: u64,
    submits: u64,
}

impl FakePresented {
    fn new(script: Script, slot: Slots, target: PresentTarget, media: Media, codec: Codec) -> Self {
        let needs_key_first = media == Media::Video;
        Self {
            media,
            codec,
            script,
            slot,
            target,
            needs_key_first,
            closed: false,
            failed: None,
            need_key: needs_key_first,
            started: false,
            pending: VecDeque::new(),
            out: VecDeque::new(),
            wait: 0,
            next_flush: 1,
            submits: 0,
        }
    }

    fn step(&mut self) {
        let Some(item) = self.pending.pop_front() else {
            return;
        };
        self.wait = self.script.latency_polls;
        match item {
            PresentItem::Chunk(pts_us) => {
                if !self.started {
                    self.started = true;
                    self.out.push_back(Event::Output(PresentEvent::Started));
                    self.out
                        .push_back(Event::Output(PresentEvent::FirstFramePresented { pts_us }));
                }
                if self.pending.is_empty() {
                    self.out.push_back(Event::NeedMoreInput);
                }
            }
            PresentItem::Flush(id) => {
                self.out.push_back(Event::Output(PresentEvent::Ended));
                self.out.push_back(Event::Flushed(id));
            }
        }
    }

    fn release_slot(&mut self) {
        if !self.closed {
            self.closed = true;
            self.slot.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

impl Instance for FakePresented {
    type Input = Chunk;
    type Output = PresentEvent;

    fn submit(&mut self, input: Chunk) -> std::result::Result<(), SubmitError<Chunk>> {
        if self.closed {
            return Err(SubmitError::Failed(
                Error::invalid_state("the instance is closed"),
                input,
            ));
        }
        if let Some(error) = &self.failed {
            return Err(SubmitError::Failed(error.clone(), input));
        }
        if self.need_key && !input.key {
            return Err(SubmitError::Failed(
                Error::invalid_state("the first input after open or reset must be a key chunk"),
                input,
            ));
        }
        if self.pending.len() >= self.script.input_capacity {
            return Err(SubmitError::Full(input));
        }
        self.need_key = false;
        self.pending.push_back(PresentItem::Chunk(input.pts_us));
        if self.script.fail_at_submit == Some(self.submits) {
            let error = self.script.failure.clone();
            self.failed = Some(error.clone());
            self.out.push_back(Event::Error(error));
        }
        self.submits += 1;
        Ok(())
    }

    fn poll(&mut self) -> Option<Event<PresentEvent>> {
        if self.closed {
            return None;
        }
        loop {
            if let Some(event) = self.out.pop_front() {
                return Some(event);
            }
            if self.failed.is_some() {
                return None;
            }
            if self.wait > 0 {
                self.wait -= 1;
                return None;
            }
            if self.pending.is_empty() {
                return None;
            }
            self.step();
        }
    }

    fn flush(&mut self) -> Result<FlushId> {
        if self.closed {
            return Err(Error::invalid_state("the instance is closed"));
        }
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        let id = FlushId(self.next_flush);
        self.next_flush += 1;
        self.pending.push_back(PresentItem::Flush(id));
        Ok(id)
    }

    fn reset(&mut self) -> Result<()> {
        if self.closed {
            return Err(Error::invalid_state("the instance is closed"));
        }
        self.pending.clear();
        self.out.clear();
        self.failed = None;
        self.wait = 0;
        self.started = false;
        self.need_key = self.needs_key_first;
        Ok(())
    }

    fn close(&mut self) {
        self.release_slot();
        self.pending.clear();
        self.out.clear();
    }
}

impl PresentedInstance for FakePresented {
    fn target(&self) -> &PresentTarget {
        &self.target
    }

    fn set_target(&mut self, target: PresentTarget) -> Result<()> {
        if self.closed {
            return Err(Error::invalid_state("the instance is closed"));
        }
        target.validate()?;
        let allowed = self
            .script
            .capabilities
            .find(self.media, Direction::Decode, &self.codec)
            .iter()
            .filter_map(|e| e.output.present.as_ref())
            .any(|p| p.targets.contains(&target.kind()));
        if !allowed {
            return Err(Error::unsupported(
                crate::Layer::Capability,
                format!("present target {:?} is not offered", target.kind()),
            ));
        }
        self.target = target;
        Ok(())
    }
}

impl Drop for FakePresented {
    fn drop(&mut self) {
        self.release_slot();
    }
}

impl<I, O> Drop for FakeInstance<I, O> {
    fn drop(&mut self) {
        if !self.closed {
            self.closed = true;
            self.slot.fetch_sub(1, Ordering::SeqCst);
        }
    }
}
