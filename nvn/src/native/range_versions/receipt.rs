//! An exact memo entry owns validity; readers cannot renew its observation.
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub(super) struct Owner(Arc<AtomicBool>);

#[derive(Clone)]
pub(in crate::native) struct Receipt(Arc<AtomicBool>);

impl Default for Owner {
    fn default() -> Self {
        Self(Arc::new(AtomicBool::new(true)))
    }
}

impl Owner {
    pub(super) fn receipt(&self) -> Receipt {
        Receipt(self.0.clone())
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        // Mutation, memo replacement and backing retirement all destroy the
        // same owner. A later equal range/version creates a different owner.
        self.0.store(false, Ordering::Release);
    }
}

impl Receipt {
    pub(in crate::native) fn current(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}
