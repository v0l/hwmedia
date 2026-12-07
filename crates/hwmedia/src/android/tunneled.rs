use std::time::Duration;

use crate::{
    Chunk, Error, Event, FlushId, Instance, PresentEvent, PresentTarget, PresentedInstance,
    PresentedVideoDecoderConfig, Result, SubmitError, VideoDecoderConfig,
};

use crate::android::engine::{Adapter, Piece};
use crate::android::ffi::{Codec, Format, OutputInfo};
use crate::android::instance::McInstance;
use crate::android::slots::Slotted;
use crate::android::tunnel::PresentTracker;
use crate::android::video::{decoder_format, VideoDecoderAdapter};

const END_WAIT: Duration = Duration::from_secs(2);

pub(crate) fn tunnel_format(config: &VideoDecoderConfig, audio_session_id: i32) -> Result<Format> {
    let mut format = decoder_format(config)?;
    format.set_i32("feature-tunneled-playback", 1);
    format.set_i32("audio-session-id", audio_session_id);
    Ok(format)
}

pub(crate) struct TunnelAdapter {
    frames: VideoDecoderAdapter,
    window: usize,
    last_pts: i64,
    tracker: PresentTracker,
}

impl TunnelAdapter {
    pub(crate) fn new(config: &PresentedVideoDecoderConfig, window: usize) -> Result<Self> {
        Ok(Self {
            frames: VideoDecoderAdapter::new(&config.decoder)?,
            window,
            last_pts: 0,
            tracker: PresentTracker::default(),
        })
    }
}

impl Adapter for TunnelAdapter {
    type In = Chunk;
    type Out = PresentEvent;

    fn pieces(&mut self, input: Chunk) -> Result<Vec<Piece>> {
        self.last_pts = input.pts_us;
        self.frames.pieces(input)
    }

    fn take_output(
        &mut self,
        _data: &[u8],
        _info: &OutputInfo,
        _format: &Format,
    ) -> Result<Option<PresentEvent>> {
        Ok(None)
    }

    fn started(&mut self, _codec: &mut Codec) {
        self.tracker.restart();
    }

    fn window(&self) -> *mut ndk_sys::ANativeWindow {
        self.window as *mut ndk_sys::ANativeWindow
    }

    fn wants_data(&self) -> bool {
        false
    }

    fn pending(&mut self) -> Vec<PresentEvent> {
        self.tracker.fed(self.last_pts)
    }

    fn finishing(&mut self) -> Vec<PresentEvent> {
        self.tracker.ended()
    }

    fn flush_wait(&self) -> Option<Duration> {
        Some(END_WAIT)
    }
}

pub(crate) struct TunneledInstance {
    inner: Slotted<McInstance<TunnelAdapter>>,
    target: PresentTarget,
    closed: bool,
}

impl TunneledInstance {
    pub(crate) fn new(inner: Slotted<McInstance<TunnelAdapter>>, target: PresentTarget) -> Self {
        Self {
            inner,
            target,
            closed: false,
        }
    }
}

impl Instance for TunneledInstance {
    type Input = Chunk;
    type Output = PresentEvent;

    fn submit(&mut self, input: Chunk) -> std::result::Result<(), SubmitError<Chunk>> {
        self.inner.submit(input)
    }

    fn poll(&mut self) -> Option<Event<PresentEvent>> {
        self.inner.poll()
    }

    fn flush(&mut self) -> Result<FlushId> {
        self.inner.flush()
    }

    fn reset(&mut self) -> Result<()> {
        self.inner.reset()
    }

    fn close(&mut self) {
        self.closed = true;
        self.inner.close();
    }
}

impl PresentedInstance for TunneledInstance {
    fn target(&self) -> &PresentTarget {
        &self.target
    }

    fn set_target(&mut self, target: PresentTarget) -> Result<()> {
        if self.closed {
            return Err(Error::invalid_state("the instance is closed"));
        }
        target.validate()?;
        if target != self.target {
            return Err(Error::unsupported(
                crate::Layer::Backend,
                "a tunnel is bound to its audio session and surface when it opens",
            ));
        }
        Ok(())
    }
}
