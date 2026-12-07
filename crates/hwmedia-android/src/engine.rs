use std::time::Duration;

use hwmedia_core::{Error, Event, FlushId, OutputFormat};

use crate::ffi::{Codec, Dequeued, Format, OutputInfo, FLAG_CONFIG, FLAG_EOS};
use crate::queue::{Command, Link, Taken};

const IDLE_SLEEP: Duration = Duration::from_millis(2);
const IDLE_LOOPS_BEFORE_NEED_MORE: u32 = 15;

pub(crate) struct Split {
    pub align: usize,
    pub rate: u32,
}

pub(crate) struct Piece {
    pub data: Vec<u8>,
    pub pts_us: i64,
    pub flags: u32,
    pub key_request: bool,
    pub split: Option<Split>,
}

pub(crate) trait Adapter: Send + 'static {
    type In: Send + 'static;
    type Out: Send + 'static;

    fn pieces(&mut self, input: Self::In) -> hwmedia_core::Result<Vec<Piece>>;

    fn take_output(
        &mut self,
        data: &[u8],
        info: &OutputInfo,
        format: &Format,
    ) -> hwmedia_core::Result<Option<Self::Out>>;

    fn format_event(&mut self, _format: &Format) -> Option<OutputFormat> {
        None
    }

    fn started(&mut self, _codec: &mut Codec) {}

    fn window(&self) -> *mut ndk_sys::ANativeWindow {
        std::ptr::null_mut()
    }

    fn render(&self) -> bool {
        false
    }

    fn wants_data(&self) -> bool {
        true
    }

    fn pending(&mut self) -> Vec<Self::Out> {
        Vec::new()
    }

    fn finishing(&mut self) -> Vec<Self::Out> {
        Vec::new()
    }

    fn flush_wait(&self) -> Option<Duration> {
        None
    }
}

struct State<A: Adapter> {
    adapter: A,
    config: Format,
    encode: bool,
    format: Option<Format>,
    submitted: u64,
    eos_seen: bool,
    failed: bool,
    produced: bool,
}

impl<A: Adapter> State<A> {
    fn drain(&mut self, codec: &mut Codec, link: &Link<A::In, A::Out>, generation: u64) {
        while !self.failed && link.output_room() {
            match codec.dequeue_output(0) {
                Ok(Dequeued::Nothing) => break,
                Ok(Dequeued::FormatChanged) => {
                    self.format = codec.output_format();
                    if let Some(event) = self
                        .format
                        .as_ref()
                        .and_then(|f| self.adapter.format_event(f))
                    {
                        link.emit(generation, Event::FormatChanged(event));
                    }
                }
                Ok(Dequeued::Buffer { index, info }) => {
                    self.produced = true;
                    if let Err(e) = self.handle(codec, link, generation, index, info) {
                        self.fail(link, generation, e);
                    }
                }
                Err(e) => self.fail(link, generation, e),
            }
        }
    }

    fn handle(
        &mut self,
        codec: &mut Codec,
        link: &Link<A::In, A::Out>,
        generation: u64,
        index: usize,
        info: OutputInfo,
    ) -> hwmedia_core::Result<()> {
        if self.format.is_none() {
            self.format = codec.output_format();
        }
        let data = if info.size > 0 && self.adapter.wants_data() {
            let all = codec.output_buffer(index)?;
            let end = (info.offset + info.size).min(all.len());
            all[info.offset.min(end)..end].to_vec()
        } else {
            Vec::new()
        };
        let render = self.adapter.render() && info.size > 0 && info.flags & FLAG_CONFIG == 0;
        codec.release_output(index, render)?;
        let eos = info.flags & FLAG_EOS != 0;
        if info.size > 0 || info.flags & FLAG_CONFIG != 0 {
            let Some(format) = self.format.as_ref() else {
                return Err(Error::platform(0, "output arrived before any format"));
            };
            if let Some(out) = self.adapter.take_output(&data, &info, format)? {
                link.emit(generation, Event::Output(out));
            }
        }
        if eos {
            self.eos_seen = true;
        }
        Ok(())
    }

    fn fail(&mut self, link: &Link<A::In, A::Out>, generation: u64, error: Error) {
        self.failed = true;
        link.emit(generation, Event::Error(error));
    }

    fn input_buffer(
        &mut self,
        codec: &mut Codec,
        link: &Link<A::In, A::Out>,
        generation: u64,
    ) -> hwmedia_core::Result<Option<usize>> {
        loop {
            if !link.current(generation) {
                return Ok(None);
            }
            if let Some(index) = codec.dequeue_input(0)? {
                return Ok(Some(index));
            }
            self.drain(codec, link, generation);
            if self.failed {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn feed(
        &mut self,
        codec: &mut Codec,
        link: &Link<A::In, A::Out>,
        generation: u64,
        piece: Piece,
    ) -> hwmedia_core::Result<bool> {
        if piece.key_request {
            let mut params = Format::new()?;
            params.set_i32("request-sync", 0);
            codec.set_parameters(&params)?;
        }
        let mut offset = 0usize;
        let mut pts = piece.pts_us;
        loop {
            let Some(index) = self.input_buffer(codec, link, generation)? else {
                return Ok(false);
            };
            let buffer = codec.input_buffer(index)?;
            let room = buffer.len();
            let left = piece.data.len() - offset;
            let mut take = left.min(room);
            if take < left {
                let Some(split) = piece.split.as_ref().filter(|s| s.align > 0) else {
                    return Err(Error::platform(
                        0,
                        format!("input of {left} bytes does not fit a {room} byte buffer"),
                    ));
                };
                take -= take % split.align;
                if take == 0 {
                    return Err(Error::platform(0, "input buffer is smaller than one frame"));
                }
            }
            buffer[..take].copy_from_slice(&piece.data[offset..offset + take]);
            let last = offset + take >= piece.data.len();
            let flags = if last { piece.flags } else { 0 };
            codec.queue_input(index, take, pts, flags)?;
            if let Some(split) = piece.split.as_ref().filter(|s| s.align > 0) {
                let frames = (take / split.align) as i64;
                pts += frames * 1_000_000 / i64::from(split.rate.max(1));
            }
            offset += take;
            if last {
                return Ok(true);
            }
        }
    }

    fn restart(&mut self, codec: &mut Codec) -> hwmedia_core::Result<()> {
        codec.restart_with(&self.config, self.adapter.window(), self.encode)?;
        self.submitted = 0;
        self.eos_seen = false;
        self.adapter.started(codec);
        Ok(())
    }

    fn flush(
        &mut self,
        codec: &mut Codec,
        link: &Link<A::In, A::Out>,
        generation: u64,
        id: FlushId,
    ) -> hwmedia_core::Result<()> {
        if self.submitted > 0 {
            let Some(index) = self.input_buffer(codec, link, generation)? else {
                return Ok(());
            };
            codec.queue_input(index, 0, 0, FLAG_EOS)?;
            self.eos_seen = false;
            let started = std::time::Instant::now();
            let limit = self.adapter.flush_wait();
            while !self.eos_seen && !self.failed {
                if !link.current(generation) {
                    return Ok(());
                }
                if limit.is_some_and(|limit| started.elapsed() > limit) {
                    break;
                }
                self.drain(codec, link, generation);
                if !self.eos_seen {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            if self.failed {
                return Ok(());
            }
            for out in self.adapter.finishing() {
                link.emit(generation, Event::Output(out));
            }
            self.restart(codec)?;
        }
        link.emit(generation, Event::Flushed(id));
        Ok(())
    }
}

pub(crate) fn run<A: Adapter>(
    link: Link<A::In, A::Out>,
    mut codec: Codec,
    adapter: A,
    config: Format,
    encode: bool,
) {
    let mut adapter = adapter;
    adapter.started(&mut codec);
    let mut state = State {
        adapter,
        config,
        encode,
        format: None,
        submitted: 0,
        eos_seen: false,
        failed: false,
        produced: false,
    };
    let mut generation = 0u64;
    let mut pending = false;
    let mut idle = 0u32;
    loop {
        let Some(taken) = link.take(!pending) else {
            break;
        };
        let Some(Taken {
            command,
            generation: taken_generation,
        }) = taken
        else {
            state.produced = false;
            state.drain(&mut codec, &link, generation);
            if state.produced {
                idle = 0;
            } else {
                idle += 1;
            }
            if pending && !link.has_input() {
                if idle >= IDLE_LOOPS_BEFORE_NEED_MORE {
                    pending = false;
                    idle = 0;
                    link.emit_now(Event::NeedMoreInput);
                } else {
                    std::thread::sleep(IDLE_SLEEP);
                }
            }
            continue;
        };
        generation = taken_generation;
        idle = 0;
        match command {
            Command::Reset => {
                state.failed = false;
                pending = false;
                state.format = None;
                if let Err(e) = state.restart(&mut codec) {
                    state.fail(&link, generation, e);
                }
            }
            Command::Flush(id) => {
                pending = false;
                if state.failed {
                    continue;
                }
                if let Err(e) = state.flush(&mut codec, &link, generation, id) {
                    state.fail(&link, generation, e);
                }
            }
            Command::Input(input) => {
                if state.failed {
                    continue;
                }
                let result = state.adapter.pieces(input).and_then(|pieces| {
                    let mut all = true;
                    for piece in pieces {
                        all &= state.feed(&mut codec, &link, generation, piece)?;
                    }
                    Ok(all)
                });
                match result {
                    Ok(true) => {
                        state.submitted += 1;
                        pending = true;
                        for out in state.adapter.pending() {
                            link.emit(generation, Event::Output(out));
                        }
                    }
                    Ok(false) => {}
                    Err(e) => state.fail(&link, generation, e),
                }
            }
        }
    }
}
