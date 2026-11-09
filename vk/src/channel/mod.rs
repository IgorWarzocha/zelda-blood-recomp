//! GPU channels.
//!
//! One channel may suspend on a command list the GPU has not finished copying.
//! The scan continues with the other channels. A resumed read does not wait
//! for writers again; any other return clears that skip.

mod step;

use std::collections::BTreeMap;

pub use step::{ListRead, StepResult};

#[derive(Clone, Debug)]
struct Memory {
    words: Vec<u32>,
    gpu_written: bool,
    copy_tick: u64,
}

#[derive(Debug, Default)]
struct Channel {
    entries: Vec<u64>,
    index: usize,
    pending_tick: Option<u64>,
    pending_list: Option<u64>,
    resumed_list_read: bool,
    acquire_waiting: bool,
    writer_waits: Vec<u64>,
    parsed: Vec<Vec<u32>>,
}

#[derive(Debug, Default)]
pub struct Scheduler {
    order: Vec<u64>,
    channels: BTreeMap<u64, Channel>,
    memory: BTreeMap<u64, Memory>,
    submitted: u64,
    done: u64,
    deferred: u32,
    noted: Option<u64>,
}

impl Scheduler {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, id: u64) {
        self.ensure(id);
    }

    pub fn set_list(&mut self, id: u64, words: Vec<u32>, gpu_written: bool, copy_tick: u64) {
        self.memory.insert(
            id,
            Memory {
                words,
                gpu_written,
                copy_tick,
            },
        );
    }

    pub fn write_words(&mut self, id: u64, words: Vec<u32>) {
        if let Some(memory) = self.memory.get_mut(&id) {
            memory.words = words;
        }
    }

    pub fn push_entry(&mut self, channel: u64, list: u64) {
        self.ensure(channel);
        if let Some(channel) = self.channels.get_mut(&channel) {
            channel.entries.push(list);
        }
    }

    pub fn submit_tick(&mut self, tick: u64) {
        if tick > self.submitted {
            self.submitted = tick;
        }
    }

    pub fn complete_tick(&mut self, tick: u64) {
        if tick > self.done {
            self.done = tick;
        }
    }

    pub fn set_acquire_waiting(&mut self, channel: u64, waiting: bool) {
        if let Some(channel) = self.channels.get_mut(&channel) {
            channel.acquire_waiting = waiting;
        }
    }

    pub fn step(&mut self, id: u64) -> StepResult {
        step::step(self, id)
    }

    /// Step every channel once. A suspended channel does not stop the scan.
    pub fn pump(&mut self) -> Vec<u64> {
        let order = self.order.clone();
        let mut ran = Vec::new();
        for id in order {
            if self.step(id) == StepResult::Advanced {
                ran.push(id);
            }
        }
        ran
    }

    pub fn parsed(&self, id: u64) -> &[Vec<u32>] {
        self.channels
            .get(&id)
            .map(|channel| channel.parsed.as_slice())
            .unwrap_or(&[])
    }

    pub fn writer_waits(&self, id: u64) -> &[u64] {
        self.channels
            .get(&id)
            .map(|channel| channel.writer_waits.as_slice())
            .unwrap_or(&[])
    }

    pub fn deferred(&self) -> u32 {
        self.deferred
    }

    pub(crate) fn read_list(&mut self, channel: u64, list: u64) -> ListRead {
        self.ensure(channel);
        if let Some(tick) = self.still_pending(channel, list) {
            return ListRead::Pending { tick };
        }
        let read = step::read_body(self, channel, list);
        if let Some(channel) = self.channels.get_mut(&channel) {
            channel.resumed_list_read = false;
        }
        read
    }

    pub(crate) fn list_blocked(&self, channel: u64, list: u64) -> bool {
        let Some(channel) = self.channels.get(&channel) else {
            return false;
        };
        match (channel.pending_list, channel.pending_tick) {
            (Some(pending), Some(tick)) if pending == list => !self.tick_done(tick),
            _ => false,
        }
    }

    /// `Some(tick)` when this list is still waiting. A finished wait sets the resume skip.
    fn still_pending(&mut self, channel: u64, list: u64) -> Option<u64> {
        let (pending_list, pending_tick) = {
            let state = self.channels.get(&channel)?;
            (state.pending_list, state.pending_tick)
        };
        if pending_list != Some(list) {
            return None;
        }
        let tick = pending_tick?;
        if !self.tick_done(tick) {
            return Some(tick);
        }
        if let Some(state) = self.channels.get_mut(&channel) {
            state.pending_tick = None;
            state.pending_list = None;
            state.resumed_list_read = true;
        }
        None
    }

    pub(crate) fn ensure(&mut self, id: u64) {
        if self.channels.contains_key(&id) {
            return;
        }
        self.channels.insert(id, Channel::default());
        self.order.push(id);
    }

    pub(crate) fn tick_done(&self, tick: u64) -> bool {
        tick == 0 || (tick <= self.submitted && tick <= self.done)
    }

    pub(crate) fn note_unsubmitted(&mut self, tick: u64) {
        if tick <= self.submitted || self.noted == Some(tick) {
            return;
        }
        self.noted = Some(tick);
        self.deferred += 1;
    }
}

#[cfg(test)]
mod step_test;
