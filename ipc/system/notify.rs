//! `nn::oe` notification queue. A full queue drops the new message.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};

const CAPACITY: usize = 32;

pub struct Notify {
    messages: Mutex<VecDeque<u32>>,
    ready: Condvar,
}

impl Notify {
    pub fn install() -> Self {
        Self {
            messages: Mutex::new(VecDeque::new()),
            ready: Condvar::new(),
        }
    }

    pub fn push(&self, message: u32) {
        let mut queue = self
            .messages
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if queue.len() < CAPACITY {
            queue.push_back(message);
            self.ready.notify_all();
        }
    }

    pub fn try_pop(&self) -> Option<u32> {
        self.messages
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .pop_front()
    }

    pub fn pop(&self) -> u32 {
        let mut queue = self
            .messages
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        loop {
            if let Some(message) = queue.pop_front() {
                return message;
            }
            queue = self
                .ready
                .wait(queue)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }

    /// Bounded blocking dequeue so a scheduler can check process cancellation.
    /// The caller must release its virtual core before waiting.
    pub fn pop_timeout(&self, timeout: std::time::Duration) -> Option<u32> {
        let mut queue = self
            .messages
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(message) = queue.pop_front() {
            return Some(message);
        }
        let (mut queue, _) = self
            .ready
            .wait_timeout_while(queue, timeout, |q| q.is_empty())
            .unwrap_or_else(|poison| poison.into_inner());
        queue.pop_front()
    }

    pub fn len(&self) -> usize {
        self.messages
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .len()
    }
}
