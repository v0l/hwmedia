use std::collections::VecDeque;

use hwmedia_core::{Error, Event, FlushId, Instance, Result, SubmitError};

enum Item<I> {
    Data(I),
    Flush(FlushId),
}

pub struct Pipeline<I, O> {
    convert: Box<dyn FnMut(I) -> Result<O> + Send>,
    capacity: usize,
    inputs: VecDeque<Item<I>>,
    closed: bool,
    failed: Option<Error>,
    next_flush: u64,
}

impl<I, O> Pipeline<I, O> {
    pub fn new(capacity: usize, convert: impl FnMut(I) -> Result<O> + Send + 'static) -> Self {
        Self {
            convert: Box::new(convert),
            capacity,
            inputs: VecDeque::new(),
            closed: false,
            failed: None,
            next_flush: 1,
        }
    }

    fn data_len(&self) -> usize {
        self.inputs
            .iter()
            .filter(|i| matches!(i, Item::Data(_)))
            .count()
    }
}

impl<I: Send, O: Send> Instance for Pipeline<I, O> {
    type Input = I;
    type Output = O;

    fn submit(&mut self, input: I) -> std::result::Result<(), SubmitError<I>> {
        if self.closed {
            return Err(SubmitError::Failed(
                Error::invalid_state("the instance is closed"),
                input,
            ));
        }
        if let Some(error) = &self.failed {
            return Err(SubmitError::Failed(error.clone(), input));
        }
        if self.data_len() >= self.capacity {
            return Err(SubmitError::Full(input));
        }
        self.inputs.push_back(Item::Data(input));
        Ok(())
    }

    fn poll(&mut self) -> Option<Event<O>> {
        if self.closed || self.failed.is_some() {
            return None;
        }
        let item = self.inputs.pop_front()?;
        match item {
            Item::Flush(id) => Some(Event::Flushed(id)),
            Item::Data(input) => match (self.convert)(input) {
                Ok(output) => Some(Event::Output(output)),
                Err(error) => {
                    self.failed = Some(error.clone());
                    self.inputs.clear();
                    Some(Event::Error(error))
                }
            },
        }
    }

    fn flush(&mut self) -> Result<FlushId> {
        if self.closed {
            return Err(Error::invalid_state("the instance is closed"));
        }
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        let id = FlushId(self.next_flush);
        self.next_flush += 1;
        self.inputs.push_back(Item::Flush(id));
        Ok(id)
    }

    fn reset(&mut self) -> Result<()> {
        if self.closed {
            return Err(Error::invalid_state("the instance is closed"));
        }
        self.inputs.clear();
        self.failed = None;
        Ok(())
    }

    fn close(&mut self) {
        self.closed = true;
        self.inputs.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doubler() -> Pipeline<i32, i32> {
        Pipeline::new(2, |v| {
            if v < 0 {
                Err(Error::platform(-1, "negative"))
            } else {
                Ok(v * 2)
            }
        })
    }

    #[test]
    fn submit_reports_full_and_returns_input() {
        let mut p = doubler();
        p.submit(1).unwrap();
        p.submit(2).unwrap();
        match p.submit(3) {
            Err(SubmitError::Full(3)) => {}
            other => panic!("{other:?}"),
        }
        assert!(matches!(p.poll(), Some(Event::Output(2))));
        p.submit(3).unwrap();
    }

    #[test]
    fn flush_comes_after_earlier_outputs() {
        let mut p = doubler();
        p.submit(1).unwrap();
        let id = p.flush().unwrap();
        p.submit(5).unwrap();
        assert!(matches!(p.poll(), Some(Event::Output(2))));
        assert!(matches!(p.poll(), Some(Event::Flushed(got)) if got == id));
        assert!(matches!(p.poll(), Some(Event::Output(10))));
        assert!(p.poll().is_none());
    }

    #[test]
    fn error_fails_instance_until_reset() {
        let mut p = doubler();
        p.submit(-1).unwrap();
        assert!(matches!(p.poll(), Some(Event::Error(_))));
        assert!(matches!(p.submit(1), Err(SubmitError::Failed(_, 1))));
        assert!(p.poll().is_none());
        p.reset().unwrap();
        p.submit(4).unwrap();
        assert!(matches!(p.poll(), Some(Event::Output(8))));
    }

    #[test]
    fn closed_instance_refuses_everything() {
        let mut p = doubler();
        p.close();
        p.close();
        assert!(matches!(p.submit(1), Err(SubmitError::Failed(_, 1))));
        assert!(p.flush().is_err());
        assert!(p.reset().is_err());
        assert!(p.poll().is_none());
    }

    #[test]
    fn flush_ids_survive_reset() {
        let mut p = doubler();
        let a = p.flush().unwrap();
        p.reset().unwrap();
        let b = p.flush().unwrap();
        assert!(b > a);
    }
}
