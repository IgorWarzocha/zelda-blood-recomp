//! Dormant-input publication hooks retained as zero-overhead stubs.
//! ReBAR slab publications are strictly transient and never pinned by dormant
//! caches, so no weak-observer graph or reclamation sweeps are required.
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub trait DormantInputs: Send + Sync {
    fn reclaim(&self, receipt: &Arc<DormantReceipt>) -> Option<bool>;
}

pub struct DormantReceipt {
    live: AtomicBool,
}

impl Default for DormantReceipt {
    fn default() -> Self {
        Self {
            live: AtomicBool::new(true),
        }
    }
}

impl DormantReceipt {
    pub fn live(&self) -> bool {
        self.live.load(Ordering::Acquire)
    }

    pub fn revoke(&self) {
        self.live.store(false, Ordering::Release);
    }

    pub fn release(&self) {
        debug_assert!(!self.live());
    }
}
