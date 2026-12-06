use std::collections::VecDeque;

use hwmedia_core::Event;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket(u64);

struct Slot<O> {
    seq: u64,
    event: Option<Event<O>>,
}

pub struct EventQueue<O> {
    slots: VecDeque<Slot<O>>,
    next_seq: u64,
}

impl<O> Default for EventQueue<O> {
    fn default() -> Self {
        Self {
            slots: VecDeque::new(),
            next_seq: 0,
        }
    }
}

impl<O> EventQueue<O> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, event: Event<O>) {
        let seq = self.take_seq();
        self.slots.push_back(Slot {
            seq,
            event: Some(event),
        });
    }

    pub fn reserve(&mut self) -> Ticket {
        let seq = self.take_seq();
        self.slots.push_back(Slot { seq, event: None });
        Ticket(seq)
    }

    pub fn fill(&mut self, ticket: Ticket, event: Event<O>) -> bool {
        match self.slots.iter_mut().find(|s| s.seq == ticket.0) {
            Some(slot) if slot.event.is_none() => {
                slot.event = Some(event);
                true
            }
            _ => false,
        }
    }

    pub fn cancel(&mut self, ticket: Ticket) {
        self.slots.retain(|s| s.seq != ticket.0);
    }

    pub fn pop(&mut self) -> Option<Event<O>> {
        match self.slots.front() {
            Some(slot) if slot.event.is_some() => self.slots.pop_front()?.event,
            _ => None,
        }
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    pub fn clear(&mut self) {
        self.slots.clear();
    }

    fn take_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        seq
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hwmedia_core::FlushId;

    fn out(q: &mut EventQueue<u32>) -> Option<u32> {
        match q.pop() {
            Some(Event::Output(v)) => Some(v),
            Some(_) => Some(u32::MAX),
            None => None,
        }
    }

    #[test]
    fn ready_events_come_out_in_push_order() {
        let mut q = EventQueue::new();
        q.push(Event::Output(1));
        q.push(Event::Output(2));
        assert_eq!(out(&mut q), Some(1));
        assert_eq!(out(&mut q), Some(2));
        assert_eq!(out(&mut q), None);
    }

    #[test]
    fn a_pending_slot_blocks_later_events() {
        let mut q = EventQueue::new();
        let a = q.reserve();
        let b = q.reserve();
        q.push(Event::Flushed(FlushId(1)));
        assert!(q.fill(b, Event::Output(2)));
        assert_eq!(out(&mut q), None);
        assert!(q.fill(a, Event::Output(1)));
        assert_eq!(out(&mut q), Some(1));
        assert_eq!(out(&mut q), Some(2));
        assert!(matches!(q.pop(), Some(Event::Flushed(FlushId(1)))));
        assert!(q.is_empty());
    }

    #[test]
    fn clear_makes_old_tickets_stale() {
        let mut q = EventQueue::new();
        let old = q.reserve();
        q.clear();
        q.push(Event::Output(7));
        assert!(!q.fill(old, Event::Output(1)));
        assert_eq!(out(&mut q), Some(7));
        assert_eq!(out(&mut q), None);
    }

    #[test]
    fn cancel_unblocks_the_queue() {
        let mut q = EventQueue::new();
        let a = q.reserve();
        q.push(Event::Output(2));
        q.cancel(a);
        assert_eq!(out(&mut q), Some(2));
    }

    #[test]
    fn len_counts_pending_slots() {
        let mut q: EventQueue<u32> = EventQueue::new();
        q.reserve();
        q.push(Event::NeedMoreInput);
        assert_eq!(q.len(), 2);
    }
}
