//! Device-owner totals for the HUD. Sampling adds no Vulkan calls or waits.
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Default)]
pub(crate) struct WorkProgress {
    pub(crate) ops: AtomicU64,
    pub(crate) programs: AtomicU64,
    pub(crate) submitted: AtomicU64,
}

pub struct WorkSnapshot {
    pub ops: u64,
    pub programs: u64,
    pub submitted: u64,
    pub completed: u64,
}

impl WorkProgress {
    /// Cumulative sealed operations and submitted programs (including reuse), plus NVN
    /// timeline points. Completion is the latest observed physical lower bound,
    /// not GPU busy time; host-only redraws do not signal this timeline.
    pub fn snapshot(&self, completed: u64) -> WorkSnapshot {
        WorkSnapshot {
            ops: self.ops.load(Ordering::Relaxed),
            programs: self.programs.load(Ordering::Relaxed),
            submitted: self.submitted.load(Ordering::Relaxed).max(completed),
            completed,
        }
    }
}
