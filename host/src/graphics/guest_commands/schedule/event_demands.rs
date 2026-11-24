//! An original blocked consumer can nominate a submit cut, never satisfy a wait.
use super::super::events::matches_wait;
use crate::graphics::guest_memory::EventWord;
use std::collections::BTreeMap;

#[derive(Default)]
pub(in crate::graphics::guest_commands) struct EventDemands {
    blocked: BTreeMap<u32, Wait>,
}

struct Wait {
    address: u64,
    physical: u64,
    backing: u64,
    expected: u32,
    wrap: bool,
}

impl EventDemands {
    pub fn blocked(&mut self, queue: u32, word: &EventWord, expected: u32, wrap: bool) {
        // pump_one retires the previous condition before advancing this exact
        // queue incarnation. Keep only its current blocked word and comparison.
        self.blocked.insert(
            queue,
            Wait {
                address: word.address(),
                physical: word.physical_address(),
                backing: word.backing_serial(),
                expected,
                wrap,
            },
        );
    }

    pub fn clear(&mut self, queue: u32) {
        if !self.blocked.is_empty() {
            self.blocked.remove(&queue);
        }
    }

    /// None means an ADD result is unknown, not that its wait is satisfied.
    /// Publish a potentially releasing producer rather than hold it behind a
    /// suffix. Only the consumer's live observation can decide the wait.
    pub fn needs_signal(&self, producer: u32, word: &EventWord, result: Option<u32>) -> bool {
        self.blocked.iter().any(|(&queue, demand)| {
            queue != producer
                && demand.address == word.address()
                && demand.physical == word.physical_address()
                && demand.backing == word.backing_serial()
                && result.is_none_or(|value| matches_wait(value, demand.expected, demand.wrap))
        })
    }
}
