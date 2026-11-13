use super::NativeComputeJob;
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, Ordering},
};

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
    reserved: usize,
}

pub(super) struct Queue<J> {
    state: Mutex<State<J>>,
    changed: Condvar,
    capacity: usize,
    cancellation: AtomicBool,
}

pub(super) struct Permit<J> {
    queue: Arc<Queue<J>>,
    active: bool,
}

impl<J> Permit<J> {
    pub(super) fn belongs_to(&self, queue: &Arc<Queue<J>>) -> bool {
        Arc::ptr_eq(&self.queue, queue)
    }
    pub(super) fn push(mut self, work: Work<J>) -> Result<(), crate::Error> {
        let mut state = self.queue.state.lock().unwrap_or_else(|e| e.into_inner());
        state.reserved -= 1;
        self.active = false;
        if let Some(error) = state.failure {
            return Err(error);
        }
        if state.closed || state.cancelled {
            return Err(crate::Error::Phase);
        }
        state.pending.push(work);
        self.queue.changed.notify_one();
        Ok(())
    }
}

impl<J> Drop for Permit<J> {
    fn drop(&mut self) {
        if self.active {
            self.queue
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .reserved -= 1;
        }
    }
}

impl<J: NativeComputeJob> Queue<J> {
    pub fn new(capacity: usize) -> Self {
        Self {
            state: Mutex::new(State {
                pending: Vec::new(),
                closed: false,
                cancelled: false,
                failure: None,
                reserved: 0,
            }),
            changed: Condvar::new(),
            capacity,
            cancellation: AtomicBool::new(false),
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
        if state.pending.len() + state.reserved == self.capacity {
            return Ok(Some(work.job));
        }
        state.pending.push(work);
        self.changed.notify_one();
        Ok(None)
    }

    pub(super) fn try_reserve(self: &Arc<Self>) -> Result<Option<Permit<J>>, crate::Error> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(error) = state.failure {
            return Err(error);
        }
        if state.closed || state.cancelled {
            return Err(crate::Error::Phase);
        }
        if state.pending.len() + state.reserved == self.capacity {
            return Ok(None);
        }
        state.reserved += 1;
        Ok(Some(Permit {
            queue: self.clone(),
            active: true,
        }))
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
        self.cancellation.store(true, Ordering::Release);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.cancelled = true;
        state.pending.clear();
        self.changed.notify_all();
    }

    pub fn fail(&self, error: crate::Error) {
        self.cancellation.store(true, Ordering::Release);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.failure.get_or_insert(error);
        state.cancelled = true;
        state.pending.clear();
        self.changed.notify_all();
    }

    pub(super) fn cancellation(&self) -> &AtomicBool {
        &self.cancellation
    }
}
