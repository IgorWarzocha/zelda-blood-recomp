//! An original blocked consumer can nominate a submit cut, never satisfy a wait.
use super::super::events::matches_wait;
use crate::graphics::guest_memory::EventWord;
use std::{collections::BTreeMap, sync::OnceLock};

#[derive(Default)]
pub(in crate::graphics::guest_commands) struct EventDemands {
    blocked: BTreeMap<u32, Wait>,
}

struct Wait {
    address: u64,
    backing: u64,
    expected: u32,
    wrap: bool,
}

impl EventDemands {
    pub fn blocked(&mut self, queue: u32, word: &EventWord, expected: u32, wrap: bool) {
        static ENABLED: OnceLock<bool> = OnceLock::new();
        if *ENABLED.get_or_init(|| std::env::var("ZELDA_NVN_READY_EVENT_CUT").as_deref() == Ok("1"))
        {
            self.blocked.insert(
                queue,
                Wait {
                    address: word.address(),
                    backing: word.backing_serial(),
                    expected,
                    wrap,
                },
            );
        }
    }

    pub fn clear(&mut self, queue: u32) {
        if !self.blocked.is_empty() {
            self.blocked.remove(&queue);
        }
    }

    pub fn needs_set(&self, producer: u32, word: &EventWord, value: u32) -> bool {
        self.blocked.iter().any(|(&queue, demand)| {
            queue != producer
                && demand.address == word.address()
                && demand.backing == word.backing_serial()
                && matches_wait(value, demand.expected, demand.wrap)
        })
    }
}
