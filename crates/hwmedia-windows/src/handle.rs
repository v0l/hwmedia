use std::sync::mpsc;

use hwmedia_core::{Error, Event, FlushId, Instance, SubmitError};

use crate::queue::{Link, Worker};

pub(crate) fn spawn<I, O, E>(
    input_capacity: usize,
    output_capacity: usize,
    keyed: bool,
    build: impl FnOnce() -> Result<E, Error> + Send + 'static,
    run: impl FnOnce(E, Link<I, O>) + Send + 'static,
) -> Result<Worker<I, O>, Error>
where
    I: Send + 'static,
    O: Send + 'static,
{
    let (ready_tx, ready_rx) = mpsc::channel();
    let worker =
        Worker::spawn(
            input_capacity,
            output_capacity,
            keyed,
            move |link| match crate::com::init().and_then(|_| build()) {
                Ok(engine) => {
                    let _ = ready_tx.send(Ok(()));
                    run(engine, link);
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                }
            },
        )?;
    match ready_rx.recv() {
        Ok(Ok(())) => Ok(worker),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(Error::platform(0, "the worker stopped while opening")),
    }
}

type FrameCheck<I> = Box<dyn Fn(&I) -> Result<(), Error> + Send>;

pub(crate) struct Handle<I, O> {
    worker: Worker<I, O>,
    check: FrameCheck<I>,
    is_key: fn(&I) -> bool,
}

impl<I, O> Handle<I, O> {
    pub(crate) fn new(
        worker: Worker<I, O>,
        check: impl Fn(&I) -> Result<(), Error> + Send + 'static,
        is_key: fn(&I) -> bool,
    ) -> Self {
        Self {
            worker,
            check: Box::new(check),
            is_key,
        }
    }
}

impl<I: Send + 'static, O: Send + 'static> Instance for Handle<I, O> {
    type Input = I;
    type Output = O;

    fn submit(&mut self, input: I) -> Result<(), SubmitError<I>> {
        if let Err(e) = (self.check)(&input) {
            return Err(SubmitError::Failed(e, input));
        }
        self.worker.submit(input, self.is_key)
    }

    fn poll(&mut self) -> Option<Event<O>> {
        self.worker.poll()
    }

    fn flush(&mut self) -> hwmedia_core::Result<FlushId> {
        self.worker.flush()
    }

    fn reset(&mut self) -> hwmedia_core::Result<()> {
        self.worker.reset()
    }

    fn close(&mut self) {
        self.worker.close();
    }
}
