//! NVN event words.
//!
//! A wait passes only when the stored value matches and the writer's physical
//! fence has completed. A CPU release bumps the epoch. A later GPU release
//! keeps that epoch and replaces the physical fence.

use std::collections::BTreeMap;

use crate::completion::Effect;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SignalMode {
    Write,
    Add,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WaitMode {
    Equal,
    /// Signed distance, so a wrapped counter still counts as reaching the target.
    GequalWrap,
}

#[derive(Clone, Copy, Debug, Default)]
struct Word {
    value: u32,
    cpu_epoch: u64,
    gpu_fence: u64,
}

#[derive(Debug, Default)]
pub(crate) struct EventTable {
    words: BTreeMap<u64, Word>,
    cpu_epoch: u64,
}

impl EventTable {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.cpu_epoch
    }

    pub(crate) fn value(&self, id: u64) -> u32 {
        self.words.get(&id).map(|word| word.value).unwrap_or(0)
    }

    /// CPU release: epoch advances, physical fence is cleared.
    pub(crate) fn signal_cpu(&mut self, id: u64, mode: SignalMode, value: u32) {
        self.cpu_epoch += 1;
        let word = self.words.entry(id).or_default();
        word.gpu_fence = 0;
        word.cpu_epoch = self.cpu_epoch;
        store(word, mode, value);
    }

    /// GPU release callback. The CPU epoch already on the word stays.
    pub(crate) fn apply(&mut self, effect: &Effect) {
        let Effect::Event {
            id,
            mode,
            value,
            producer,
        } = *effect
        else {
            return;
        };
        let word = self.words.entry(id).or_default();
        word.gpu_fence = producer;
        store(word, mode, value);
    }

    pub(crate) fn met(
        &self,
        id: u64,
        mode: WaitMode,
        target: u32,
        physical_done: u64,
    ) -> (bool, u64) {
        let word = self.words.get(&id).copied().unwrap_or_default();
        let ready = satisfied(mode, word.value, target) && word.gpu_fence <= physical_done;
        (ready, word.cpu_epoch)
    }
}

pub fn satisfied(mode: WaitMode, value: u32, target: u32) -> bool {
    match mode {
        WaitMode::Equal => value == target,
        WaitMode::GequalWrap => (value.wrapping_sub(target) as i32) >= 0,
    }
}

fn store(word: &mut Word, mode: SignalMode, value: u32) {
    word.value = match mode {
        SignalMode::Write => value,
        SignalMode::Add => word.value.wrapping_add(value),
    };
}

#[cfg(test)]
#[path = "event_test.rs"]
mod tests;
