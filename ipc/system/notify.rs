//! `nn::oe` notification queue. A full queue drops the new message.

use std::collections::VecDeque;
use std::sync::Mutex;

use platform::sync::Notifications;

const CAPACITY: usize = 32;

pub struct Notify {
    messages: Mutex<VecDeque<u32>>,
    ready: Notifications,
}

impl Notify {
    pub fn install() -> Self {
        Self {
            messages: Mutex::new(VecDeque::new()),
            ready: Notifications::new(),
        }
    }

    pub fn push(&self, message: u32) {
        let mut queue = self
            .messages
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if queue.len() < CAPACITY {
            queue.push_back(message);
            drop(queue);
            self.ready.notify();
        }
    }

    pub fn try_pop(&self) -> Option<u32> {
        self.messages
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .pop_front()
    }

    pub fn progress(&self) -> &Notifications {
        &self.ready
    }
}
