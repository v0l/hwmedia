use std::marker::PhantomData;
use std::ptr;

use hwmedia_core::{Chunk, Event, FlushId, Instance, Result, SubmitError};

use crate::engine::{run, Adapter};
use crate::ffi::{Codec, Format};
use crate::queue::Worker;

const INPUT_CAPACITY: usize = 4;
const OUTPUT_CAPACITY: usize = 8;

pub(crate) struct McInstance<A: Adapter> {
    worker: Worker<A::In, A::Out>,
    is_key: fn(&A::In) -> bool,
    _adapter: PhantomData<fn() -> A>,
}

pub(crate) fn open<A: Adapter>(
    mut codec: Codec,
    format: Format,
    encode: bool,
    adapter: A,
    keyed: bool,
    is_key: fn(&A::In) -> bool,
) -> Result<McInstance<A>> {
    codec.configure(&format, ptr::null_mut(), encode)?;
    codec.start()?;
    let worker = Worker::spawn(INPUT_CAPACITY, OUTPUT_CAPACITY, keyed, move |link| {
        run(link, codec, adapter, format, encode)
    })?;
    Ok(McInstance {
        worker,
        is_key,
        _adapter: PhantomData,
    })
}

pub(crate) fn chunk_is_key(chunk: &Chunk) -> bool {
    chunk.key
}

pub(crate) fn always_key<T>(_: &T) -> bool {
    true
}

impl<A: Adapter> Instance for McInstance<A> {
    type Input = A::In;
    type Output = A::Out;

    fn submit(&mut self, input: A::In) -> std::result::Result<(), SubmitError<A::In>> {
        let is_key = self.is_key;
        self.worker.submit(input, |i| is_key(i))
    }

    fn poll(&mut self) -> Option<Event<A::Out>> {
        self.worker.poll()
    }

    fn flush(&mut self) -> Result<FlushId> {
        self.worker.flush()
    }

    fn reset(&mut self) -> Result<()> {
        self.worker.reset()
    }

    fn close(&mut self) {
        self.worker.close();
    }
}
