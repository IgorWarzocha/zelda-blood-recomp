//! Capture destruction queues exact retirement without taking history ownership.
use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicBool, Ordering},
};

#[derive(Debug, Default)]
struct Pending {
    ready: AtomicBool,
    ids: Mutex<Vec<u64>>,
}

#[derive(Default)]
pub(in crate::host) struct Retirements(Arc<Pending>);

#[derive(Debug)]
pub(in crate::host) struct Registration {
    id: u64,
    intervals: usize,
    pending: Weak<Pending>,
}

impl Retirements {
    pub(in crate::host) fn register(&self, id: u64, intervals: usize) -> Registration {
        Registration {
            id,
            intervals,
            pending: Arc::downgrade(&self.0),
        }
    }

    pub(in crate::host) fn drain(&self, mut retire: impl FnMut(u64)) {
        if !self.0.ready.load(Ordering::Acquire) {
            return;
        }
        // This mutex protects notification delivery only. A poisoned history
        // or saved-byte owner still fails through its existing checked locks.
        let mut ids = self.0.ids.lock().unwrap_or_else(|error| error.into_inner());
        for id in ids.drain(..) {
            retire(id);
        }
        self.0.ready.store(false, Ordering::Release);
    }
}

impl Registration {
    pub(super) fn metadata_bytes(&self) -> usize {
        // Conservatively account both pending interval indexes and their owner
        // record with the capture whose lifetime makes them necessary.
        self.intervals.saturating_mul(256).saturating_add(128)
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        let Some(pending) = self.pending.upgrade() else {
            return;
        };
        let mut ids = pending
            .ids
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        ids.push(self.id);
        pending.ready.store(true, Ordering::Release);
    }
}
