use std::time::{Duration, Instant};

use crate::{Error, Layer};

const MAX_DPB_FRAMES: u32 = 16;
const CHUNKS_WITHOUT_PICTURE: u32 = 2 * (MAX_DPB_FRAMES + 1);
const SILENCE: Duration = Duration::from_secs(5);

pub struct Watchdog {
    consumed: u32,
    starved_since: Instant,
    moved: Instant,
}

impl Watchdog {
    pub fn new(now: Instant) -> Self {
        Self {
            consumed: 0,
            starved_since: now,
            moved: now,
        }
    }

    pub fn moved(&mut self, now: Instant) {
        self.moved = now;
    }

    pub fn consumed(&mut self, now: Instant) {
        if self.consumed == 0 {
            self.starved_since = now;
        }
        self.consumed += 1;
        self.moved = now;
    }

    pub fn picture(&mut self, now: Instant) {
        self.consumed = 0;
        self.moved = now;
    }

    pub fn verdict(&self, now: Instant, waiting_on_driver: bool) -> Option<Error> {
        let starved = self.consumed > CHUNKS_WITHOUT_PICTURE
            && now.duration_since(self.starved_since) > SILENCE;
        let why = if starved {
            format!(
                "took {} chunks over more than {} s and gave no picture",
                self.consumed,
                SILENCE.as_secs()
            )
        } else if waiting_on_driver && now.duration_since(self.moved) > SILENCE {
            format!("gave nothing for {} s", SILENCE.as_secs())
        } else {
            return None;
        };
        Some(Error::unsupported(
            Layer::Backend,
            format!("the V4L2 decoder cannot decode this stream, it {why}"),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_driver_that_swallows_input_without_pictures_is_an_error() {
        let now = Instant::now();
        let mut dog = Watchdog::new(now);
        let later = now + SILENCE + Duration::from_millis(1);
        for _ in 0..=CHUNKS_WITHOUT_PICTURE {
            dog.consumed(now);
        }
        assert!(dog.verdict(now, false).is_none());
        assert!(dog.verdict(later, false).is_some());
        dog.picture(later);
        assert!(dog.verdict(later, false).is_none());
        dog.consumed(later);
        assert!(dog.verdict(later + SILENCE * 2, false).is_none());
    }

    #[test]
    fn silence_is_an_error_only_while_waiting_on_the_driver() {
        let now = Instant::now();
        let dog = Watchdog::new(now);
        let later = now + SILENCE + Duration::from_millis(1);
        assert!(dog.verdict(later, false).is_none());
        assert!(dog.verdict(now + SILENCE, true).is_none());
        assert!(dog.verdict(later, true).is_some());
    }
}
