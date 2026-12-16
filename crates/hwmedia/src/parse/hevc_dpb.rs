use super::hevc::*;
use crate::{Error, Result};

#[derive(Clone, Debug)]
pub struct Frame<T> {
    pub id: u64,
    pub poc: i32,
    pub reference: bool,
    pub long: bool,
    pub waiting: bool,
    pub latency: u32,
    pub payload: T,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RefSets {
    pub st_before: Vec<u64>,
    pub st_after: Vec<u64>,
    pub lt_curr: Vec<u64>,
}

#[derive(Debug)]
pub struct Started<T> {
    pub poc: i32,
    pub sets: RefSets,
    pub outputs: Vec<T>,
}

pub struct Tracker<T: Clone> {
    pub frames: Vec<Frame<T>>,
    next_id: u64,
    first_picture: bool,
    skip_rasl: bool,
    prev_tid0_poc: i32,
    reorder: usize,
    max_latency: Option<u32>,
    dpb_size: usize,
}

impl<T: Clone> Default for Tracker<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Clone> Tracker<T> {
    pub fn new() -> Self {
        Self {
            frames: Vec::new(),
            next_id: 1,
            first_picture: true,
            skip_rasl: false,
            prev_tid0_poc: 0,
            reorder: 0,
            max_latency: None,
            dpb_size: 1,
        }
    }

    pub fn upcoming_id(&self) -> u64 {
        self.next_id
    }

    pub fn waiting(&self) -> usize {
        self.frames.iter().filter(|f| f.waiting).count()
    }

    pub fn end_of_sequence(&mut self) {
        self.first_picture = true;
    }

    pub fn reset(&mut self) {
        self.frames.clear();
        self.first_picture = true;
        self.prev_tid0_poc = 0;
    }

    pub fn admit(&mut self, first: &SliceHeader) -> Result<Option<bool>> {
        let kind = first.nal_type;
        let no_rasl_output = is_irap(kind) && (is_idr(kind) || kind <= 18 || self.first_picture);
        if is_irap(kind) {
            self.skip_rasl = no_rasl_output;
        } else if is_rasl(kind) && self.skip_rasl {
            return Ok(None);
        } else if self.first_picture {
            return Err(Error::invalid_state(
                "the stream has no decodable start: no IRAP picture before a delta picture",
            ));
        }
        Ok(Some(no_rasl_output))
    }

    pub fn drain(&mut self) -> Vec<T> {
        let mut out = Vec::new();
        self.bump_all(&mut out);
        self.frames.clear();
        out
    }

    pub fn start(&mut self, sps: &Sps, first: &SliceHeader, no_rasl_output: bool) -> Started<T> {
        let kind = first.nal_type;
        let poc = self.picture_order(sps, first, no_rasl_output);
        let irap_reset = is_irap(kind) && no_rasl_output;
        let sets = self.apply_rps(sps, first, poc, irap_reset);
        self.reorder = sps.max_num_reorder as usize;
        self.max_latency = (sps.max_latency_increase_plus1 != 0)
            .then(|| sps.max_num_reorder + sps.max_latency_increase_plus1 - 1);
        self.dpb_size = sps.max_dec_pic_buffering as usize;
        let mut outputs = Vec::new();
        if irap_reset && !self.first_picture {
            if first.no_output_of_prior_pics {
                self.frames.clear();
            } else {
                self.bump_all(&mut outputs);
                self.frames.clear();
            }
        } else {
            self.frames.retain(|f| f.reference || f.waiting);
            while self.waiting() > self.reorder
                || self.latency_exceeded()
                || (self.frames.len() >= self.dpb_size && self.waiting() > 0)
            {
                self.output_next(&mut outputs);
            }
        }
        self.first_picture = false;
        let sets = if irap_reset { RefSets::default() } else { sets };
        Started { poc, sets, outputs }
    }

    pub fn finish(&mut self, payload: T, poc: i32, output: bool) -> Vec<T> {
        if output {
            for f in &mut self.frames {
                if f.waiting {
                    f.latency += 1;
                }
            }
        }
        let id = self.next_id;
        self.next_id += 1;
        self.frames.push(Frame {
            id,
            poc,
            reference: true,
            long: false,
            waiting: output,
            latency: 0,
            payload,
        });
        let mut outputs = Vec::new();
        while self.waiting() > self.reorder || self.latency_exceeded() {
            self.output_next(&mut outputs);
        }
        outputs
    }

    pub fn flush(&mut self) -> Vec<T> {
        let mut out = Vec::new();
        self.bump_all(&mut out);
        out
    }

    fn latency_exceeded(&self) -> bool {
        match self.max_latency {
            Some(max) => self.frames.iter().any(|f| f.waiting && f.latency >= max),
            None => false,
        }
    }

    fn bump_all(&mut self, out: &mut Vec<T>) {
        while self.waiting() > 0 {
            self.output_next(out);
        }
    }

    fn output_next(&mut self, out: &mut Vec<T>) {
        let Some(index) = self
            .frames
            .iter()
            .enumerate()
            .filter(|(_, f)| f.waiting)
            .min_by_key(|(_, f)| f.poc)
            .map(|(i, _)| i)
        else {
            return;
        };
        self.frames[index].waiting = false;
        out.push(self.frames[index].payload.clone());
        if !self.frames[index].reference {
            self.frames.remove(index);
        }
    }

    fn picture_order(&mut self, sps: &Sps, sh: &SliceHeader, no_rasl_output: bool) -> i32 {
        let max_lsb = 1i32 << sps.log2_max_poc_lsb;
        let lsb = sh.poc_lsb as i32;
        let msb = if is_irap(sh.nal_type) && no_rasl_output {
            0
        } else {
            let prev_lsb = self.prev_tid0_poc & (max_lsb - 1);
            let prev_msb = self.prev_tid0_poc - prev_lsb;
            if lsb < prev_lsb && prev_lsb - lsb >= max_lsb / 2 {
                prev_msb + max_lsb
            } else if lsb > prev_lsb && lsb - prev_lsb > max_lsb / 2 {
                prev_msb - max_lsb
            } else {
                prev_msb
            }
        };
        let poc = msb + lsb;
        if sh.temporal_id == 0
            && !is_rasl(sh.nal_type)
            && !is_sub_layer_non_ref(sh.nal_type)
            && !matches!(sh.nal_type, 6 | 7)
        {
            self.prev_tid0_poc = poc;
        }
        poc
    }

    fn apply_rps(&mut self, sps: &Sps, sh: &SliceHeader, poc: i32, irap_reset: bool) -> RefSets {
        if irap_reset {
            for f in &mut self.frames {
                f.reference = false;
            }
            return RefSets::default();
        }
        let max_lsb = 1i32 << sps.log2_max_poc_lsb;
        let mut keep = vec![false; self.frames.len()];
        let mut sets = RefSets::default();
        let find_lt = |frames: &[Frame<T>], e: &LongTermEntry| -> Option<usize> {
            frames.iter().position(|f| {
                f.reference
                    && if e.msb_present {
                        f.poc == poc + e.poc
                    } else {
                        f.poc & (max_lsb - 1) == e.poc
                    }
            })
        };
        for e in &sh.long_term {
            if let Some(i) = find_lt(&self.frames, e) {
                keep[i] = true;
                self.frames[i].long = true;
                if e.used {
                    sets.lt_curr.push(self.frames[i].id);
                }
            }
        }
        let find_st = |frames: &[Frame<T>], target: i32| -> Option<usize> {
            frames
                .iter()
                .position(|f| f.reference && !f.long && f.poc == target)
        };
        for &(delta, used) in &sh.st_rps.negative {
            if let Some(i) = find_st(&self.frames, poc + delta) {
                keep[i] = true;
                if used {
                    sets.st_before.push(self.frames[i].id);
                }
            }
        }
        for &(delta, used) in &sh.st_rps.positive {
            if let Some(i) = find_st(&self.frames, poc + delta) {
                keep[i] = true;
                if used {
                    sets.st_after.push(self.frames[i].id);
                }
            }
        }
        for (f, k) in self.frames.iter_mut().zip(keep) {
            if !k {
                f.reference = false;
                f.long = false;
            }
        }
        sets
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::hevc_stream::{HevcStream, Unit};
    use crate::Packaging;

    const STREAM: &[u8] = include_bytes!("../../tests/fixtures/hevc_b.h265");

    fn walk() -> (Vec<i32>, Vec<i32>, usize) {
        let mut stream = HevcStream::default();
        let mut tracker: Tracker<i32> = Tracker::new();
        let mut shown = Vec::new();
        let mut decoded = Vec::new();
        let mut checked_refs = 0;
        for unit in stream.units(STREAM, Packaging::AnnexB) {
            let Unit::Picture(p) = unit.unwrap() else {
                continue;
            };
            let first = &p.slices[0].0;
            let Some(no_rasl) = tracker.admit(first).unwrap() else {
                continue;
            };
            let started = tracker.start(&p.sps, first, no_rasl);
            shown.extend(started.outputs);
            for id in started
                .sets
                .st_before
                .iter()
                .chain(&started.sets.st_after)
                .chain(&started.sets.lt_curr)
            {
                assert!(tracker.frames.iter().any(|f| f.id == *id && f.reference));
                checked_refs += 1;
            }
            decoded.push(started.poc);
            shown.extend(tracker.finish(started.poc, started.poc, first.pic_output));
        }
        shown.extend(tracker.flush());
        (shown, decoded, checked_refs)
    }

    #[test]
    fn every_decoded_picture_is_shown_once_in_increasing_order_of_poc() {
        let (shown, decoded, refs) = walk();
        let mut sorted = decoded.clone();
        sorted.sort_unstable();
        let mut shown_sorted = shown.clone();
        shown_sorted.sort_unstable();
        assert_eq!(shown_sorted, sorted);
        assert_eq!(shown.len(), 24);
        let two_gops: Vec<i32> = (0..12).chain(0..12).collect();
        assert_eq!(shown, two_gops);
        assert!(refs > 50);
        assert!(decoded.windows(2).any(|w| w[0] > w[1]), "stream has B pictures");
    }

    #[test]
    fn a_delta_picture_before_any_irap_is_refused() {
        let mut t: Tracker<i32> = Tracker::new();
        let sh = SliceHeader {
            nal_type: 1,
            ..Default::default()
        };
        assert!(t.admit(&sh).is_err());
    }

    #[test]
    fn leading_pictures_after_a_first_cra_are_skipped() {
        let mut t: Tracker<i32> = Tracker::new();
        let cra = SliceHeader {
            nal_type: 21,
            ..Default::default()
        };
        assert_eq!(t.admit(&cra).unwrap(), Some(true));
        let rasl = SliceHeader {
            nal_type: 9,
            ..Default::default()
        };
        assert_eq!(t.admit(&rasl).unwrap(), None);
    }
}
