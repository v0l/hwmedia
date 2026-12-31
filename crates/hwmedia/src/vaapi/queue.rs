use std::collections::VecDeque;
use std::sync::Arc;

use crate::error::Layer;
use crate::{
    Chunk, ColorSpace, Error, Event, FlushId, FrameData, Instance, OutputFormat, OutputPreference,
    Result, SubmitError, VideoEncoderInput, VideoFrame,
};

use super::decoder::{export_dma, read_back};
use super::probe::Device;
use super::va::{Context, Surface, SurfacePool};

pub const OUTPUT_CAP: usize = 8;
pub const SPARE_SURFACES: usize = OUTPUT_CAP + 4;

#[derive(Clone, Copy)]
pub struct Meta {
    pub pts: i64,
    pub duration: Option<i64>,
    pub size: (u32, u32),
    pub color: ColorSpace,
}

pub struct Queue {
    dev: Arc<Device>,
    output: OutputPreference,
    events: VecDeque<Event<VideoFrame>>,
    queued: usize,
    next_flush: u64,
    need_key: bool,
    pub need_more: bool,
    failed: Option<Error>,
    closed: bool,
}

impl Queue {
    pub fn new(dev: &Arc<Device>, output: OutputPreference) -> Self {
        Queue {
            dev: dev.clone(),
            output,
            events: VecDeque::new(),
            queued: 0,
            next_flush: 1,
            need_key: true,
            need_more: false,
            failed: None,
            closed: false,
        }
    }

    pub fn format_changed(&mut self, size: (u32, u32), color: ColorSpace) {
        self.events
            .push_back(Event::FormatChanged(OutputFormat::Video {
                width: size.0,
                height: size.1,
                color,
            }));
    }

    pub fn queued(&self) -> usize {
        self.queued
    }

    pub fn emit(&mut self, ctx: Option<&Context>, surface: &Arc<Surface>, meta: Meta) {
        match self.frame(ctx, surface, meta) {
            Ok(frame) => {
                self.events.push_back(Event::Output(frame));
                self.queued += 1;
            }
            Err(e) => self.fail(e),
        }
    }

    fn frame(
        &self,
        ctx: Option<&Context>,
        surface: &Arc<Surface>,
        meta: Meta,
    ) -> Result<VideoFrame> {
        ctx.ok_or_else(|| Error::invalid_state("no decode context"))?
            .sync(surface.id)?;
        let data = match self.output {
            OutputPreference::Cpu(_) => read_back(&self.dev, surface, meta.size)?,
            _ => FrameData::Native(export_dma(&self.dev, surface)?),
        };
        Ok(VideoFrame {
            width: meta.size.0,
            height: meta.size.1,
            pts_us: meta.pts,
            duration_us: meta.duration,
            color: meta.color,
            hdr: None,
            data,
        })
    }

    fn fail(&mut self, error: Error) {
        self.failed = Some(error.clone());
        self.events.push_back(Event::Error(error));
    }

    fn open(&self) -> Result<()> {
        if self.closed {
            return Err(Error::invalid_state("the decoder is closed"));
        }
        Ok(())
    }
}

pub trait VaEncode: Send {
    fn encode(&mut self, input: &VideoEncoderInput) -> Result<Chunk>;
    fn reset(&mut self);
    fn release(&mut self);
}

pub struct VaEncoder<C: VaEncode> {
    codec: C,
    events: VecDeque<Event<Chunk>>,
    queued: usize,
    next_flush: u64,
    failed: Option<Error>,
    closed: bool,
}

impl<C: VaEncode> VaEncoder<C> {
    pub fn new(codec: C) -> Self {
        VaEncoder {
            codec,
            events: VecDeque::new(),
            queued: 0,
            next_flush: 1,
            failed: None,
            closed: false,
        }
    }

    fn open(&self) -> Result<()> {
        if self.closed {
            return Err(Error::invalid_state("the encoder is closed"));
        }
        Ok(())
    }
}

impl<C: VaEncode> Instance for VaEncoder<C> {
    type Input = VideoEncoderInput;
    type Output = Chunk;

    fn submit(
        &mut self,
        input: VideoEncoderInput,
    ) -> std::result::Result<(), SubmitError<VideoEncoderInput>> {
        if let Err(e) = self.open() {
            return Err(SubmitError::Failed(e, input));
        }
        if let Some(e) = &self.failed {
            return Err(SubmitError::Failed(e.clone(), input));
        }
        if self.queued >= OUTPUT_CAP {
            return Err(SubmitError::Full(input));
        }
        match self.codec.encode(&input) {
            Ok(chunk) => {
                self.events.push_back(Event::Output(chunk));
                self.queued += 1;
                Ok(())
            }
            Err(e) if e.layer == Layer::Api || e.layer == Layer::Backend => {
                Err(SubmitError::Failed(e, input))
            }
            Err(e) => {
                self.failed = Some(e.clone());
                self.events.push_back(Event::Error(e));
                Ok(())
            }
        }
    }

    fn poll(&mut self) -> Option<Event<Chunk>> {
        if self.closed {
            return None;
        }
        let event = self.events.pop_front()?;
        if matches!(event, Event::Output(_)) {
            self.queued = self.queued.saturating_sub(1);
        }
        Some(event)
    }

    fn flush(&mut self) -> Result<FlushId> {
        self.open()?;
        if let Some(e) = &self.failed {
            return Err(e.clone());
        }
        let id = FlushId(self.next_flush);
        self.next_flush += 1;
        self.events.push_back(Event::Flushed(id));
        Ok(id)
    }

    fn reset(&mut self) -> Result<()> {
        self.open()?;
        self.events.clear();
        self.queued = 0;
        self.failed = None;
        self.codec.reset();
        Ok(())
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.events.clear();
        self.codec.release();
    }
}

impl<C: VaEncode> Drop for VaEncoder<C> {
    fn drop(&mut self) {
        self.close();
    }
}

pub trait VaCodec: Send {
    fn queue(&mut self) -> &mut Queue;
    fn pool(&self) -> Option<&Arc<SurfacePool>>;
    fn decode(&mut self, chunk: &Chunk) -> Result<()>;
    fn drain(&mut self) {}
    fn reset(&mut self);
    fn release(&mut self);
}

pub struct VaDecoder<C: VaCodec>(pub C);

impl<C: VaCodec> Instance for VaDecoder<C> {
    type Input = Chunk;
    type Output = VideoFrame;

    fn submit(&mut self, input: Chunk) -> std::result::Result<(), SubmitError<Chunk>> {
        let full = self.0.pool().is_some_and(|p| p.available() == 0);
        let queue = self.0.queue();
        if let Err(e) = queue.open() {
            return Err(SubmitError::Failed(e, input));
        }
        if let Some(e) = &queue.failed {
            return Err(SubmitError::Failed(e.clone(), input));
        }
        if queue.queued >= OUTPUT_CAP || full {
            return Err(SubmitError::Full(input));
        }
        if queue.need_key {
            if !input.key {
                return Err(SubmitError::Failed(
                    Error::invalid_state("the first chunk after open or reset must be a key chunk"),
                    input,
                ));
            }
            queue.need_key = false;
        }
        queue.need_more = false;
        if let Err(e) = self.0.decode(&input) {
            self.0.queue().fail(e);
        }
        Ok(())
    }

    fn poll(&mut self) -> Option<Event<VideoFrame>> {
        let queue = self.0.queue();
        if queue.closed {
            return None;
        }
        if let Some(event) = queue.events.pop_front() {
            if matches!(event, Event::Output(_)) {
                queue.queued = queue.queued.saturating_sub(1);
            }
            return Some(event);
        }
        if queue.need_more && queue.failed.is_none() {
            queue.need_more = false;
            return Some(Event::NeedMoreInput);
        }
        None
    }

    fn flush(&mut self) -> Result<FlushId> {
        let queue = self.0.queue();
        queue.open()?;
        if let Some(e) = &queue.failed {
            return Err(e.clone());
        }
        self.0.drain();
        let queue = self.0.queue();
        let id = FlushId(queue.next_flush);
        queue.next_flush += 1;
        queue.events.push_back(Event::Flushed(id));
        Ok(id)
    }

    fn reset(&mut self) -> Result<()> {
        self.0.queue().open()?;
        self.0.reset();
        let queue = self.0.queue();
        queue.events.clear();
        queue.queued = 0;
        queue.failed = None;
        queue.need_key = true;
        queue.need_more = false;
        Ok(())
    }

    fn close(&mut self) {
        let queue = self.0.queue();
        if queue.closed {
            return;
        }
        queue.closed = true;
        queue.events.clear();
        self.0.release();
    }
}

impl<C: VaCodec> Drop for VaDecoder<C> {
    fn drop(&mut self) {
        self.close();
    }
}
