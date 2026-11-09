//! Physical timeline.
//!
//! A fence is signalled only after every callback queued at or before it has
//! been taken, in add order. The head blocks a later callback with a smaller
//! fence. `issued` publishes only when a prefix is submitted.

use std::collections::VecDeque;

use crate::event::SignalMode;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Effect {
    Event {
        id: u64,
        mode: SignalMode,
        value: u32,
        producer: u64,
    },
    Marker(u64),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Ran {
    pub fence: u64,
    pub done_before: u64,
    pub effect: Effect,
}

#[derive(Debug)]
struct Pending {
    fence: u64,
    effect: Effect,
}

#[derive(Debug)]
pub struct Timeline {
    issued: u64,
    next: u64,
    done: u64,
    queue: VecDeque<Pending>,
    log: Vec<Ran>,
    woke: u64,
    stopped: bool,
}

impl Timeline {
    pub fn new() -> Self {
        Self {
            issued: 0,
            next: 0,
            done: 0,
            queue: VecDeque::new(),
            log: Vec::new(),
            woke: 0,
            stopped: false,
        }
    }

    /// Next physical value. It is not issued until [`Self::publish`].
    pub fn reserve(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    pub fn publish(&mut self, fence: u64) {
        if fence > self.issued {
            self.issued = fence;
        }
    }

    pub fn done(&self) -> u64 {
        self.done
    }

    pub fn issued(&self) -> u64 {
        self.issued
    }

    pub fn woke(&self) -> u64 {
        self.woke
    }

    pub fn log(&self) -> &[Ran] {
        &self.log
    }

    pub fn pending(&self) -> usize {
        self.queue.len()
    }

    pub fn is_signaled(&self, value: u64) -> bool {
        value <= self.issued && self.done >= value
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped
    }

    /// Queue a callback. Due callbacks are taken only from the head.
    pub fn push(&mut self, fence: u64, effect: Effect) -> Vec<Effect> {
        self.queue.push_back(Pending { fence, effect });
        match self.queue.front() {
            Some(head) if head.fence <= self.done => self.take_due(self.done),
            _ => Vec::new(),
        }
    }

    /// Run due callbacks, then advance `done` and wake replay.
    pub fn reach(&mut self, gpu: u64) -> Vec<Effect> {
        let reached = gpu.min(self.issued);
        let effects = self.take_due(reached);
        if reached > self.done {
            self.done = reached;
            self.woke += 1;
        }
        effects
    }

    /// Reach every issued fence, then drop callbacks that were never issued.
    pub fn finish(&mut self) -> Vec<Effect> {
        let effects = self.take_due(self.issued);
        if self.issued > self.done {
            self.done = self.issued;
            self.woke += 1;
        }
        self.stopped = true;
        self.queue.clear();
        effects
    }

    fn take_due(&mut self, reached: u64) -> Vec<Effect> {
        let mut out = Vec::new();
        loop {
            let Some(head) = self.queue.front() else {
                break;
            };
            if head.fence > reached {
                break;
            }
            let Some(pending) = self.queue.pop_front() else {
                break;
            };
            self.log.push(Ran {
                fence: pending.fence,
                done_before: self.done,
                effect: pending.effect,
            });
            out.push(pending.effect);
        }
        out
    }
}

impl Default for Timeline {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[path = "completion_test.rs"]
mod tests;
