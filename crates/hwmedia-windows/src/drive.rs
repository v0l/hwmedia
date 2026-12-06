use hwmedia_core::{Error, Event, Layer};

use crate::queue::{Command, Link, Taken};

pub(crate) trait Step<I, O>: Send {
    fn process(&mut self, input: I) -> Result<Vec<O>, Error>;
    fn drain(&mut self) -> Result<Vec<O>, Error>;
    fn reset(&mut self);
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
        match command {
            Command::Input(input) => {
                active = true;
                match step.process(input) {
                    Ok(outputs) => {
                        for o in outputs {
                            link.emit(generation, Event::Output(o));
                        }
                    }
                    Err(e) => link.emit(generation, Event::Error(e)),
                }
            }
            Command::Flush(id) => {
                match step.drain() {
                    Ok(outputs) => {
                        for o in outputs {
                            link.emit(generation, Event::Output(o));
                        }
                    }
                    Err(e) => link.emit(generation, Event::Error(e)),
                }
                link.emit(generation, Event::Flushed(id));
            }
            Command::Reset => {
                step.reset();
                active = false;
            }
        }
    }
}

pub(crate) fn unsupported(message: impl Into<String>) -> Error {
    Error::unsupported(Layer::Backend, message)
}
