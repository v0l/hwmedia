use std::collections::{BTreeMap, BTreeSet};

pub(crate) struct Reorder<T> {
    held: BTreeMap<(i64, u64), T>,
    pending: BTreeMap<i64, usize>,
    window: BTreeSet<i64>,
    declared_depth: usize,
    learned_depth: usize,
    seq: u64,
    released_up_to: Option<i64>,
}

impl<T> Reorder<T> {
    pub(crate) fn new() -> Self {
        Self {
            held: BTreeMap::new(),
            pending: BTreeMap::new(),
            window: BTreeSet::new(),
            declared_depth: 0,
            learned_depth: 0,
            seq: 0,
            released_up_to: None,
        }
    }

    pub(crate) fn declare_depth(&mut self, depth: Option<usize>) {
        self.declared_depth = depth.unwrap_or(0);
    }

    pub(crate) fn submitted(&mut self, pts: i64) {
        let ahead = self.window.range(pts + 1..).count();
        self.learned_depth = self.learned_depth.max(ahead);
        self.window.insert(pts);
        *self.pending.entry(pts).or_insert(0) += 1;
    }

    fn settle(&mut self, pts: i64) {
        if let Some(count) = self.pending.get_mut(&pts) {
            *count -= 1;
            if *count == 0 {
                self.pending.remove(&pts);
            }
        }
    }

    pub(crate) fn depth(&self) -> usize {
        self.declared_depth.max(self.learned_depth)
    }

    pub(crate) fn arrived(&mut self, pts: i64, item: T) -> Vec<T> {
        self.settle(pts);
        self.seq += 1;
        self.held.insert((pts, self.seq), item);
        let mut out = Vec::new();
        while self.held.len() > self.depth() {
            let Some((&(first_pts, _), _)) = self.held.first_key_value() else {
                break;
            };
            let blocked = self.pending.keys().next().is_some_and(|p| *p < first_pts);
            if blocked {
                break;
            }
            let (_, item) = self.held.pop_first().expect("not empty");
            self.released_up_to = Some(first_pts);
            out.push(item);
        }
        if let Some(floor) = self.released_up_to {
            self.window = self.window.split_off(&floor);
        }
        out
    }

    pub(crate) fn skipped(&mut self, pts: i64) {
        self.settle(pts);
    }

    pub(crate) fn drain(&mut self) -> Vec<T> {
        let mut out = Vec::new();
        while let Some((_, item)) = self.held.pop_first() {
            out.push(item);
        }
        out
    }

    pub(crate) fn is_holding(&self) -> bool {
        !self.held.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.held.clear();
        self.pending.clear();
        self.window.clear();
        self.learned_depth = 0;
        self.released_up_to = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(decode_order: &[i64], declared: Option<usize>) -> Vec<i64> {
        let mut reorder = Reorder::new();
        reorder.declare_depth(declared);
        let mut out = Vec::new();
        for pts in decode_order {
            reorder.submitted(*pts);
            out.extend(reorder.arrived(*pts, *pts));
        }
        out.extend(reorder.drain());
        out
    }

    #[test]
    fn declared_depth_sorts_a_b_frame_pattern() {
        let got = run(&[0, 3, 1, 2, 6, 4, 5], Some(2));
        assert_eq!(got, vec![0, 1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn unknown_depth_is_learned_from_submitted_timestamps() {
        let mut reorder = Reorder::new();
        let order = [0i64, 3, 1, 2, 6, 4, 5];
        for pts in order {
            reorder.submitted(pts);
        }
        let mut out = Vec::new();
        for pts in order {
            out.extend(reorder.arrived(pts, pts));
        }
        out.extend(reorder.drain());
        assert_eq!(out, vec![0, 1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn frames_in_flight_with_lower_pts_block_release() {
        let mut reorder = Reorder::new();
        reorder.submitted(0);
        reorder.submitted(4);
        reorder.submitted(2);
        let mut out = reorder.arrived(0, 0);
        out.extend(reorder.arrived(4, 4));
        assert_eq!(out, vec![0]);
        out.extend(reorder.arrived(2, 2));
        out.extend(reorder.drain());
        assert_eq!(out, vec![0, 2, 4]);
    }

    #[test]
    fn in_order_stream_is_not_delayed() {
        let mut reorder = Reorder::new();
        for pts in 0..5i64 {
            reorder.submitted(pts);
            let out = reorder.arrived(pts, pts);
            assert_eq!(out, vec![pts]);
        }
        assert!(!reorder.is_holding());
    }

    #[test]
    fn clear_forgets_learned_depth() {
        let mut reorder: Reorder<i64> = Reorder::new();
        reorder.submitted(2);
        reorder.submitted(1);
        assert_eq!(reorder.depth(), 1);
        reorder.clear();
        assert_eq!(reorder.depth(), 0);
    }
}
