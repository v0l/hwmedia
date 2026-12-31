use std::collections::VecDeque;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::{Error, Event, FlushId, SubmitError};

pub(crate) const DRIVER_ANSWER_LIMIT: Duration = Duration::from_secs(8);

pub(crate) enum Command<I> {
    Input(I),
    Flush(FlushId),
    Reset,
}

struct State<I, O> {
    inputs: VecDeque<Command<I>>,
    outputs: VecDeque<Event<O>>,
    closed: bool,
    generation: u64,
    failure: Option<Error>,
    next_flush: u64,
    need_key: bool,
}

struct Shared<I, O> {
    state: Mutex<State<I, O>>,
    wake: Condvar,
    input_capacity: usize,
    output_capacity: usize,
    keyed: bool,
}

impl<I, O> Shared<I, O> {
    fn lock(&self) -> MutexGuard<'_, State<I, O>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub(crate) struct Link<I, O> {
    shared: Arc<Shared<I, O>>,
}

impl<I, O> Clone for Link<I, O> {
    fn clone(&self) -> Self {
        Self {
            shared: self.shared.clone(),
        }
    }
}

pub(crate) struct Taken<I> {
    pub command: Command<I>,
    pub generation: u64,
}

impl<I, O> Link<I, O> {
    pub fn take(&self, wait: bool) -> Option<Option<Taken<I>>> {
        let mut state = self.shared.lock();
        loop {
            if state.closed {
                return None;
            }
            let room = state.outputs.len() < self.shared.output_capacity;
            let ready = match state.inputs.front() {
                Some(Command::Reset) => true,
                Some(_) => room,
                None => false,
            };
            if ready {
                let command = state.inputs.pop_front().expect("front was present");
                let generation = state.generation;
                return Some(Some(Taken {
                    command,
                    generation,
                }));
            }
            if !wait {
                return Some(None);
            }
            state = self
                .shared
                .wake
                .wait_timeout(state, std::time::Duration::from_millis(50))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    pub fn has_input(&self) -> bool {
        !self.shared.lock().inputs.is_empty()
    }

    pub fn emit(&self, generation: u64, event: Event<O>) {
        let mut state = self.shared.lock();
        if state.closed || state.generation != generation {
            return;
        }
        if matches!(event, Event::Error(_)) {
            if let Event::Error(e) = &event {
                state.failure = Some(e.clone());
            }
        }
        state.outputs.push_back(event);
    }

    pub fn emit_now(&self, event: Event<O>) {
        let mut state = self.shared.lock();
        if !state.closed {
            state.outputs.push_back(event);
        }
    }
}

pub(crate) struct Worker<I, O> {
    shared: Arc<Shared<I, O>>,
    thread: Option<(JoinHandle<()>, Receiver<()>)>,
}

fn join_unless_stuck((thread, ended): (JoinHandle<()>, Receiver<()>)) {
    match ended.recv_timeout(DRIVER_ANSWER_LIMIT) {
        Err(RecvTimeoutError::Timeout) => drop(thread),
        _ => {
            let _ = thread.join();
        }
    }
}

impl<I: Send + 'static, O: Send + 'static> Worker<I, O> {
    pub fn spawn<F>(
        input_capacity: usize,
        output_capacity: usize,
        keyed: bool,
        run: F,
    ) -> crate::Result<Self>
    where
        F: FnOnce(Link<I, O>) + Send + 'static,
    {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                inputs: VecDeque::new(),
                outputs: VecDeque::new(),
                closed: false,
                generation: 0,
                failure: None,
                next_flush: 1,
                need_key: keyed,
            }),
            wake: Condvar::new(),
            input_capacity,
            output_capacity,
            keyed,
        });
        let link = Link {
            shared: shared.clone(),
        };
        let (running, ended) = channel();
        let thread = std::thread::Builder::new()
            .name("hwmedia-windows".into())
            .spawn(move || {
                let _running = running;
                run(link);
            })
            .map_err(|e| Error::resource_limit(format!("worker thread: {e}")))?;
        Ok(Self {
            shared,
            thread: Some((thread, ended)),
        })
    }

    pub fn submit(&self, input: I, is_key: impl FnOnce(&I) -> bool) -> Result<(), SubmitError<I>> {
        let mut state = self.shared.lock();
        if state.closed {
            return Err(SubmitError::Failed(
                Error::invalid_state("the instance is closed"),
                input,
            ));
        }
        if let Some(error) = &state.failure {
            return Err(SubmitError::Failed(error.clone(), input));
        }
        let key_needed = self.shared.keyed && state.need_key;
        if key_needed && !is_key(&input) {
            return Err(SubmitError::Failed(
                Error::invalid_state("a key chunk must come first"),
                input,
            ));
        }
        let queued = state
            .inputs
            .iter()
            .filter(|c| matches!(c, Command::Input(_)))
            .count();
        if queued >= self.shared.input_capacity {
            return Err(SubmitError::Full(input));
        }
        if key_needed {
            state.need_key = false;
        }
        state.inputs.push_back(Command::Input(input));
        drop(state);
        self.shared.wake.notify_all();
        Ok(())
    }

    pub fn poll(&self) -> Option<Event<O>> {
        let mut state = self.shared.lock();
        let event = state.outputs.pop_front();
        drop(state);
        if event.is_some() {
            self.shared.wake.notify_all();
        }
        event
    }

    pub fn flush(&self) -> crate::Result<FlushId> {
        let mut state = self.shared.lock();
        if state.closed {
            return Err(Error::invalid_state("the instance is closed"));
        }
        if let Some(error) = &state.failure {
            return Err(error.clone());
        }
        let id = FlushId(state.next_flush);
        state.next_flush += 1;
        state.inputs.push_back(Command::Flush(id));
        drop(state);
        self.shared.wake.notify_all();
        Ok(id)
    }

    pub fn reset(&self) -> crate::Result<()> {
        let mut state = self.shared.lock();
        if state.closed {
            return Err(Error::invalid_state("the instance is closed"));
        }
        state.generation += 1;
        state.inputs.clear();
        state.outputs.clear();
        state.failure = None;
        state.need_key = self.shared.keyed;
        state.inputs.push_back(Command::Reset);
        drop(state);
        self.shared.wake.notify_all();
        Ok(())
    }

    pub fn close(&mut self) {
        {
            let mut state = self.shared.lock();
            state.closed = true;
            state.inputs.clear();
            state.outputs.clear();
        }
        self.shared.wake.notify_all();
        if let Some(thread) = self.thread.take() {
            join_unless_stuck(thread);
        }
    }
}

impl<I, O> Drop for Worker<I, O> {
    fn drop(&mut self) {
        {
            let mut state = self.shared.lock();
            state.closed = true;
        }
        self.shared.wake.notify_all();
        if let Some(thread) = self.thread.take() {
            join_unless_stuck(thread);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::Sender;
    use std::time::Instant;

    fn stuck_in_the_driver() -> (Worker<(), ()>, Sender<()>) {
        let (release, held) = channel::<()>();
        let worker = Worker::spawn(1, 1, false, move |_link| {
            let _ = held.recv();
        })
        .expect("worker");
        (worker, release)
    }

    fn returns_in_time(stop: impl FnOnce(Worker<(), ()>) + Send + 'static) {
        let (worker, release) = stuck_in_the_driver();
        let (done, stopped) = channel();
        std::thread::spawn(move || {
            stop(worker);
            let _ = done.send(());
        });
        let answer = stopped.recv_timeout(DRIVER_ANSWER_LIMIT * 2);
        drop(release);
        assert!(answer.is_ok(), "the caller waits for a stuck driver call");
    }

    #[test]
    fn close_returns_when_the_driver_never_answers() {
        returns_in_time(|mut worker| worker.close());
    }

    #[test]
    fn drop_returns_when_the_driver_never_answers() {
        returns_in_time(drop);
    }

    #[test]
    fn close_waits_for_a_worker_that_ends() {
        let (ended, saw_end) = channel();
        let mut worker = Worker::<(), ()>::spawn(1, 1, false, move |_link| {
            std::thread::sleep(Duration::from_millis(50));
            let _ = ended.send(());
        })
        .expect("worker");
        let started = Instant::now();
        worker.close();
        assert!(saw_end.try_recv().is_ok());
        assert!(started.elapsed() < DRIVER_ANSWER_LIMIT);
    }
}
