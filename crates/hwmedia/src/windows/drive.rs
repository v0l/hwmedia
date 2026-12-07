use crate::{Error, Event, Layer};

use crate::windows::queue::{Command, Link, Taken};

pub(crate) trait Step<I, O>: Send {
    fn process(&mut self, input: I, out: &mut Vec<Event<O>>) -> Result<(), Error>;
    fn drain(&mut self, out: &mut Vec<Event<O>>) -> Result<(), Error>;
    fn reset(&mut self) -> Result<(), Error>;
}

fn publish<I: Send + 'static, O: Send + 'static>(
    link: &Link<I, O>,
    generation: u64,
    result: Result<(), Error>,
    events: Vec<Event<O>>,
) {
    for event in events {
        link.emit(generation, event);
    }
    if let Err(e) = result {
        link.emit(generation, Event::Error(e));
    }
}

pub(crate) fn drive<I: Send + 'static, O: Send + 'static>(
    mut step: impl Step<I, O>,
    link: Link<I, O>,
) {
    let mut active = false;
    loop {
        let Some(taken) = link.take(!active) else {
            break;
        };
        let Some(Taken {
            command,
            generation,
        }) = taken
        else {
            if active && !link.has_input() {
                active = false;
                link.emit_now(Event::NeedMoreInput);
            }
            continue;
        };
        let mut events = Vec::new();
        match command {
            Command::Input(input) => {
                active = true;
                let result = step.process(input, &mut events);
                publish(&link, generation, result, events);
            }
            Command::Flush(id) => {
                let result = step.drain(&mut events);
                events.push(Event::Flushed(id));
                publish(&link, generation, result, events);
            }
            Command::Reset => {
                active = false;
                if let Err(e) = step.reset() {
                    link.emit_now(Event::Error(e));
                }
            }
        }
    }
}

pub(crate) fn unsupported(message: impl Into<String>) -> Error {
    Error::unsupported(Layer::Backend, message)
}
