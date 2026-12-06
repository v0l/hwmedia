use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use hwmedia_core::{Error, Event, FlushId, Instance, Result, SubmitError};

use crate::worker::Worker;

const QUEUE_DEPTH: usize = 16;

pub(crate) trait Engine: Send + 'static {
    type Input: Send + 'static;
    type Output: Send + 'static;

    fn process(&mut self, input: Self::Input) -> Result<Vec<Event<Self::Output>>>;
    fn finish(&mut self) -> Result<Vec<Event<Self::Output>>>;
    fn reset(&mut self);
}

struct Shared<O> {
    queue: Mutex<VecDeque<Event<O>>>,
    generation: AtomicU64,
    in_flight: AtomicUsize,
    failed: Mutex<Option<Error>>,
}

impl<O> Shared<O> {
    fn current(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    fn push(&self, event: Event<O>) {
        self.queue.lock().unwrap().push_back(event);
    }

    fn fail(&self, error: Error) {
        *self.failed.lock().unwrap() = Some(error.clone());
        self.push(Event::Error(error));
    }

    fn finish_one(&self, generation: u64) {
        let left = self.in_flight.fetch_sub(1, Ordering::SeqCst) - 1;
        if left == 0 && generation == self.current() {
            self.push(Event::NeedMoreInput);
        }
    }
}

struct Core<E: Engine> {
    shared: Shared<E::Output>,
    engine: Mutex<Option<E>>,
}

impl<E: Engine> Core<E> {
    fn run_input(&self, input: E::Input, generation: u64) {
        if generation == self.shared.current() {
            let mut guard = self.engine.lock().unwrap();
            if let Some(engine) = guard.as_mut() {
                match engine.process(input) {
                    Ok(events) => {
                        if generation == self.shared.current() {
                            for event in events {
                                self.shared.push(event);
                            }
                        }
                    }
                    Err(e) => {
                        if generation == self.shared.current() {
                            self.shared.fail(e);
                        }
                    }
                }
            }
        }
        self.shared.finish_one(generation);
    }

    fn run_flush(&self, id: FlushId, generation: u64) {
        let mut guard = self.engine.lock().unwrap();
        let Some(engine) = guard.as_mut() else {
            return;
        };
        let result = engine.finish();
        if generation != self.shared.current() {
            return;
        }
        match result {
            Ok(events) => {
                for event in events {
                    self.shared.push(event);
                }
                self.shared.push(Event::Flushed(id));
            }
            Err(e) => self.shared.fail(e),
        }
    }

    fn run_reset(&self) {
        if let Some(engine) = self.engine.lock().unwrap().as_mut() {
            engine.reset();
        }
    }
}

pub(crate) type Validate<I> = Box<dyn Fn(&I) -> Result<()> + Send>;

pub(crate) struct AudioInstance<E: Engine> {
    validate: Validate<E::Input>,
    core: Arc<Core<E>>,
    worker: Worker,
    next_flush: u64,
    closed: bool,
}

impl<E: Engine> AudioInstance<E> {
    pub(crate) fn new(engine: E, validate: Validate<E::Input>, thread_name: &str) -> Self {
        Self {
            validate,
            core: Arc::new(Core {
                shared: Shared {
                    queue: Mutex::new(VecDeque::new()),
                    generation: AtomicU64::new(1),
                    in_flight: AtomicUsize::new(0),
                    failed: Mutex::new(None),
                },
                engine: Mutex::new(Some(engine)),
            }),
            worker: Worker::spawn(thread_name),
            next_flush: 1,
            closed: false,
        }
    }
}

impl<E: Engine> Instance for AudioInstance<E> {
    type Input = E::Input;
    type Output = E::Output;

    fn submit(&mut self, input: E::Input) -> std::result::Result<(), SubmitError<E::Input>> {
        if self.closed {
            return Err(SubmitError::Failed(
                Error::invalid_state("the audio instance is closed"),
                input,
            ));
        }
        let shared = &self.core.shared;
        if let Some(e) = shared.failed.lock().unwrap().clone() {
            return Err(SubmitError::Failed(e, input));
        }
        let held = shared.in_flight.load(Ordering::SeqCst) + shared.queue.lock().unwrap().len();
        if held >= QUEUE_DEPTH {
            return Err(SubmitError::Full(input));
        }
        if let Err(e) = (self.validate)(&input) {
            return Err(SubmitError::Failed(e, input));
        }
        shared.in_flight.fetch_add(1, Ordering::SeqCst);
        let generation = shared.current();
        let core = self.core.clone();
        self.worker.run(move || core.run_input(input, generation));
        Ok(())
    }

    fn poll(&mut self) -> Option<Event<E::Output>> {
        if self.closed {
            return None;
        }
        self.core.shared.queue.lock().unwrap().pop_front()
    }

    fn flush(&mut self) -> Result<FlushId> {
        if self.closed {
            return Err(Error::invalid_state("the audio instance is closed"));
        }
        let id = FlushId(self.next_flush);
        self.next_flush += 1;
        let generation = self.core.shared.current();
        let core = self.core.clone();
        self.worker.run(move || core.run_flush(id, generation));
        Ok(id)
    }

    fn reset(&mut self) -> Result<()> {
        if self.closed {
            return Err(Error::invalid_state("the audio instance is closed"));
        }
        let shared = &self.core.shared;
        shared.generation.fetch_add(1, Ordering::SeqCst);
        *shared.failed.lock().unwrap() = None;
        shared.queue.lock().unwrap().clear();
        let core = self.core.clone();
        self.worker.run(move || core.run_reset());
        Ok(())
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.core.shared.generation.fetch_add(1, Ordering::SeqCst);
        self.worker.stop();
        *self.core.engine.lock().unwrap() = None;
        self.core.shared.queue.lock().unwrap().clear();
    }
}

impl<E: Engine> Drop for AudioInstance<E> {
    fn drop(&mut self) {
        self.close();
    }
}
