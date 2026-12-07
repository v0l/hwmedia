use crate::error::Error;
use crate::frame::{AudioData, Chunk, ImageData, OutputFormat, VideoFrame};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FlushId(pub u64);

#[derive(Debug)]
pub enum SubmitError<T> {
    Full(T),
    Failed(Error, T),
}

impl<T> SubmitError<T> {
    pub fn into_input(self) -> T {
        match self {
            SubmitError::Full(input) | SubmitError::Failed(_, input) => input,
        }
    }

    pub fn is_full(&self) -> bool {
        matches!(self, SubmitError::Full(_))
    }
}

#[derive(Debug)]
pub enum Event<O> {
    Output(O),
    Flushed(FlushId),
    FormatChanged(OutputFormat),
    NeedMoreInput,
    Error(Error),
}

pub trait Instance: Send {
    type Input;
    type Output;

    fn submit(&mut self, input: Self::Input) -> Result<(), SubmitError<Self::Input>>;
    fn poll(&mut self) -> Option<Event<Self::Output>>;
    fn flush(&mut self) -> crate::error::Result<FlushId>;
    fn reset(&mut self) -> crate::error::Result<()>;
    fn close(&mut self);
}

pub trait Timed {
    fn pts_us(&self) -> i64;
}

impl Timed for Chunk {
    fn pts_us(&self) -> i64 {
        self.pts_us
    }
}

impl Timed for VideoFrame {
    fn pts_us(&self) -> i64 {
        self.pts_us
    }
}

impl Timed for AudioData {
    fn pts_us(&self) -> i64 {
        self.pts_us
    }
}

impl Timed for ImageData {
    fn pts_us(&self) -> i64 {
        0
    }
}

pub struct VideoEncoderInput {
    pub frame: VideoFrame,
    pub key_frame: bool,
}

impl Timed for VideoEncoderInput {
    fn pts_us(&self) -> i64 {
        self.frame.pts_us
    }
}

pub type VideoDecoder = dyn Instance<Input = Chunk, Output = VideoFrame>;
pub type VideoEncoder = dyn Instance<Input = VideoEncoderInput, Output = Chunk>;
pub type AudioDecoder = dyn Instance<Input = Chunk, Output = AudioData>;
pub type AudioEncoder = dyn Instance<Input = AudioData, Output = Chunk>;
pub type ImageDecoder = dyn Instance<Input = Chunk, Output = ImageData>;
pub type ImageEncoder = dyn Instance<Input = ImageData, Output = Chunk>;
