//! The original worker cohort serves required consumers before speculation.
//! Promotion moves the existing entry; it never clones a producer or receipt.
use super::Work;
use std::{
    collections::BTreeMap,
    sync::{Condvar, Mutex, mpsc::SendError},
};

#[derive(Default)]
struct State {
    next: u64,
    speculative: BTreeMap<u64, Work>,
    required: BTreeMap<u64, Work>,
    closed: bool,
}

#[derive(Default)]
pub(in crate::program) struct WorkQueue {
    state: Mutex<State>,
    changed: Condvar,
}

impl WorkQueue {
    pub(super) fn enqueue(&self, work: Work, required: bool) -> Result<u64, SendError<Work>> {
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return Err(SendError(work));
        }
        let ticket = state.next;
        state.next = ticket.checked_add(1).expect("native work ticket exhausted");
        if required {
            state.required.insert(ticket, work);
        } else {
            state.speculative.insert(ticket, work);
        }
        if required || ticket.is_multiple_of(256) {
            platform::frame_trace::event(
                "nvn_recording_queue_capacity",
                format_args!(
                    "edge=enqueue ticket={ticket} required={required} required_pending={} speculative_pending={}",
                    state.required.len(),
                    state.speculative.len()
                ),
            );
        }
        drop(state);
        self.changed.notify_one();
        Ok(ticket)
    }

    pub(super) fn send_required(&self, work: Work) -> Result<(), SendError<Work>> {
        self.enqueue(work, true).map(|_| ())
    }

    pub(in crate::program) fn promote(&self, ticket: u64) {
        let mut state = self.state.lock().unwrap();
        if let Some(work) = state.speculative.remove(&ticket) {
            state.required.insert(ticket, work);
            platform::frame_trace::event(
                "nvn_recording_queue_capacity",
                format_args!(
                    "edge=promote ticket={ticket} required_pending={} speculative_pending={}",
                    state.required.len(),
                    state.speculative.len()
                ),
            );
            drop(state);
            self.changed.notify_one();
        }
    }

    /// The ordered consumer already owns this entry's original job. Remove
    /// only its unstarted transport wrapper and release its queue credit after
    /// unlocking. A worker which already took the entry remains its owner.
    pub(super) fn discard_claimed(&self, ticket: u64) {
        let work = {
            let mut state = self.state.lock().unwrap();
            let work = state
                .required
                .remove(&ticket)
                .or_else(|| state.speculative.remove(&ticket));
            if work.is_some() {
                platform::frame_trace::event(
                    "nvn_recording_queue_capacity",
                    format_args!(
                        "edge=claimed ticket={ticket} required_pending={} speculative_pending={}",
                        state.required.len(),
                        state.speculative.len()
                    ),
                );
            }
            work
        };
        drop(work);
    }

    pub(super) fn recv(&self) -> Option<Work> {
        let mut state = self.state.lock().unwrap();
        loop {
            if state.closed {
                return None;
            }
            if let Some((_, work)) = state
                .required
                .pop_first()
                .or_else(|| state.speculative.pop_first())
            {
                return Some(work);
            }
            state = self.changed.wait(state).unwrap();
        }
    }

    pub(super) fn close(&self) -> Vec<Work> {
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        let required = std::mem::take(&mut state.required);
        let speculative = std::mem::take(&mut state.speculative);
        drop(state);
        self.changed.notify_all();
        required
            .into_values()
            .chain(speculative.into_values())
            .collect()
    }
}
