//! Handle reuse must never resurrect immutable descriptor snapshots.
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(super) struct Identity(u64);

impl Identity {
    pub(super) fn value(self) -> u64 {
        self.0
    }

    pub(super) fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(
            NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                .expect("native resource identity exhausted"),
        )
    }
}
