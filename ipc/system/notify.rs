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

    pub fn len(&self) -> usize {
        self.messages
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_past_thirty_two_and_pops_in_order() {
        let notify = Notify::install();
        assert!(notify.try_pop().is_none());
        for message in 0..40 {
            notify.push(message);
        }
        assert_eq!(notify.len(), CAPACITY);
        assert_eq!(notify.try_pop(), Some(0));
        assert_eq!(notify.try_pop(), Some(1));
    }
}
