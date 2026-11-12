use super::NativeComputeJob;
use std::sync::{Condvar, Mutex};

pub(super) struct Work<J> {
    pub id: u64,
    pub job: J,
    pub sequence: usize,
    pub typed: bool,
    pub words: usize,
}

struct State<J> {
    pending: Vec<Work<J>>,
    closed: bool,
    cancelled: bool,
    failure: Option<crate::Error>,
}

pub(super) struct Queue<J> {
    state: Mutex<State<J>>,
    changed: Condvar,
    capacity: usize,
}

impl<J: NativeComputeJob> Queue<J> {
    pub fn new(capacity: usize) -> Self {
        Self {
            state: Mutex::new(State {
                pending: Vec::new(),
                closed: false,
                cancelled: false,
                failure: None,
            }),
            changed: Condvar::new(),
            capacity,
        }
    }

    pub fn try_push(&self, work: Work<J>) -> Result<Option<J>, crate::Error> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(error) = state.failure {
            return Err(error);
        }
        if state.closed || state.cancelled {
            return Err(crate::Error::Phase);
        }
        if state.pending.len() == self.capacity {
            return Ok(Some(work.job));
        }
        state.pending.push(work);
        self.changed.notify_one();
        Ok(None)
    }

    pub fn pop(&self) -> Option<Work<J>> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if state.cancelled {
                return None;
            }
            if !state.pending.is_empty() {
                let index = state
                    .pending
                    .iter()
                    .enumerate()
                    .max_by_key(|(_, work)| {
                        (work.typed, work.words, std::cmp::Reverse(work.sequence))
                    })
                    .map(|(index, _)| index)
                    .unwrap();
                return Some(state.pending.swap_remove(index));
            }
            if state.closed {
                return None;
            }
            state = self.changed.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }

    pub fn close(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
        self.changed.notify_all();
    }

    pub fn cancel(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.cancelled = true;
        state.pending.clear();
        self.changed.notify_all();
    }

    pub fn fail(&self, error: crate::Error) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.failure.get_or_insert(error);
        state.cancelled = true;
        state.pending.clear();
        self.changed.notify_all();
    }
}
