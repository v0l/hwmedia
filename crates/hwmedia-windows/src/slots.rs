use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use hwmedia_core::{Codec, Direction, Error, Event, FlushId, Instance, Result, SubmitError};

type Key = (Direction, Codec);

#[derive(Default)]
pub(crate) struct Slots {
    used: Mutex<HashMap<Key, u32>>,
}

pub(crate) struct Slot {
    slots: Arc<Slots>,
    key: Key,
}

impl Slots {
    pub(crate) fn take(
        self: &Arc<Self>,
        direction: Direction,
        codec: &Codec,
        limit: u32,
    ) -> Result<Slot> {
        let key = (direction, codec.clone());
        let mut used = self.used.lock().unwrap();
        let count = used.entry(key.clone()).or_insert(0);
        if limit != 0 && *count >= limit {
            return Err(Error::resource_limit(format!(
                "{limit} concurrent hardware {codec} {direction:?} sessions are open"
            )));
        }
        *count += 1;
        Ok(Slot {
            slots: self.clone(),
            key,
        })
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut used = self.slots.used.lock().unwrap();
        if let Some(count) = used.get_mut(&self.key) {
            *count = count.saturating_sub(1);
        }
    }
}

pub(crate) struct Slotted<I: Instance> {
    inner: I,
    slot: Option<Slot>,
}

impl<I: Instance> Slotted<I> {
    pub(crate) fn new(inner: I, slot: Slot) -> Self {
        Self {
            inner,
            slot: Some(slot),
        }
    }
}

impl<I: Instance> Instance for Slotted<I> {
    type Input = I::Input;
    type Output = I::Output;

    fn submit(&mut self, input: Self::Input) -> std::result::Result<(), SubmitError<Self::Input>> {
        self.inner.submit(input)
    }

    fn poll(&mut self) -> Option<Event<Self::Output>> {
        self.inner.poll()
    }

    fn flush(&mut self) -> Result<FlushId> {
        self.inner.flush()
    }

    fn reset(&mut self) -> Result<()> {
        self.inner.reset()
    }

    fn close(&mut self) {
        self.inner.close();
        self.slot = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_are_counted_per_key_and_released_on_drop() {
        let slots = Arc::new(Slots::default());
        let a = slots.take(Direction::Decode, &Codec::H264, 2).unwrap();
        let _b = slots.take(Direction::Decode, &Codec::H264, 2).unwrap();
        assert!(slots.take(Direction::Decode, &Codec::H264, 2).is_err());
        assert!(slots.take(Direction::Encode, &Codec::H264, 2).is_ok());
        drop(a);
        assert!(slots.take(Direction::Decode, &Codec::H264, 2).is_ok());
    }

    #[test]
    fn zero_limit_means_open() {
        let slots = Arc::new(Slots::default());
        let held: Vec<_> = (0..50)
            .map(|_| slots.take(Direction::Encode, &Codec::Hevc, 0).unwrap())
            .collect();
        assert_eq!(held.len(), 50);
    }
}
